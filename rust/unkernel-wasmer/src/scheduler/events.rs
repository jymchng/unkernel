//! Scheduler events.
//!
//! Host imports never drive other tasks themselves: Wasmer panics if one
//! `call_async` future is polled from inside an imported function
//! (`wasmer-7.5.0/src/backend/sys/async_runtime.rs:266`).  Instead every host
//! import publishes an event into the shared queue and returns a future that
//! yields to the driver loop, which is the only place that polls task futures.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::scheduler::task::TaskId;

/// A wake-up handle for a task parked in `wasm_switch_to`.
pub type WakeSlot = futures::channel::oneshot::Sender<TaskId>;

/// Events published by host imports and consumed by the driver loop.
#[derive(Debug)]
pub enum SchedulerEvent {
    /// `wasm_switch_to(prev, next, is_new, prev_dead)`.
    Switch {
        /// The task that called the import.
        previous: TaskId,
        /// The task the kernel wants to run next.
        next: TaskId,
        /// Start `next` on a fresh stack (`ret_from_fork`).
        is_new: bool,
        /// The previous task is gone; drop its suspended stack.
        previous_dead: bool,
        /// Resolves the previous task's parked import when it is scheduled again.
        wake: Option<WakeSlot>,
    },
    /// `sched_yield`: the guest voluntarily gave up the CPU but stays runnable.
    Yield {
        /// The yielding task.
        task: TaskId,
    },
    /// `proc_exit`: the kernel asked to stop.
    Exit {
        /// The exiting task.
        task: TaskId,
        /// Exit code (0 power off, 1 halt, 2 restart, 253 panic).
        code: u32,
    },
    /// `wasm_stack_drop(task)`: the kernel replaced a task's stack elsewhere.
    StackDrop {
        /// The task whose suspended stack must be destroyed.
        task: TaskId,
    },
    /// `wasm_snapshot_point`: the kernel reached a consistent point.
    SnapshotPoint {
        /// The task that reached the point.
        task: TaskId,
        /// Result value supplied by the kernel.
        result: i32,
    },
    /// A host import detected a condition the runtime must act on.
    Fatal {
        /// The task that reported it.
        task: TaskId,
        /// Description of the failure.
        message: String,
    },
}

/// Scheduler counters, exposed as runtime metrics.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SchedulerStats {
    /// Total `wasm_switch_to` calls.
    pub switches: u64,
    /// Tasks parked in `wasm_switch_to`.
    pub suspensions: u64,
    /// Tasks resumed because the kernel scheduled them again.
    pub resumptions: u64,
    /// Tasks created through `ret_from_fork`.
    pub forks: u64,
    /// Suspended stacks destroyed (`prev_dead`, `wasm_stack_drop`).
    pub cancellations: u64,
    /// Tasks whose entry point returned.
    pub completions: u64,
    /// Tasks that trapped.
    pub failures: u64,
    /// Highest number of tasks alive at the same time.
    pub max_live_tasks: u64,
    /// `sched_yield` calls.
    pub yields: u64,
    /// `wasm_switch_to` calls where the kernel re-elected the running task.
    pub self_switches: u64,
    /// Wake-ups whose receiver was already gone (a destroyed task).
    pub wakes_dropped: u64,
}

/// State shared between the driver loop and the host functions.
///
/// Single-threaded on purpose: Wasmer's async [`StoreAsync`] is `!Send`, the
/// whole runtime is pinned to one thread, and a `RefCell` makes the ownership
/// explicit without locks.
///
/// [`StoreAsync`]: wasmer::StoreAsync
#[derive(Debug, Default)]
pub struct Shared {
    /// Events published by host imports, in publication order.
    pub events: VecDeque<SchedulerEvent>,
    /// Counters.
    pub stats: SchedulerStats,
    /// Set once the runtime decided to stop.
    pub exit: Option<ExitInfo>,
    /// Waker of the driver loop, used by external sources (devices, signals)
    /// that need to wake a waiting runtime.
    pub driver_waker: Option<std::task::Waker>,
    /// Set while the runtime is shutting down, so host imports stop accepting
    /// new work.
    pub shutting_down: bool,
    /// The task whose guest stack is currently executing.  Host imports that
    /// need to name a task (`proc_exit`, `sched_yield`) use it.
    pub current_task: Option<TaskId>,
}

impl Shared {
    /// Publish an event for the driver loop.
    pub fn push(&mut self, event: SchedulerEvent) {
        self.events.push_back(event);
    }

    /// Wake the driver loop if it is waiting for progress.
    pub fn wake_driver(&self) {
        if let Some(w) = &self.driver_waker {
            w.wake_by_ref();
        }
    }
}

/// A clonable handle to the state shared with host imports.
///
/// Wasmer requires *sync* host functions to be `Send + Sync`
/// (`Function::new_typed`'s `F: Send + Sync` bound), so the state cannot live
/// in an `Rc<RefCell<_>>` even though the runtime is single-threaded.  An
/// `Arc<Mutex<_>>` keeps one owner and makes the sharing explicit; the lock is
/// uncontended in practice because only one guest stack runs at a time.
#[derive(Debug, Clone, Default)]
pub struct SharedHandle(Arc<Mutex<Shared>>);

impl SharedHandle {
    /// Create a new shared state handle.
    pub fn new() -> Self {
        Self::default()
    }

    /// Lock the state.  A poisoned lock means a host function panicked while
    /// holding it; the runtime is already failing in that case, so the poison
    /// is cleared rather than propagated as a second panic.
    pub fn lock(&self) -> MutexGuard<'_, Shared> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExitInfo {
    /// Exit code (0 power off, 1 halt, 2 restart, 253 panic, 254 trap,
    /// 255 fatal).
    pub code: u32,
    /// Classification of the exit.
    pub kind: crate::error::ExitKind,
    /// Human-readable reason.
    pub reason: String,
}
