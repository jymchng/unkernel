//! WASI import semantics, exercised through the *production* import registry.
//!
//! Each guest export is a tiny WAT function that calls one import the way the
//! Linux kernel calls it and returns the errno.  The host then inspects guest
//! memory or the console to see what the import actually did, so a regression
//! in an import shows up as a wrong errno, a wrong structure layout, or a
//! missing trap.
//!
//! Errno values are the ones the kernel expects (`js/core/wasi.ts:27-36`):
//! `SUCCESS 0`, `AGAIN 6`, `BADF 8`, `INVAL 28`, `NOENT 44`, `NOTDIR 54`,
//! `ROFS 69`.

mod harness;

use std::time::Duration;

use harness::Fixture;
use unkernel_wasmer::scheduler::{ReturnPolicy, Scheduler};

const SUCCESS: i32 = 0;
const AGAIN: i32 = 6;
const BADF: i32 = 8;
const INVAL: i32 = 28;
const NOENT: i32 = 44;
const ROFS: i32 = 69;

/// Shared prelude: the memory import, the WASI imports the tests use, and a
/// data segment holding the initrd-like file name and a small text.
const PRELUDE: &str = r#"
  (import "env" "memory" (memory 4))
  (import "wasi_snapshot_preview1" "fd_write" (func $fd_write (param i32 i32 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "fd_read" (func $fd_read (param i32 i32 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "clock_time_get" (func $clock (param i32 i64 i32) (result i32)))
  (import "wasi_snapshot_preview1" "random_get" (func $random (param i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "args_sizes_get" (func $args_sizes (param i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "args_get" (func $args_get (param i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "fd_prestat_get" (func $prestat (param i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "path_open"
          (func $path_open (param i32 i32 i32 i32 i32 i64 i64 i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "fd_close" (func $fd_close (param i32) (result i32)))
  (import "wasi_snapshot_preview1" "fd_filestat_get" (func $filestat (param i32 i32) (result i32)))
  (import "wasi_snapshot_preview1" "poll_oneoff"
          (func $poll (param i32 i32 i32 i32) (result i32)))

  ;; Data layout: 1024 = text for fd_write, 1060 = "initrd", 1100 = "missing",
  ;; 1200 = iovec array, 1300 = scratch for results, 2000 = WASI structures.
  (data (i32.const 1024) "hello\n")
  (data (i32.const 1060) "initrd")
  (data (i32.const 1100) "missing")
"#;

fn fixture(wat: &str) -> Fixture {
    Fixture::with_registry(
        &wat.replace("PRELUDE", PRELUDE),
        &[("initrd", b"initramfs-bytes-0123456789")],
        &["vmlinux", "console=hvc0 rdinit=/init"],
    )
}

/// One iovec at 1200 pointing at (ptr, len).
const IOVEC: &str = r#"
    (func $iov (param $ptr i32) (param $len i32)
      i32.const 1200 local.get $ptr i32.store
      i32.const 1204 local.get $len i32.store)
"#;

#[test]
fn fd_write_writes_to_the_console() {
    let wat = r#"
(module
  PRELUDE
  IOV
  (func (export "run") (result i32)
    i32.const 1024 i32.const 6 call $iov        ;; "hello\n"
    i32.const 1 i32.const 1200 i32.const 1 i32.const 1300 call $fd_write))
"#
    .replace("PRELUDE", PRELUDE)
    .replace("IOV", IOVEC);
    let fixture = fixture(&wat);
    assert_eq!(fixture.call_i32("run").unwrap(), SUCCESS);
    assert_eq!(fixture.console_output(), "hello\n");
    assert_eq!(fixture.read_u32(1300), 6, "nwritten must be reported");
}

#[test]
fn fd_write_to_an_unknown_fd_is_ebadf() {
    let wat = r#"
(module
  PRELUDE
  IOV
  (func (export "run") (result i32)
    i32.const 1024 i32.const 6 call $iov
    i32.const 7 i32.const 1200 i32.const 1 i32.const 1300 call $fd_write))
"#
    .replace("PRELUDE", PRELUDE)
    .replace("IOV", IOVEC);
    let fixture = fixture(&wat);
    assert_eq!(fixture.call_i32("run").unwrap(), BADF);
    assert_eq!(fixture.console_output(), "");
}

#[test]
fn clock_time_get_returns_a_monotonic_timestamp() {
    let wat = r#"
(module
  PRELUDE
  (func (export "run") (result i32)
    i32.const 1 i64.const 1 i32.const 1300 call $clock
    drop
    i32.const 1 i64.const 1 i32.const 1308 call $clock))
"#
    .replace("PRELUDE", PRELUDE);
    let fixture = fixture(&wat);
    assert_eq!(fixture.call_i32("run").unwrap(), SUCCESS);
    let first = fixture.read_u64(1300);
    let second = fixture.read_u64(1308);
    assert!(first > 0, "monotonic clock must be non-zero");
    assert!(second >= first, "monotonic clock must not go backwards");
}

#[test]
fn clock_time_get_rejects_an_unknown_clock_id() {
    let wat = r#"
(module
  PRELUDE
  (func (export "run") (result i32)
    i32.const 9 i64.const 1 i32.const 1300 call $clock))
"#
    .replace("PRELUDE", PRELUDE);
    assert_eq!(fixture(&wat).call_i32("run").unwrap(), INVAL);
}

#[test]
fn random_get_fills_the_buffer() {
    let wat = r#"
(module
  PRELUDE
  (func (export "run") (result i32)
    i32.const 1400 i32.const 32 call $random))
"#
    .replace("PRELUDE", PRELUDE);
    let fixture = fixture(&wat);
    assert_eq!(fixture.call_i32("run").unwrap(), SUCCESS);
    let bytes = fixture.read_bytes(1400, 32);
    assert!(
        bytes.iter().any(|b| *b != 0),
        "entropy must not be all zeros"
    );
}

#[test]
fn args_report_the_command_line() {
    let wat = r#"
(module
  PRELUDE
  (func (export "run") (result i32)
    i32.const 1300 i32.const 1304 call $args_sizes drop
    i32.const 1500 i32.const 1600 call $args_get))
"#
    .replace("PRELUDE", PRELUDE);
    let fixture = fixture(&wat);
    assert_eq!(fixture.call_i32("run").unwrap(), SUCCESS);
    let argc = fixture.read_u32(1300);
    let size = fixture.read_u32(1304);
    assert_eq!(argc, 2, "argv = [vmlinux, cmdline]");
    assert_eq!(
        size as usize,
        "vmlinux\0".len() + "console=hvc0 rdinit=/init\0".len()
    );
    // The first pointer must point at the first string in the buffer.
    let first = fixture.read_u32(1500);
    assert_eq!(first, 1600);
    let text = fixture.read_bytes(1600, "vmlinux\0".len());
    assert_eq!(&text, b"vmlinux\0");
}

#[test]
fn prestat_describes_the_preopened_root() {
    let wat = r#"
(module
  PRELUDE
  (func (export "run") (result i32)
    i32.const 3 i32.const 1300 call $prestat)
  (func (export "run_bad") (result i32)
    i32.const 9 i32.const 1300 call $prestat))
"#
    .replace("PRELUDE", PRELUDE);
    let fixture = fixture(&wat);
    assert_eq!(fixture.call_i32("run").unwrap(), SUCCESS);
    assert_eq!(fixture.read_u32(1300), 0, "tag 0 = directory");
    assert_eq!(fixture.read_u32(1304), 1, "the preopen is named /");
    assert_eq!(fixture.call_i32("run_bad").unwrap(), BADF);
}

#[test]
fn path_open_reads_the_initrd_and_closes_it() {
    let wat = r#"
(module
  PRELUDE
  IOV
  (func (export "run") (result i32)
    ;; path_open(dirfd=3, ".", path="initrd", oflags=0, opened=&1300)
    i32.const 3 i32.const 0 i32.const 1060 i32.const 6 i32.const 0
    i64.const 0 i64.const 0 i32.const 0 i32.const 1300
    call $path_open
    drop
    ;; fd_filestat_get(fd, &1400): size lives at +32
    i32.const 1300 i32.load i32.const 1400 call $filestat
    drop
    ;; fd_read 8 bytes into 1500
    i32.const 1500 i32.const 8 call $iov
    i32.const 1300 i32.load i32.const 1200 i32.const 1 i32.const 1304 call $fd_read
    drop
    ;; fd_close(fd)
    i32.const 1300 i32.load call $fd_close))
"#
    .replace("PRELUDE", PRELUDE)
    .replace("IOV", IOVEC);
    let fixture = fixture(&wat);
    assert_eq!(fixture.call_i32("run").unwrap(), SUCCESS);
    assert_eq!(
        fixture.read_u64(1400 + 32),
        b"initramfs-bytes-0123456789".len() as u64,
        "initrd size"
    );
    assert_eq!(fixture.read_bytes(1400 + 16, 1)[0], 4, "regular file");
    assert_eq!(fixture.read_u32(1304), 8, "eight bytes read");
    assert_eq!(&fixture.read_bytes(1500, 8), b"initramf");
}

#[test]
fn path_open_of_a_missing_file_is_enoent() {
    let wat = r#"
(module
  PRELUDE
  (func (export "run") (result i32)
    i32.const 3 i32.const 0 i32.const 1100 i32.const 7 i32.const 0
    i64.const 0 i64.const 0 i32.const 0 i32.const 1300
    call $path_open))
"#
    .replace("PRELUDE", PRELUDE);
    assert_eq!(fixture(&wat).call_i32("run").unwrap(), NOENT);
}

#[test]
fn path_open_with_create_is_read_only_filesystem() {
    let wat = r#"
(module
  PRELUDE
  (func (export "run") (result i32)
    i32.const 3 i32.const 0 i32.const 1060 i32.const 6 i32.const 1
    i64.const 0 i64.const 0 i32.const 0 i32.const 1300
    call $path_open))
"#
    .replace("PRELUDE", PRELUDE);
    assert_eq!(fixture(&wat).call_i32("run").unwrap(), ROFS);
}

#[test]
fn fd_read_without_input_is_eagain() {
    let wat = r#"
(module
  PRELUDE
  IOV
  (func (export "run") (result i32)
    i32.const 1500 i32.const 8 call $iov
    i32.const 0 i32.const 1200 i32.const 1 i32.const 1300 call $fd_read))
"#
    .replace("PRELUDE", PRELUDE)
    .replace("IOV", IOVEC);
    assert_eq!(fixture(&wat).call_i32("run").unwrap(), AGAIN);
}

/// `poll_oneoff` may only be called from an async guest call (it yields), so
/// this test drives it through the real scheduler, exactly as the kernel does.
#[tokio::test(flavor = "current_thread")]
async fn poll_oneoff_returns_a_ready_clock_immediately() {
    // A zero-timeout relative clock subscription is always ready, so the
    // import must return without suspending.
    let wat = r#"
(module
  PRELUDE
  (func (export "run") (result i32)
    ;; subscription at 2000: userdata=0x42, tag=0 (clock), id=1, timeout=0
    i32.const 2000 i64.const 0x42 i64.store
    i32.const 2008 i32.const 0 i32.store8
    i32.const 2016 i32.const 1 i32.store
    i32.const 2024 i64.const 0 i64.store
    i32.const 2040 i32.const 0 i32.store16
    i32.const 2000 i32.const 2100 i32.const 1 i32.const 2300 call $poll
    drop
    i32.const 0 call $exit
    unreachable))
"#
    .replace("PRELUDE", PRELUDE)
    .replace(
        "(import \"wasi_snapshot_preview1\" \"poll_oneoff\"",
        "(import \"wasi_snapshot_preview1\" \"proc_exit\" (func $exit (param i32)))\n  (import \"wasi_snapshot_preview1\" \"poll_oneoff\"",
    );
    let fixture = fixture(&wat);
    let scheduler = Scheduler::new(
        fixture.shared.clone(),
        fixture.store_async(),
        fixture.function("run"),
        fixture.function("run"),
        ReturnPolicy::Fatal,
    );
    let exit = tokio::time::timeout(Duration::from_secs(10), scheduler.run())
        .await
        .expect("poll_oneoff must not deadlock")
        .expect("the run must not fail");
    assert_eq!(exit.code, 0);
    assert_eq!(fixture.read_u32(2300), 1, "one event reported");
    assert_eq!(fixture.read_u64(2100), 0x42, "userdata echoed");
    assert_eq!(fixture.read_u32(2100 + 8) & 0xffff, 0, "no error");
    assert_eq!(fixture.read_bytes(2100 + 10, 1)[0], 0, "event type clock");
}

#[test]
fn an_out_of_bounds_iovec_traps_the_guest() {
    // A guest that hands the host a pointer outside its memory must trap, not
    // silently read host memory.
    let wat = r#"
(module
  PRELUDE
  IOV
  (func (export "run") (result i32)
    i32.const 0x7fffffff i32.const 16 call $iov
    i32.const 1 i32.const 1200 i32.const 1 i32.const 1300 call $fd_write))
"#
    .replace("PRELUDE", PRELUDE)
    .replace("IOV", IOVEC);
    let fixture = fixture(&wat);
    let err = fixture
        .call_i32("run")
        .expect_err("an out-of-bounds iovec must trap");
    assert!(
        err.to_string().contains("out-of-bounds"),
        "unexpected trap: {err}"
    );
    assert_eq!(fixture.console_output(), "", "nothing may be written");
}

#[test]
fn an_absurd_iovec_count_traps_the_guest() {
    let wat = r#"
(module
  PRELUDE
  (func (export "run") (result i32)
    i32.const 1 i32.const 1200 i32.const -1 i32.const 1300 call $fd_write))
"#
    .replace("PRELUDE", PRELUDE);
    let err = fixture(&wat)
        .call_i32("run")
        .expect_err("a negative iovec count must trap");
    assert!(
        err.to_string().contains("implausible iovec count"),
        "unexpected trap: {err}"
    );
}
