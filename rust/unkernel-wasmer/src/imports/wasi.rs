//! The asynchronous `wasi_snapshot_preview1` imports.
//!
//! `poll_oneoff`, `sched_yield` and `proc_exit` are the only imports that may
//! suspend (`js/core/wasi.ts:16-19`); everything else stays synchronous.
//!
//! # Locking rules for async imports
//!
//! An async import runs *inside* the calling coroutine, which holds the store's
//! write lock.  Two consequences shape `poll_oneoff`:
//!
//! * `env.write().await` before the first suspension point would deadlock, so
//!   the future yields once (`yield_now`) before touching the store;
//! * a store guard must never be held across an `.await` that can suspend,
//!   otherwise every other guest stack would block on the lock.  The guards
//!   below live in explicit scopes that end before the wait.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use wasmer::{AsStoreMut, AsyncFunctionEnvMut, RuntimeError};

use crate::host::HostState;
use crate::scheduler::{SchedulerEvent, SharedHandle};

/// `ESUCCESS`.
pub const ERRNO_SUCCESS: i32 = 0;
/// `EAGAIN`.
pub const ERRNO_AGAIN: i32 = 6;
/// `EBADF`.
pub const ERRNO_BADF: i32 = 8;
/// `EINVAL`.
pub const ERRNO_INVAL: i32 = 28;
/// `ENOENT`.
pub const ERRNO_NOENT: i32 = 44;
/// `ENOTDIR`.
pub const ERRNO_NOTDIR: i32 = 54;
/// `ENOTSUP`.
pub const ERRNO_NOTSUP: i32 = 58;
/// `EROFS`.
pub const ERRNO_ROFS: i32 = 69;

/// `EVENTTYPE_CLOCK`.
const EVENTTYPE_CLOCK: u8 = 0;
/// `SUBCLOCK_ABSTIME`.
const SUBCLOCK_ABSTIME: u16 = 1;

/// Build `wasi_snapshot_preview1.proc_exit`.
///
/// Publishes the exit and never resolves; the driver loop stops and drops every
/// retained guest stack, so no guest code runs after the exit.  This is
/// `js/core/wasi.ts:531-534` exactly.
pub fn proc_exit(shared: SharedHandle) -> impl Fn(i32) -> Pin<Box<dyn Future<Output = ()>>> {
    move |code: i32| {
        {
            let mut state = shared.lock();
            let task = state.current_task.unwrap_or(crate::scheduler::MAIN_TASK);
            state.push(SchedulerEvent::Exit {
                task,
                code: code as u32,
            });
            state.wake_driver();
        }
        Box::pin(futures::future::pending::<()>())
    }
}

/// Build `wasi_snapshot_preview1.sched_yield`.
///
/// A cooperative scheduling point: the guest stays runnable but the host gets
/// to run.  It must genuinely yield — an import that returned immediately would
/// let a busy guest starve the host forever — so it hands control back to the
/// driver once and then reports success.
pub fn sched_yield(shared: SharedHandle) -> impl Fn() -> Pin<Box<dyn Future<Output = i32>>> {
    move || {
        {
            let mut state = shared.lock();
            let task = state.current_task.unwrap_or(crate::scheduler::MAIN_TASK);
            state.push(SchedulerEvent::Yield { task });
            state.wake_driver();
        }
        Box::pin(async move {
            tokio::task::yield_now().await;
            ERRNO_SUCCESS
        })
    }
}

/// One parsed `poll_oneoff` subscription (`js/core/wasi.ts:256-273`).
///
/// Only `EVENTTYPE_CLOCK` (0) and the two fd kinds (1 = read, 2 = write) reach
/// the readiness test; every other tag is handled as an ordinary fd, which is
/// also what the JavaScript host does (`READY` has entries only for those).
#[derive(Debug, Clone, Copy)]
struct Subscription {
    userdata: u64,
    tag: u8,
    clock: u32,
    deadline_ns: u64,
    fd: u32,
}

