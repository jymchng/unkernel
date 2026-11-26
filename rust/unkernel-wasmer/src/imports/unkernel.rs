//! The `unkernel` import module: task switching and stack destruction.
//!
//! Every function here is a *thin* adapter: it validates nothing the kernel
//! already guarantees, publishes an event for the driver loop, and yields.
//! The interesting logic (task registry, state machine, destruction) lives in
//! [`crate::scheduler`] because it must run outside a guest call.

use std::future::Future;

use futures::channel::oneshot;
use wasmer::RuntimeError;

use crate::scheduler::{SchedulerEvent, SharedHandle};

/// The switch import's body type.
///
/// Wasm signature of the real kernel (verified against the shipped module):
/// `(i64, i64, i32, i32) -> i64`.
pub type SwitchFuture = std::pin::Pin<Box<dyn Future<Output = Result<i64, RuntimeError>>>>;

/// Build `unkernel.wasm_switch_to`.
///
/// The returned future only completes when the kernel schedules this task
/// again; its value is the identifier of the task that switched back, exactly
/// like resolving the parked JSPI promise with `prev` in
/// `js/core/kernel.ts:1091-1103`.
pub fn switch_to(shared: SharedHandle) -> impl Fn(i64, i64, i32, i32) -> SwitchFuture + 'static {
    move |prev: i64, next: i64, is_new: i32, prev_dead: i32| {
        let (tx, rx) = oneshot::channel::<i64>();
        {
            let mut state = shared.lock();
            if state.exit.is_some() || state.shutting_down {
                // The kernel has halted or the host stopped it: park for good.
                // The driver drops this future, which releases the stack.
                return Box::pin(futures::future::pending::<Result<i64, RuntimeError>>());
            }
            state.push(SchedulerEvent::Switch {
                previous: prev,
                next,
                is_new: is_new != 0,
                previous_dead: prev_dead != 0,
                wake: Some(tx),
            });
            state.wake_driver();
        }
        Box::pin(async move {
            rx.await.map_err(|_| {
                RuntimeError::new(format!(
                    "task {prev} was destroyed while parked in wasm_switch_to"
                ))
            })
        })
    }
}

/// Build `unkernel.wasm_stack_drop(task)`.
///
/// The kernel started `task` on a fresh stack elsewhere (parking, SMP), so the
/// stack registered here never runs again.  The destruction itself is
/// deferred to the driver loop: dropping a coroutine from inside another
/// task's guest call would unwind a stack while a store context is installed.
pub fn stack_drop(shared: SharedHandle) -> impl Fn(i64) + 'static {
    move |task: i64| {
        let mut state = shared.lock();
        state.push(SchedulerEvent::StackDrop { task });
        state.wake_driver();
    }
}

/// Build `unkernel.wasm_snapshot_point`.
///
/// Snapshot support is **not implemented** in this runtime (see
/// `docs/architecture/native-runtime.md`); the import acknowledges the
/// kernel's consistent point and returns `0` ("nothing to commit"), which is
/// what the JavaScript host does when no snapshot was requested
/// (`js/core/kernel.ts:1046`, `snapshotPoint`).
pub fn snapshot_point(shared: SharedHandle) -> impl Fn(i32, i64, i64, i64) -> i32 + 'static {
    move |result: i32, _blocker: i64, _free_map: i64, _free_bits: i64| {
        let mut state = shared.lock();
        state.push(SchedulerEvent::SnapshotPoint {
            task: crate::scheduler::MAIN_TASK,
            result,
        });
        state.wake_driver();
        0
    }
}

/// Build `unkernel.wasm_dump_stacktrace(buf, max)`.
///
/// The host writes a host-side backtrace as a NUL-terminated string.  Used by
/// the kernel only for diagnostics (`js/core/kernel.ts:1063`).
pub fn dump_stacktrace() -> impl Fn(i64, i64) + 'static {
    move |_buf: i64, _max: i64| {
        // The JavaScript host writes `new Error().stack`.  Rust has no stable
        // portable stack capture in std, so the runtime records the request
        // and writes nothing; the kernel only prints the result on a panic.
        tracing::debug!("guest requested a host stack trace (not captured)");
    }
}
