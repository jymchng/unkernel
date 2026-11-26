//! The synchronous `wasi_snapshot_preview1` imports.
//!
//! Behaviour mirrors `js/core/wasi.ts` line for line; each function's comment
//! names the JavaScript it reproduces.  Everything here is synchronous: only
//! `poll_oneoff`, `sched_yield` and `proc_exit` may suspend
//! (`js/core/wasi.ts:16-19`).
//!
//! # Guest memory access
//!
//! These imports receive a [`FunctionEnvMut`], which carries both the host
//! state and the store of the running guest.  That is the only safe way to
//! reach guest memory from inside a host call: `Store::with_current` refuses to
//! hand out a second mutable borrow while the coroutine holds one, and taking
//! an async store lock inside the calling coroutine deadlocks.

use std::sync::Arc;

use wasmer::{FunctionEnvMut, RuntimeError};

use crate::error::RuntimeError as HostError;
use crate::host::HostState;
use crate::imports::wasi::{
    ERRNO_AGAIN, ERRNO_BADF, ERRNO_INVAL, ERRNO_NOENT, ERRNO_NOTDIR, ERRNO_ROFS, ERRNO_SUCCESS,
};
use crate::services::fs::{FILETYPE_CHARACTER_DEVICE, FILETYPE_DIRECTORY, FILETYPE_REGULAR_FILE};
use crate::services::Fd;

/// `CLOCK_REALTIME`.
const CLOCK_REALTIME: u32 = 0;
/// `CLOCK_THREAD_CPUTIME_ID`, the largest clock id the kernel asks for.
const CLOCK_THREAD_CPUTIME: u32 = 3;

/// `OFLAGS_CREAT`.
const OFLAGS_CREAT: u32 = 1;
/// `OFLAGS_DIRECTORY`.
const OFLAGS_DIRECTORY: u32 = 2;
/// `OFLAGS_TRUNC`.
const OFLAGS_TRUNC: u32 = 8;

/// A memory error inside an import must trap the guest, never become a silent
/// errno.
fn trap(e: HostError) -> RuntimeError {
    RuntimeError::new(e.to_string())
}

/// `random_get(buf, len)`: fill the range with host entropy.
pub fn random_get(
) -> impl Fn(FunctionEnvMut<Arc<HostState>>, i32, i32) -> Result<i32, RuntimeError> + Send + Sync {
    move |mut env: FunctionEnvMut<Arc<HostState>>, buf: i32, len: i32| {
        if len < 0 {
            return Ok(ERRNO_INVAL);
        }
        let host = env.data().clone();
        let mut bytes = vec![0u8; len as usize];
        getrandom::fill(&mut bytes).map_err(|e| RuntimeError::new(format!("random_get: {e}")))?;
        host.write(&mut env, buf as u32 as u64, &bytes)
            .map_err(trap)?;
        Ok(ERRNO_SUCCESS)
    }
}

/// `clock_time_get(id, precision, time)`: write an `u64` nanosecond timestamp.
pub fn clock_time_get(
) -> impl Fn(FunctionEnvMut<Arc<HostState>>, i32, i64, i32) -> Result<i32, RuntimeError> + Send + Sync
{
    move |mut env: FunctionEnvMut<Arc<HostState>>, id: i32, _precision: i64, time: i32| {
        let id = id as u32;
        if id > CLOCK_THREAD_CPUTIME {
            return Ok(ERRNO_INVAL);
        }
        let host = env.data().clone();
        let ns = if id == CLOCK_REALTIME {
            host.clock.realtime_ns()
        } else {
            host.clock.monotonic_ns()
        };
        host.write_u64(&mut env, time as u32 as u64, ns)
            .map_err(trap)?;
        Ok(ERRNO_SUCCESS)
    }
}

/// `fd_write(fd, iovs, n, nwritten)`: the kernel's console output.
pub fn fd_write(
) -> impl Fn(FunctionEnvMut<Arc<HostState>>, i32, i32, i32, i32) -> Result<i32, RuntimeError> + Send + Sync
{
    move |mut env: FunctionEnvMut<Arc<HostState>>, fd: i32, iovs: i32, n: i32, nwritten: i32| {
        let host = env.data().clone();
        let iovecs = read_iovecs(&host, &env, iovs, n)?;
        let mut total: u32 = 0;
        for (ptr, len) in iovecs {
            if len == 0 {
                continue;
            }
            let bytes = host.read(&env, ptr as u64, len as usize).map_err(trap)?;
            match fd {
                1 => host.console.write(&bytes),
                2 => host.console.write_err(&bytes),
                _ => return Ok(ERRNO_BADF),
            }
            total += len;
        }
        host.write_u32(&mut env, nwritten as u32 as u64, total)
            .map_err(trap)?;
        Ok(ERRNO_SUCCESS)
    }
}

