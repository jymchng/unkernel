//! Scheduler stress experiment: 100,000 guest task switches.
//!
//! Two guest tasks ping-pong through `wasm_switch_to`; every switch suspends
//! one coroutine and resumes the other, so this measures the steady-state
//! cost of the whole scheduler path (host import, event queue, driver loop,
//! coroutine switch) with no I/O or timers in the way.
//!
//! The PRD requires at least 100,000 transitions (section 4.2).  The test
//! asserts the *state* (switch count, no lost or duplicated resumptions) and
//! records the wall time; it does not assert a latency bound, because that
//! belongs to the benchmark suite.

use std::time::{Duration, Instant};

use unkernel_wasmer::scheduler::{ReturnPolicy, Scheduler, SharedHandle};

mod harness;

use harness::{ExtraImports, Fixture};

/// Two tasks, a shared counter and a hard cap.  Whoever reaches the cap exits
/// the machine, so the run ends exactly after `N` switches.
fn ping_pong_wat(n: u32) -> String {
    format!(
        r#"
(module
  (import "env" "memory" (memory 1))
  (import "unkernel" "wasm_switch_to"
          (func $switch (param i64 i64 i32 i32) (result i64)))
  (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
  (global $n (mut i32) (i32.const 0))

  (func $task_a (export "task_a") (result i32)
    i64.const 0 i64.const 1 i32.const 1 i32.const 0 call $switch drop
    (block $done
      (loop $l
        global.get $n i32.const {n} i32.ge_u
        if
          br $done
        end
        global.get $n i32.const 1 i32.add
        global.set $n
        i64.const 0 i64.const 1 i32.const 0 i32.const 0 call $switch drop
        br $l))
    i32.const 0 call $exit
    unreachable)

  (func $task_b (export "task_b") (result i32)
    (block $done
      (loop $l
        global.get $n i32.const {n} i32.ge_u
        if
          br $done
        end
        global.get $n i32.const 1 i32.add
        global.set $n
        i64.const 1 i64.const 0 i32.const 0 i32.const 0 call $switch drop
        br $l))
    i32.const 0 call $exit
    unreachable)

  (func (export "ret_from_fork") (param i64 i64)
    call $task_b drop)
)
"#,
        n = n
    )
}

#[tokio::test(flavor = "current_thread")]
async fn one_hundred_thousand_switches() {
    const N: u32 = 100_000;
    let shared = SharedHandle::new();
    let trace = harness::new_trace();
    let mut extra = ExtraImports::new(shared.clone(), trace);
    extra.trace_suspends = false;
    extra.wasi_proc_exit = true;
    let fixture = Fixture::build(&ping_pong_wat(N), extra);

    let scheduler = Scheduler::new(
        shared.clone(),
        fixture.store_async(),
        fixture.function("task_a"),
        fixture.function("ret_from_fork"),
        ReturnPolicy::Fatal, // neither task may return: both exit
    );

    let started = Instant::now();
    let exit = tokio::time::timeout(Duration::from_secs(300), scheduler.run())
        .await
        .expect("100k switches must not deadlock")
        .expect("100k switches must not fail");
    let elapsed = started.elapsed();

    let stats = shared.lock().stats;
    assert_eq!(exit.code, 0);
    // One switch starts task B; the ping-pong then performs exactly N more.
    assert_eq!(stats.switches, u64::from(N) + 1, "N+1 switches");
    assert_eq!(stats.suspensions, u64::from(N) + 1);
    assert_eq!(stats.resumptions, u64::from(N));
    assert_eq!(stats.forks, 1);
    assert_eq!(stats.failures, 0);

    eprintln!(
        "100k switches: {elapsed:?} total, {:.2} us/switch, {:.0} switches/s",
        elapsed.as_secs_f64() * 1e6 / f64::from(N),
        f64::from(N) / elapsed.as_secs_f64()
    );
}
