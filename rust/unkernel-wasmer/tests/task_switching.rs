//! Feasibility gate: three independently suspended guest tasks.
//!
//! This is the experiment the PRD makes a hard gate (section 4.2).  A WAT
//! module exposes three task entry points.  Each task traces its start,
//! switches to the next task through the async host import
//! `unkernel.wasm_switch_to`, is suspended there, and later resumes at the
//! exact instruction after the call.
//!
//! Expected trace (the one the PRD requires):
//!
//! ```text
//! A: start
//! A: suspend
//! B: start
//! B: suspend
//! C: start
//! C: suspend
//! A: resume
//! A: finish
//! B: resume
//! B: finish
//! C: resume
//! C: finish
//! ```

use std::time::Duration;

use unkernel_wasmer::scheduler::{ExitInfo, ReturnPolicy, Scheduler, SchedulerStats, SharedHandle};

mod harness;

use harness::{ExtraImports, Fixture};

/// Task A starts, parks, resumes, finishes and hands the CPU to B.
/// Task B starts, parks, resumes, finishes and hands the CPU to C.
/// Task C starts, parks, resumes, finishes and exits the machine.
const WAT: &str = r#"
(module
  (import "env" "memory" (memory 1))
  (import "unkernel" "wasm_switch_to"
          (func $switch (param i64 i64 i32 i32) (result i64)))
  (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
  (import "test" "trace" (func $trace (param i32)))

  (func $task_a (export "task_a") (result i32)
    i32.const 1 call $trace                       ;; A: start
    i32.const 101 call $trace                     ;; A: suspend
    i64.const 0 i64.const 1 i32.const 1 i32.const 0 call $switch drop
    i32.const 2 call $trace                       ;; A: resume
    i32.const 3 call $trace                       ;; A: finish
    i64.const 0 i64.const 1 i32.const 0 i32.const 0 call $switch drop
    unreachable)

  (func $task_b (export "task_b") (result i32)
    i32.const 4 call $trace                       ;; B: start
    i32.const 102 call $trace                     ;; B: suspend
    i64.const 1 i64.const 2 i32.const 1 i32.const 0 call $switch drop
    i32.const 5 call $trace                       ;; B: resume
    i32.const 8 call $trace                       ;; B: finish
    i64.const 1 i64.const 2 i32.const 0 i32.const 0 call $switch drop
    unreachable)

  (func $task_c (export "task_c") (result i32)
    i32.const 6 call $trace                       ;; C: start
    i32.const 103 call $trace                     ;; C: suspend
    i64.const 2 i64.const 0 i32.const 0 i32.const 0 call $switch drop
    i32.const 7 call $trace                       ;; C: resume
    i32.const 9 call $trace                       ;; C: finish
    i32.const 0 call $exit
    unreachable)

  ;; The kernel starts every new task through this export, passing the task
  ;; that switched and the new task.  The fixture dispatches on the id.
  (func (export "ret_from_fork") (param i64 i64)
    local.get 1 i64.const 1 i64.eq
    if
      call $task_b drop
    else
      local.get 1 i64.const 2 i64.eq
      if
        call $task_c drop
      else
        unreachable
      end
    end)

  ;; Lets the harness check that the driver really stopped the guest.
  (global (export "guest_ran") (mut i32) (i32.const 1))
)
"#;

fn label(marker: i32) -> String {
    match marker {
        1 => "A: start",
        2 => "A: resume",
        3 => "A: finish",
        4 => "B: start",
        5 => "B: resume",
        6 => "C: start",
        7 => "C: resume",
        8 => "B: finish",
        9 => "C: finish",
        101 => "A: suspend",
        102 => "B: suspend",
        103 => "C: suspend",
        other => return format!("?: marker {other}"),
    }
    .to_string()
}

async fn run_three_tasks() -> (ExitInfo, Vec<String>, SchedulerStats) {
    let shared = SharedHandle::new();
    let trace = harness::new_trace();
    let mut extra = ExtraImports::new(shared.clone(), trace);
    extra.trace_suspends = false; // the guest traces its own suspension points
    extra.wasi_proc_exit = true;
    let fixture = Fixture::build(WAT, extra);

    let scheduler = Scheduler::new(
        shared.clone(),
        fixture.store_async(),
        fixture.function("task_a"),
        fixture.function("ret_from_fork"),
        ReturnPolicy::Complete,
    );

    let result = tokio::time::timeout(Duration::from_secs(10), scheduler.run()).await;
    let lines: Vec<String> = fixture.trace().into_iter().map(label).collect();
    let stats = shared.lock().stats;
    let exit = match result {
        Err(_) => panic!("scheduler deadlocked; trace: {lines:#?}"),
        Ok(Err(e)) => panic!("run failed: {e}; trace: {lines:#?}"),
        Ok(Ok(exit)) => exit,
    };
    (exit, lines, stats)
}

#[tokio::test(flavor = "current_thread")]
async fn three_tasks_suspend_and_resume_independently() {
    let (exit, trace, stats) = run_three_tasks().await;

    let expected = vec![
        "A: start",
        "A: suspend",
        "B: start",
        "B: suspend",
        "C: start",
        "C: suspend",
        "A: resume",
        "A: finish",
        "B: resume",
        "B: finish",
        "C: resume",
        "C: finish",
    ];
    assert_eq!(trace, expected, "deterministic three-task trace");
    assert_eq!(exit.code, 0, "proc_exit(0) is an orderly power-off");
    assert_eq!(stats.switches, 5);
    assert_eq!(stats.suspensions, 5);
    assert_eq!(stats.resumptions, 3);
    assert_eq!(stats.forks, 2);
    assert_eq!(stats.max_live_tasks, 3);
}

#[tokio::test(flavor = "current_thread")]
async fn the_trace_is_reproducible() {
    for _ in 0..50 {
        let (exit, trace, _) = run_three_tasks().await;
        assert_eq!(exit.code, 0);
        assert_eq!(trace.len(), 12);
        assert_eq!(trace[0], "A: start");
        assert_eq!(trace[11], "C: finish");
    }
}

/// A task may re-elect itself: Linux's `schedule()` picks the running task
/// again whenever nothing higher priority is runnable, so `wasm_switch_to`
/// arrives with `prev == next`.  That must not suspend, must not destroy
/// anything, and must hand the wake straight back.
const SELF_SWITCH_WAT: &str = r#"
(module
  (import "env" "memory" (memory 1))
  (import "unkernel" "wasm_switch_to"
          (func $switch (param i64 i64 i32 i32) (result i64)))
  (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
  (import "test" "trace" (func $trace (param i32)))

  (func (export "task_a") (result i32)
    i32.const 1 call $trace
    ;; prev == next: the kernel re-elected the running task.
    i64.const 0 i64.const 0 i32.const 0 i32.const 0 call $switch
    drop
    i32.const 2 call $trace
    i32.const 0 call $exit
    unreachable)
)
"#;

#[tokio::test(flavor = "current_thread")]
async fn a_task_may_re_elect_itself() {
    let shared = SharedHandle::new();
    let trace = harness::new_trace();
    let mut extra = ExtraImports::new(shared.clone(), trace);
    extra.trace_suspends = false;
    extra.wasi_proc_exit = true;
    let fixture = Fixture::build(SELF_SWITCH_WAT, extra);

    let scheduler = Scheduler::new(
        shared.clone(),
        fixture.store_async(),
        fixture.function("task_a"),
        fixture.function("task_a"),
        ReturnPolicy::Fatal,
    );

    let exit = tokio::time::timeout(Duration::from_secs(10), scheduler.run())
        .await
        .expect("a self-switch must not deadlock")
        .expect("a self-switch must not be an error");
    let stats = shared.lock().stats;

    assert_eq!(exit.code, 0);
    assert_eq!(
        fixture.trace(),
        vec![1, 2],
        "the guest must continue after the switch"
    );
    assert_eq!(stats.self_switches, 1);
    assert_eq!(stats.suspensions, 0, "a self-switch must not park the task");
    assert_eq!(
        stats.cancellations, 0,
        "a self-switch must not destroy anything"
    );
}
