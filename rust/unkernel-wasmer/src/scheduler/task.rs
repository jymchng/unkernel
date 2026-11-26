//! Task state machine.
//!
//! The states mirror the ones proposed by the PRD and, more importantly, keep
//! the four *different* reasons a task can be idle apart: waiting for the
//! Linux scheduler, waiting for an asynchronous host operation, exited, and
//! destroyed.

use std::fmt;

use wasmer::RuntimeError;

/// A Linux task identifier as the kernel sees it (`struct task_struct *`).
pub type TaskId = i64;

/// The identifier the bundled kernel's init task gets.
pub const MAIN_TASK: TaskId = 0;

/// Placeholder id for the boot task before the kernel tells us its own
/// `struct task_struct *`.  Unkernel passes the *guest pointer* of the task as
/// the first argument of `wasm_switch_to`, so the boot task's real id is only
/// known when it first switches away (`js/core/kernel.ts:1088-1093` keys the
/// task map the same way, lazily).
pub const ROOT_TASK: TaskId = TaskId::MIN;

/// A retained guest execution: one Wasmer async call = one coroutine stack.
pub type ExecFuture = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<Box<[wasmer::Value]>, RuntimeError>>>,
>;

/// Lifecycle of one Linux task inside the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    /// Known, but no guest stack has been created yet.
    Created,
    /// Scheduled to run, not yet polled in this epoch.
    Runnable,
    /// The task's future is the one the driver is currently polling.
    Running,
    /// Parked inside `wasm_switch_to`, waiting to be scheduled again.
    Suspended,
    /// The guest entry point returned.
    Completed,
    /// Destroyed by the kernel (`prev_dead`, `wasm_stack_drop`) or by the host.
    Cancelled,
    /// The guest trapped or the host failed while the task was running.
    Failed,
}

impl TaskState {
    /// Terminal states can never be resumed.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Cancelled | Self::Failed)
    }

    /// Whether a transition to `next` is legal.  Every illegal transition is a
    /// scheduler bug and is reported as a [`SchedulerInvariant`] error rather
    /// than silently allowed.
    ///
    /// [`SchedulerInvariant`]: crate::error::RuntimeError::SchedulerInvariant
    pub fn can_transition_to(self, next: TaskState) -> bool {
        use TaskState::*;
        match (self, next) {
            (_, s) if s == self => true,
            (Created, Runnable) => true,
            (Runnable, Running) => true,
            // A parked task resumed by the kernel.
            (Suspended, Runnable) => true,
            (Suspended, Running) => true,
            // The running task parks itself in wasm_switch_to.
            (Running, Suspended) => true,
            (Running, Runnable) => true,
            (Running, Completed) => true,
            (Running, Failed) => true,
            // Destruction from any non-terminal state.
            (Created | Runnable | Running | Suspended, Cancelled) => true,
            (Created | Runnable, Failed) => true,
            _ => false,
        }
    }
}

impl fmt::Display for TaskState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::Created => "created",
            Self::Runnable => "runnable",
            Self::Running => "running",
            Self::Suspended => "suspended",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        };
        f.write_str(s)
    }
}

/// What to do when a task's guest entry point returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReturnPolicy {
    /// The real kernel: a task returning from `_start` / `ret_from_fork` is a
    /// runtime invariant violation (`kernel.ts:1099`), so the run ends with
    /// exit code 255.
    Fatal,
    /// Test fixtures: a returning task is simply complete.
    Complete,
}

/// One scheduled Linux task.
pub struct Task {
    /// Kernel-visible identifier.
    pub id: TaskId,
    /// Current lifecycle state.
    pub state: TaskState,
    /// The retained guest execution, if any.  `None` for a task that is only
    /// tracked (e.g. after its stack was dropped).
    pub exec: Option<ExecFuture>,
    /// Sender used to wake the task's suspended `wasm_switch_to` when the
    /// kernel schedules it again.  The value is the id of the task that was
    /// running when the switch to this task happened (the JavaScript runtime
    /// resolves the parked promise with exactly that value).
    pub wake: Option<futures::channel::oneshot::Sender<TaskId>>,
}

impl Task {
    /// A task whose guest stack already exists and is about to be polled.
    pub fn running(id: TaskId, exec: ExecFuture) -> Self {
        Self {
            id,
            state: TaskState::Running,
            exec: Some(exec),
            wake: None,
        }
    }

    /// A task known to the scheduler without an execution context yet.
    pub fn created(id: TaskId) -> Self {
        Self {
            id,
            state: TaskState::Created,
            exec: None,
            wake: None,
        }
    }

    /// Apply a transition, rejecting illegal ones.
    pub fn transition(&mut self, next: TaskState) -> Result<(), String> {
        if !self.state.can_transition_to(next) {
            return Err(format!(
                "task {}: illegal transition {} -> {}",
                self.id, self.state, next
            ));
        }
        self.state = next;
        Ok(())
    }
}