/// One ready event, as written back to the guest.
#[derive(Debug, Clone, Copy)]
struct PollEvent {
    userdata: u64,
    tag: u8,
    error: u16,
    nbytes: u64,
}

/// Build `wasi_snapshot_preview1.poll_oneoff`: the guest's idle path.
///
/// Mirrors `js/core/wasi.ts:481-524`: return the ready events immediately, or
/// suspend until the earliest clock deadline (or console input) and then return
/// whatever became ready.
#[allow(clippy::type_complexity)]
pub fn poll_oneoff() -> impl Fn(
    AsyncFunctionEnvMut<Arc<HostState>>,
    i32,
    i32,
    i32,
    i32,
) -> Pin<Box<dyn Future<Output = Result<i32, RuntimeError>>>>
       + Send
       + Sync
       + 'static {
    move |env: AsyncFunctionEnvMut<Arc<HostState>>, inp: i32, out: i32, nsubs: i32, nevents: i32| {
        Box::pin(async move {
            // The calling coroutine holds the store lock; yield once so the
            // store can be acquired below without deadlocking.
            tokio::task::yield_now().await;

            // ---- readiness check (store lock held, no await inside) --------
            let subs = {
                let mut handle = env.write().await;
                let (host, store) = handle.data_and_store_mut();
                let subs = read_subscriptions(host, store, inp, nsubs)?;
                if host.shared.lock().exit.is_some() {
                    // The kernel already exited: park for good.  The driver
                    // drops this future, releasing the stack.
                    return futures::future::pending().await;
                }
                let ready = test_ready(host, &subs);
                if !ready.is_empty() {
                    write_events(host, store, out, nevents, &ready)?;
                    return Ok(ERRNO_SUCCESS);
                }
                subs
            };

            // ---- wait for a deadline or console input ----------------------
            let (deadline, input_ready) = {
                let handle = env.read().await;
                let host = handle.data();
                let deadline = subs
                    .iter()
                    .filter(|s| s.tag == EVENTTYPE_CLOCK)
                    .map(|s| s.deadline_ns)
                    .min();
                (deadline, host.console.input_ready())
            };

            match deadline {
                Some(deadline) => {
                    let now = {
                        let handle = env.read().await;
                        handle.data().clock.monotonic_ns()
                    };
                    // Clamp: a hostile or buggy guest can pass an arbitrarily
                    // large timeout, and `tokio::time::sleep` panics past its
                    // internal maximum.  Waking early only costs a re-poll.
                    let wait = deadline
                        .saturating_sub(now)
                        .min(Duration::from_secs(3600).as_nanos() as u64);
                    let sleep = tokio::time::sleep(Duration::from_nanos(wait));
                    tokio::pin!(sleep);
                    // A console wake ends the wait early even when the wake was
                    // for another descriptor: the readiness re-check below
                    // reports whatever actually became ready, and the kernel
                    // simply polls again (`Kernel.wake` does the same).
                    tokio::select! {
                        _ = &mut sleep => {}
                        _ = input_ready.notified() => {}
                    }
                }
                None => {
                    // Only fd subscriptions: wait for console input.  An EOF
                    // also wakes us, so the guest cannot park forever.
                    input_ready.notified().await;
                }
            }

            // ---- report what became ready ----------------------------------
            let mut handle = env.write().await;
            let (host, store) = handle.data_and_store_mut();
            let ready = test_ready(host, &subs);
            write_events(host, store, out, nevents, &ready)?;
            Ok(ERRNO_SUCCESS)
        })
    }
}