/// `fd_read(fd, iovs, n, nread)`: console input, or a read of the initrd.
pub fn fd_read(
) -> impl Fn(FunctionEnvMut<Arc<HostState>>, i32, i32, i32, i32) -> Result<i32, RuntimeError> + Send + Sync
{
    move |mut env: FunctionEnvMut<Arc<HostState>>, fd: i32, iovs: i32, n: i32, nread: i32| {
        let host = env.data().clone();
        let iovecs = read_iovecs(&host, &env, iovs, n)?;
        let mut total: u32 = 0;
        match fd {
            0 => {
                for (ptr, len) in iovecs {
                    if len == 0 {
                        continue;
                    }
                    let bytes = host.console.read_input(len as usize);
                    let got = bytes.len() as u32;
                    if got > 0 {
                        host.write(&mut env, ptr as u64, &bytes).map_err(trap)?;
                    }
                    total += got;
                    if got < len {
                        break;
                    }
                }
                if total == 0 && n > 0 {
                    return Ok(ERRNO_AGAIN);
                }
            }
            _ => {
                let mut fds = host.fds.lock().unwrap_or_else(|e| e.into_inner());
                let file = match fds.get_mut(fd as u32) {
                    Some(Fd::File { data, pos }) => Some((data.clone(), *pos)),
                    Some(_) => None,
                    None => return Ok(ERRNO_BADF),
                };
                let Some((data, mut offset)) = file else {
                    return Ok(ERRNO_BADF);
                };
                for (ptr, len) in iovecs {
                    let remaining = data.len().saturating_sub(offset);
                    let take = (len as usize).min(remaining);
                    if take > 0 {
                        host.write(&mut env, ptr as u64, &data[offset..offset + take])
                            .map_err(trap)?;
                    }
                    offset += take;
                    total += take as u32;
                    if take < len as usize {
                        break;
                    }
                }
                if let Some(Fd::File { pos, .. }) = fds.get_mut(fd as u32) {
                    *pos = offset;
                }
            }
        }
        host.write_u32(&mut env, nread as u32 as u64, total)
            .map_err(trap)?;
        Ok(ERRNO_SUCCESS)
    }
}

/// `args_sizes_get(argc, size)`: the kernel's command line.
pub fn args_sizes_get(
) -> impl Fn(FunctionEnvMut<Arc<HostState>>, i32, i32) -> Result<i32, RuntimeError> + Send + Sync {
    move |mut env: FunctionEnvMut<Arc<HostState>>, argc: i32, size: i32| {
        let host = env.data().clone();
        let total: usize = host.args.iter().map(|a| a.len()).sum();
        host.write_u32(&mut env, argc as u32 as u64, host.args.len() as u32)
            .map_err(trap)?;
        host.write_u32(&mut env, size as u32 as u64, total as u32)
            .map_err(trap)?;
        Ok(ERRNO_SUCCESS)
    }
}

/// `args_get(argv, buf)`: pointers first, then the NUL-terminated strings.
pub fn args_get(
) -> impl Fn(FunctionEnvMut<Arc<HostState>>, i32, i32) -> Result<i32, RuntimeError> + Send + Sync {
    move |mut env: FunctionEnvMut<Arc<HostState>>, argv: i32, buf: i32| {
        let host = env.data().clone();
        let args = host.args.clone();
        let mut string_ptr = buf as u32 as u64;
        for (i, arg) in args.iter().enumerate() {
            host.write_u32(
                &mut env,
                argv as u32 as u64 + 4 * i as u64,
                string_ptr as u32,
            )
            .map_err(trap)?;
            host.write(&mut env, string_ptr, arg).map_err(trap)?;
            string_ptr += arg.len() as u64;
        }
        Ok(ERRNO_SUCCESS)
    }
}

/// `fd_prestat_get(fd, buf)`: the preopened directory's name length.
pub fn fd_prestat_get(
) -> impl Fn(FunctionEnvMut<Arc<HostState>>, i32, i32) -> Result<i32, RuntimeError> + Send + Sync {
    move |mut env: FunctionEnvMut<Arc<HostState>>, fd: i32, buf: i32| {
        let host = env.data().clone();
        let name_len = {
            let fds = host.fds.lock().unwrap_or_else(|e| e.into_inner());
            match fds.get(fd as u32) {
                Some(Fd::Dir { name, .. }) => name.len() as u32,
                _ => return Ok(ERRNO_BADF),
            }
        };
        let buf = buf as u32 as u64;
        host.write_u32(&mut env, buf, 0).map_err(trap)?; // tag 0: directory
        host.write_u32(&mut env, buf + 4, name_len).map_err(trap)?;
        Ok(ERRNO_SUCCESS)
    }
}

