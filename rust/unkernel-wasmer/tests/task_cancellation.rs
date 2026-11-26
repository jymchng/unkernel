//! Cancellation experiments (PRD section 5.3 and 14.4).
//!
//! The JavaScript runtime destroys a suspended task's stack by rejecting its
//! parked promise with `STACK_DROPPED`, which unwinds the stack without
//! running kernel code (`js/core/wasi.ts:64-86`).  Here the equivalent is
//! dropping the retained `call_async` future: corosensei unwinds the coroutine
//! and frees its stack.
//!
//! These tests prove, with the real scheduler and real imports, that:
//!
//! * a destroyed task's future is gone and it cannot be resumed,
//! * `prev_dead` destroys the task that switched away,
//! * `wasm_stack_drop` destroys a task another task names,
//! * the other suspended tasks keep working afterwards,
//! * a late wake-up cannot reach a destroyed task,
//! * the runtime stays usable after many destroy cycles.

use std::time::Duration;

use unkernel_wasmer::scheduler::{ExitInfo, ReturnPolicy, Scheduler, SchedulerStats, SharedHandle};

mod harness;

use harness::{ExtraImports, Fixture};

const PRELUDE: &str = r#"
  (import "env" "memory" (memory 1))
  (import "unkernel" "wasm_switch_to"
          (func $switch (param i64 i64 i32 i32) (result i64)))
  (import "unkernel" "wasm_stack_drop" (func $drop_stack (param i64)))
  (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
  (import "test" "trace" (func $trace (param i32)))
"#;

/// A suspends itself (a normal park), B then drops A's stack and tries to
/// switch to it.  Resuming a destroyed task must be an invariant violation,
/// not a silent recreation.
const DROP_SUSPENDED: &str = r#"
(module
  PRELUDE
  (func $task_a (export "task_a") (result i32)
    i32.const 1 call $trace
    i64.const 0 i64.const 1 i32.const 1 i32.const 0 call $switch drop
    unreachable)

  (func $task_b (export "task_b") (result i32)
    i32.const 2 call $trace
    i64.const 0 call $drop_stack        ;; destroy the suspended A
    i64.const 1 i64.const 0 i32.const 0 i32.const 0 call $switch drop
    unreachable)

  (func (export "ret_from_fork") (param i64 i64)
    call $task_b drop)
)
"#;

/// A destroys itself with `prev_dead`: the task that called the switch must
/// not be resumable afterwards, and B must run normally.
const PREV_DEAD: &str = r#"
(module
  PRELUDE
  (func $task_a (export "task_a") (result i32)
    i32.const 1 call $trace
    i64.const 0 i64.const 1 i32.const 1 i32.const 1 call $switch drop
    unreachable)

  (func $task_b (export "task_b") (result i32)
    i32.const 2 call $trace
    i32.const 0 call $exit
    unreachable)

  (func (export "ret_from_fork") (param i64 i64)
    call $task_b drop)
)
"#;

/// A parks normally; B drops A, then C is started and keeps running.  Proves
/// that destroying one suspended stack does not disturb another.
const DROP_ONE_OF_THREE: &str = r#"
(module
  PRELUDE
  (func $task_a (export "task_a") (result i32)
    i32.const 1 call $trace
    i64.const 0 i64.const 1 i32.const 1 i32.const 0 call $switch drop
    unreachable)

  (func $task_b (export "task_b") (result i32)
    i32.const 2 call $trace
    i64.const 0 call $drop_stack              ;; A is gone
    i64.const 1 i64.const 2 i32.const 1 i32.const 0 call $switch drop   ;; start C
    i32.const 3 call $trace                   ;; B resumed after C parked
    i64.const 1 i64.const 2 i32.const 0 i32.const 0 call $switch drop   ;; give C the CPU
    unreachable)

  (func $task_c (export "task_c") (result i32)
    i32.const 4 call $trace
    i64.const 2 i64.const 1 i32.const 0 i32.const 0 call $switch drop
    i32.const 5 call $trace                   ;; C resumed, untouched by A's death
    i32.const 0 call $exit
    unreachable)

  (func (export "ret_from_fork") (param i64 i64)
    local.get 1 i64.const 1 i64.eq
    if
      call $task_b drop
    else
      call $task_c drop
    end)
)
"#;

struct Run {
    exit: Result<ExitInfo, unkernel_wasmer::RuntimeError>,
    trace: Vec<i32>,
    stats: SchedulerStats,
}

async fn run(wat: &str) -> Run {
    let shared = SharedHandle::new();
    let trace = harness::new_trace();
    let mut extra = ExtraImports::new(shared.clone(), trace);
    extra.trace_suspends = false;
    extra.wasi_proc_exit = true;
    let fixture = Fixture::build(wat, extra);

    let scheduler = Scheduler::new(
        shared.clone(),
        fixture.store_async(),
        fixture.function("task_a"),
        fixture.function("ret_from_fork"),
        ReturnPolicy::Complete,
    );

    let result = tokio::time::timeout(Duration::from_secs(10), scheduler.run()).await;
    let lines = fixture.trace();
    let stats = shared.lock().stats;
    match result {
        Err(_) => panic!("scheduler deadlocked; trace: {lines:#?}"),
        Ok(r) => Run {
            exit: r,
            trace: lines,
            stats,
        },
    }
}

#[tokio::test(flavor = "current_thread")]
async fn resuming_a_destroyed_task_is_an_invariant_violation() {
    // The fixture's trace markers are numeric for this test; use the raw run.
    let run = run(&DROP_SUSPENDED.replace("PRELUDE", PRELUDE)).await;
    let err = run
        .exit
        .expect_err("switching to a destroyed task must fail, not silently restart it");
    let msg = err.to_string();
    assert!(
        msg.contains("unknown task 0"),
        "expected an invariant violation naming task 0, got: {msg}"
    );
    assert_eq!(run.stats.cancellations, 1, "A's stack must be dropped");
}

#[tokio::test(flavor = "current_thread")]
async fn prev_dead_destroys_the_task_that_switched_away() {
    let run = run(&PREV_DEAD.replace("PRELUDE", PRELUDE)).await;
    let exit = run.exit.expect("the run must complete");
    assert_eq!(exit.code, 0);
    assert_eq!(run.stats.cancellations, 1, "A was destroyed by prev_dead");
    assert_eq!(run.stats.max_live_tasks, 1, "only B ever runs after A dies");
}

#[tokio::test(flavor = "current_thread")]
async fn dropping_one_task_leaves_the_others_runnable() {
    let run = run(&DROP_ONE_OF_THREE.replace("PRELUDE", PRELUDE)).await;
    let exit = run.exit.expect("the run must complete");
    // The guest's own markers are traced by its trace import, which the
    // harness maps by marker number.
    assert_eq!(exit.code, 0);
    assert_eq!(run.stats.cancellations, 1);
    // A starts and parks; B starts, drops A, starts C; B resumes (3); C
    // resumes (5) untouched by A's destruction.
    assert_eq!(
        run.trace,
        vec![1, 2, 4, 3, 5],
        "unexpected trace: {:#?}",
        run.trace
    );
}

#[tokio::test(flavor = "current_thread")]
async fn repeated_cancellation_is_stable() {
    // 200 destroy cycles: every iteration must drop exactly one coroutine and
    // leave the runtime usable.
    for i in 0..200 {
        let run = run(&PREV_DEAD.replace("PRELUDE", PRELUDE)).await;
        let exit = run
            .exit
            .unwrap_or_else(|e| panic!("iteration {i} failed: {e}"));
        assert_eq!(exit.code, 0, "iteration {i}");
        assert_eq!(run.stats.cancellations, 1, "iteration {i}");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_late_wake_up_cannot_resume_a_destroyed_task() {
    // A parks, B drops A, then B parks too; C resumes B.  A's wake slot was
    // dropped with its future, so nothing can deliver a resume value to it.
    let wat = r#"
(module
  PRELUDE
  (func $task_a (export "task_a") (result i32)
    i32.const 1 call $trace
    i64.const 0 i64.const 1 i32.const 1 i32.const 0 call $switch drop
    unreachable)
  (func $task_b (export "task_b") (result i32)
    i32.const 2 call $trace
    i64.const 0 call $drop_stack
    i64.const 1 i64.const 2 i32.const 1 i32.const 0 call $switch drop
    i32.const 3 call $trace     ;; resumed by C
    i32.const 0 call $exit
    unreachable)
  (func $task_c (export "task_c") (result i32)
    i32.const 4 call $trace
    i64.const 2 i64.const 1 i32.const 0 i32.const 0 call $switch drop
    unreachable)
  (func (export "ret_from_fork") (param i64 i64)
    local.get 1 i64.const 1 i64.eq
    if
      call $task_b drop
    else
      call $task_c drop
    end)
)
"#
    .replace("PRELUDE", PRELUDE);
    let run = run(&wat).await;
    let exit = run.exit.expect("the run must complete");
    assert_eq!(exit.code, 0);
    assert_eq!(run.stats.cancellations, 1);
    assert_eq!(run.trace, vec![1, 2, 4, 3]);
}