fn read_subscriptions(
    host: &HostState,
    store: &mut impl AsStoreMut,
    inp: i32,
    nsubs: i32,
) -> Result<Vec<Subscription>, RuntimeError> {
    if !(0..=1024).contains(&nsubs) {
        return Err(RuntimeError::new(format!(
            "implausible subscription count {nsubs}"
        )));
    }
    let mut out = Vec::with_capacity(nsubs as usize);
    for i in 0..nsubs as u64 {
        let base = inp as u32 as u64 + 48 * i;
        let bytes = host
            .read(&*store, base, 48)
            .map_err(|e| RuntimeError::new(e.to_string()))?;
        let u64_at = |o: usize| u64::from_le_bytes(bytes[o..o + 8].try_into().unwrap_or([0; 8]));
        let u32_at = |o: usize| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap_or([0; 4]));
        let u16_at = |o: usize| u16::from_le_bytes(bytes[o..o + 2].try_into().unwrap_or([0; 2]));
        let userdata = u64_at(0);
        let tag = bytes[8];
        if tag == EVENTTYPE_CLOCK {
            let clock = u32_at(16);
            let timeout = u64_at(24);
            let absolute = u16_at(40) & SUBCLOCK_ABSTIME != 0;
            let deadline_ns = if absolute {
                timeout
            } else {
                clock_ns(host, clock).saturating_add(timeout)
            };
            out.push(Subscription {
                userdata,
                tag,
                clock,
                deadline_ns,
                fd: 0,
            });
        } else {
            out.push(Subscription {
                userdata,
                tag,
                clock: 0,
                deadline_ns: 0,
                fd: u32_at(16),
            });
        }
    }
    Ok(out)
}

fn clock_ns(host: &HostState, id: u32) -> u64 {
    if id == 0 {
        host.clock.realtime_ns()
    } else {
        host.clock.monotonic_ns()
    }
}

/// The subscriptions that are ready right now (`js/core/wasi.ts:275-311`).
fn test_ready(host: &HostState, subs: &[Subscription]) -> Vec<PollEvent> {
    let mut events = Vec::new();
    for s in subs {
        let mut ev = PollEvent {
            userdata: s.userdata,
            tag: s.tag,
            error: 0,
            nbytes: 0,
        };
        if s.tag == EVENTTYPE_CLOCK {
            if clock_ns(host, s.clock) >= s.deadline_ns {
                events.push(ev);
            }
            continue;
        }
        let kind = {
            let fds = host.fds.lock().unwrap_or_else(|e| e.into_inner());
            match fds.get(s.fd) {
                None => None,
                Some(crate::services::Fd::Stdin) => Some(1u8),
                Some(crate::services::Fd::Stdout) => Some(2),
                Some(crate::services::Fd::Stderr) => Some(3),
                Some(crate::services::Fd::Dir { .. }) => Some(4),
                Some(crate::services::Fd::File { data, pos }) => {
                    ev.nbytes = (data.len() - *pos) as u64;
                    Some(5)
                }
            }
        };
        match kind {
            // Unknown descriptor: report EBADF.
            None => ev.error = ERRNO_BADF as u16,
            // A directory cannot be read or written.
            Some(4) => ev.error = ERRNO_BADF as u16,
            Some(1) => {
                let queued = host.console.pending_input() as u64;
                if queued == 0 {
                    if host.console.input_closed() {
                        // End of input: readable, zero bytes.
                        events.push(ev);
                    }
                    continue;
                }
                ev.nbytes = queued;
            }
            Some(_) => {}
        }
        events.push(ev);
    }
    events
}

/// Write the ready events (`js/core/wasi.ts:313-323`).
fn write_events(
    host: &HostState,
    store: &mut impl AsStoreMut,
    out: i32,
    nevents: i32,
    events: &[PollEvent],
) -> Result<(), RuntimeError> {
    for (i, ev) in events.iter().enumerate() {
        let mut b = [0u8; 32];
        b[0..8].copy_from_slice(&ev.userdata.to_le_bytes());
        b[8..10].copy_from_slice(&ev.error.to_le_bytes());
        b[10] = ev.tag;
        b[16..24].copy_from_slice(&ev.nbytes.to_le_bytes());
        host.write(store, out as u32 as u64 + 32 * i as u64, &b)
            .map_err(|e| RuntimeError::new(e.to_string()))?;
    }
    host.write_u32(store, nevents as u32 as u64, events.len() as u32)
        .map_err(|e| RuntimeError::new(e.to_string()))?;
    Ok(())
}