/// `path_open(dirfd, ..., path, path_len, oflags, ..., opened)`: open an initrd
/// file read-only.  Write flags are refused with `EROFS`; nothing is created.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub fn path_open() -> impl Fn(
    FunctionEnvMut<Arc<HostState>>,
    i32,
    i32,
    i32,
    i32,
    i32,
    i64,
    i64,
    i32,
    i32,
) -> Result<i32, RuntimeError>
       + Send
       + Sync {
    move |mut env: FunctionEnvMut<Arc<HostState>>,
          dirfd: i32,
          _dirflags: i32,
          path: i32,
          path_len: i32,
          oflags: i32,
          _rights_base: i64,
          _rights_inheriting: i64,
          _fdflags: i32,
          opened: i32| {
        let host = env.data().clone();
        let oflags = oflags as u32;
        if oflags & (OFLAGS_CREAT | OFLAGS_TRUNC) != 0 {
            // Only a preopened directory can be opened into, and only for reading.
            let is_dir = {
                let fds = host.fds.lock().unwrap_or_else(|e| e.into_inner());
                matches!(fds.get(dirfd as u32), Some(Fd::Dir { .. }))
            };
            return Ok(if is_dir { ERRNO_ROFS } else { ERRNO_BADF });
        }
        let raw = host
            .read(&env, path as u32 as u64, path_len.max(0) as usize)
            .map_err(trap)?;
        let name = String::from_utf8_lossy(&raw).to_string();
        let name = name.trim_start_matches(['.', '/']).to_string();
        let mut fds = host.fds.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(fds.get(dirfd as u32), Some(Fd::Dir { .. })) {
            return Ok(if fds.get(dirfd as u32).is_some() {
                ERRNO_NOTDIR
            } else {
                ERRNO_BADF
            });
        }
        let data = match fds.get(dirfd as u32) {
            Some(Fd::Dir { files, .. }) => files.get(&name).cloned(),
            _ => None,
        };
        let Some(data) = data else {
            return Ok(ERRNO_NOENT);
        };
        if oflags & OFLAGS_DIRECTORY != 0 {
            return Ok(ERRNO_NOTDIR);
        }
        let fd = fds.open_file(data);
        drop(fds);
        host.write_u32(&mut env, opened as u32 as u64, fd)
            .map_err(trap)?;
        Ok(ERRNO_SUCCESS)
    }
}

/// `fd_close(fd)`: only open files may be closed.
pub fn fd_close(
) -> impl Fn(FunctionEnvMut<Arc<HostState>>, i32) -> Result<i32, RuntimeError> + Send + Sync {
    move |env: FunctionEnvMut<Arc<HostState>>, fd: i32| {
        let host = env.data().clone();
        let mut fds = host.fds.lock().unwrap_or_else(|e| e.into_inner());
        if fds.close(fd as u32) {
            Ok(ERRNO_SUCCESS)
        } else {
            Ok(ERRNO_BADF)
        }
    }
}

/// `fd_filestat_get(fd, buf)`: a 64-byte WASI `filestat`.
pub fn fd_filestat_get(
) -> impl Fn(FunctionEnvMut<Arc<HostState>>, i32, i32) -> Result<i32, RuntimeError> + Send + Sync {
    move |mut env: FunctionEnvMut<Arc<HostState>>, fd: i32, buf: i32| {
        let host = env.data().clone();
        let (filetype, size) = {
            let fds = host.fds.lock().unwrap_or_else(|e| e.into_inner());
            match fds.get(fd as u32) {
                None => return Ok(ERRNO_BADF),
                Some(Fd::File { data, .. }) => (FILETYPE_REGULAR_FILE, data.len() as u64),
                Some(Fd::Dir { .. }) => (FILETYPE_DIRECTORY, 0),
                Some(_) => (FILETYPE_CHARACTER_DEVICE, 0),
            }
        };
        let buf = buf as u32 as u64;
        host.write(&mut env, buf, &[0u8; 64]).map_err(trap)?;
        host.write(&mut env, buf + 16, &[filetype]).map_err(trap)?;
        host.write_u64(&mut env, buf + 24, 1).map_err(trap)?; // nlink
        host.write_u64(&mut env, buf + 32, size).map_err(trap)?; // size
        Ok(ERRNO_SUCCESS)
    }
}

/// Parse an array of `(ptr, len)` WASI iovecs.
fn read_iovecs(
    host: &HostState,
    store: &impl wasmer::AsStoreRef,
    iovs: i32,
    n: i32,
) -> Result<Vec<(u32, u32)>, RuntimeError> {
    if !(0..=1024).contains(&n) {
        return Err(RuntimeError::new(format!("implausible iovec count {n}")));
    }
    let mut out = Vec::with_capacity(n as usize);
    for i in 0..n as u64 {
        let base = iovs as u32 as u64 + 8 * i;
        let ptr = host.read_u32(store, base).map_err(trap)?;
        let len = host.read_u32(store, base + 4).map_err(trap)?;
        out.push((ptr, len));
    }
    Ok(out)
}
