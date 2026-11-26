//! The single-threaded cooperative scheduler.
//!
//! # Why this shape
//!
//! Unkernel's Linux kernel performs its own task switching.  Whenever Linux
//! picks another task it calls the host import `wasm_switch_to(prev, next,
//! is_new, prev_dead)`; under JSPI that parks the current wasm stack on a
//! promise and resolves (or starts) the next task's stack.  The native
//! equivalent is:
//!
//! * one retained Wasmer async call future per live task (each future owns a
//!   corosensei coroutine, i.e. one independent guest stack),
//! * a host import that publishes a [`SchedulerEvent`] and awaits a one-shot
//!   wake-up, and
//! * **this driver loop**, which is the only place task futures are polled.
//!
//! The last point is a hard constraint of the Wasmer API, not a design taste:
//! `AsyncCallFuture::poll` panics when re-entered from inside an imported
//! function (`wasmer-7.5.0/src/backend/sys/async_runtime.rs:266-271`).  A host
//! import therefore never polls another task; it yields, and the loop below
//! decides what runs next.
//!
//! # Ordering
//!
//! The kernel decides *which* task runs; the driver only makes that task's
//! stack runnable.  A switch from `A` to `B` keeps `A`'s future alive and
//! untouched, so `A` resumes at the exact instruction after its
//! `wasm_switch_to` call when the kernel schedules it again.

pub mod events;
pub mod task;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};

use tokio::sync::Notify;
use wasmer::{Function, RuntimeError, StoreAsync, Value};

pub use events::{ExitInfo, SchedulerEvent, SchedulerStats, Shared, SharedHandle, WakeSlot};
pub use task::{ExecFuture, ReturnPolicy, Task, TaskId, TaskState, MAIN_TASK, ROOT_TASK};

use crate::error::{ExitKind, Result, RuntimeError as UnkernelError};

/// Outcome of polling one task future.
enum Outcome {
    /// The guest entry point returned.
    Finished,
    /// The guest trapped or the runtime reported an error.
    Failed(RuntimeError),
}

/// Waker handed to task futures; it resumes the driver loop.
struct DriverWake {
    notify: Arc<Notify>,
}

impl Wake for DriverWake {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }
    fn wake_by_ref(self: &Arc<Self>) {
        self.notify.notify_one();
    }
}

/// Owns the Linux task registry and drives every retained guest execution.
pub struct Scheduler {
    shared: SharedHandle,
    store: StoreAsync,
    start: Function,
    ret_from_fork: Function,
    return_policy: ReturnPolicy,
    tasks: BTreeMap<TaskId, Task>,
    /// Number of tasks in a non-terminal state; maintained incrementally
    /// because the switch path is the hottest code in the runtime.
    live_tasks: u64,
    current: Option<TaskId>,
    notify: Arc<Notify>,
    waker: Waker,
}

impl Scheduler {
    /// Create a scheduler around an already instantiated kernel.
    ///
    /// * `start` is the guest entry point for the idle/boot task (`_start`, or
    ///   `kw_resume` when restoring a snapshot).
    /// * `ret_from_fork` starts a new task on a fresh guest stack; the kernel
    ///   uses exactly this export for task creation (`js/core/kernel.ts:1098`).
    pub fn new(
        shared: SharedHandle,
        store: StoreAsync,
        start: Function,
        ret_from_fork: Function,
        return_policy: ReturnPolicy,
    ) -> Self {
        let notify = Arc::new(Notify::new());
        let waker = Waker::from(Arc::new(DriverWake {
            notify: notify.clone(),
        }));
        Self {
            shared,
            store,
            start,
            ret_from_fork,
            return_policy,
            tasks: BTreeMap::new(),
            live_tasks: 0,
            current: None,
            notify,
            waker,
        }
    }

    /// The waker that resumes this scheduler's driver loop.  Publish it to
    /// external event sources (console input, timers, signals) so they can
    /// wake a waiting runtime.
    pub fn waker(&self) -> Waker {
        self.waker.clone()
    }

    /// The state shared with host imports.
    pub fn shared(&self) -> SharedHandle {
        self.shared.clone()
    }

    /// Current scheduler counters.
    pub fn stats(&self) -> SchedulerStats {
        self.shared.lock().stats
    }

    /// Number of tasks that are not in a terminal state.
    pub fn live_tasks(&self) -> usize {
        self.live_tasks as usize
    }

    /// Snapshot of task states, for diagnostics and tests.
    pub fn task_states(&self) -> Vec<(TaskId, TaskState)> {
        self.tasks.iter().map(|(id, t)| (*id, t.state)).collect()
    }

    fn exec_future(&self, function: Function, params: Vec<Value>) -> ExecFuture {
        Box::pin(function.call_async(&self.store, params))
    }

    /// Run until the guest exits, every task finishes, or the scheduler
    /// detects a violated invariant.
    pub async fn run(mut self) -> Result<ExitInfo> {
        // Publish our waker so external sources (console input, timers,
        // signals) can wake the loop while it waits.
        self.shared.lock().driver_waker = Some(self.waker.clone());

        let start = self.exec_future(self.start.clone(), Vec::new());
        self.tasks
            .insert(ROOT_TASK, Task::running(ROOT_TASK, start));
        self.set_current(Some(ROOT_TASK));
        self.task_started();

        loop {
            let exit = self.shared.lock().exit.clone();
            if let Some(exit) = exit {
                self.shutdown();
                return Ok(exit);
            }

            match self.current {
                Some(id) => match self.poll_task(id) {
                    Poll::Pending => {
                        self.dispatch_events()?;
                        if self.shared.lock().exit.is_some() {
                            continue;
                        }
                        if self.current == Some(id) {
                            // Still the same task and nothing else to run:
                            // wait for a host operation to complete.
                            self.notify.notified().await;
                        }
                    }
                    Poll::Ready(outcome) => self.handle_outcome(id, outcome)?,
                },
                None => {
                    // No task selected: either an event picks one, or the run
                    // is over.
                    self.dispatch_events()?;
                    if self.shared.lock().exit.is_some() {
                        continue;
                    }
                    if self.current.is_none() {
                        if self.live_tasks() == 0 {
                            let exit = ExitInfo {
                                code: 0,
                                kind: ExitKind::Halt,
                                reason: "all tasks finished".to_string(),
                            };
                            self.shared.lock().exit = Some(exit.clone());
                            self.shutdown();
                            return Ok(exit);
                        }
                        return Err(UnkernelError::invariant(
                            "no runnable task, no pending event, and live tasks that cannot run",
                        ));
                    }
                }
            }
        }
    }

    /// Set the current task in both the driver and the state host imports see.
    fn set_current(&mut self, id: Option<TaskId>) {
        self.current = id;
        self.shared.lock().current_task = id;
    }

    /// Record a live task and update the high-water mark.
    fn task_started(&mut self) {
        self.live_tasks += 1;
        let live = self.live_tasks;
        let mut shared = self.shared.lock();
        shared.stats.max_live_tasks = shared.stats.max_live_tasks.max(live);
    }

    /// Record that a task reached a terminal state and is no longer tracked.
    ///
    /// The entry is removed: a later switch to the same id must be reported as
    /// an unknown task rather than silently revived, and the map must not grow
    /// without bound in a long boot (`churn` workload).
    fn task_ended(&mut self, id: TaskId) {
        if self.tasks.remove(&id).is_some() {
            self.live_tasks = self.live_tasks.saturating_sub(1);
        }
    }

    /// Poll the retained future of `id` without holding any borrow.
    fn poll_task(&mut self, id: TaskId) -> Poll<Outcome> {
        let mut task = match self.tasks.remove(&id) {
            Some(t) => t,
            None => {
                return Poll::Ready(Outcome::Failed(RuntimeError::new(format!(
                    "scheduler polled unknown task {id}"
                ))))
            }
        };
        let exec = match task.exec.as_mut() {
            Some(e) => e,
            None => {
                self.tasks.insert(id, task);
                return Poll::Ready(Outcome::Failed(RuntimeError::new(format!(
                    "task {id} has no execution context"
                ))));
            }
        };
        let waker = self.waker.clone();
        let mut cx = Context::from_waker(&waker);
        // The task is out of the map while it runs; a panic must not orphan it.
        let polled =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| exec.as_mut().poll(&mut cx)));
        self.tasks.insert(id, task);
        let polled = match polled {
            Ok(polled) => polled,
            Err(panic) => std::panic::resume_unwind(panic),
        };
        match polled {
            Poll::Ready(Ok(_)) => Poll::Ready(Outcome::Finished),
            Poll::Ready(Err(e)) => Poll::Ready(Outcome::Failed(e)),
            Poll::Pending => Poll::Pending,
        }
    }

    fn handle_outcome(&mut self, id: TaskId, outcome: Outcome) -> Result<()> {
        match outcome {
            Outcome::Finished => {
                tracing::debug!(task = id, "guest entry point returned");
                self.shared.lock().stats.completions += 1;
                if self.return_policy == ReturnPolicy::Fatal {
                    // kernel.ts:1099 / kernel.ts:1289: a task returning from
                    // _start or ret_from_fork is a fatal runtime invariant.
                    let exit = ExitInfo {
                        code: 255,
                        kind: ExitKind::Fatal,
                        reason: format!("task {id} returned from its entry point"),
                    };
                    self.shared.lock().exit = Some(exit);
                } else {
                    self.finish_task(id, TaskState::Completed);
                    if self.current == Some(id) {
                        self.set_current(None);
                    }
                }
            }
            Outcome::Failed(err) => {
                let msg = err.to_string();
                tracing::debug!(task = id, error = %msg, "guest trap");
                self.shared.lock().stats.failures += 1;
                self.finish_task(id, TaskState::Failed);
                if self.current == Some(id) {
                    self.set_current(None);
                }
                let exit = ExitInfo {
                    code: 254,
                    kind: ExitKind::Trap,
                    reason: msg,
                };
                self.shared.lock().exit = Some(exit);
            }
        }
        Ok(())
    }

    fn finish_task(&mut self, id: TaskId, state: TaskState) {
        if let Some(task) = self.tasks.get_mut(&id) {
            let _ = task.transition(state);
            task.exec = None; // drop the coroutine, releasing its stack
            task.wake = None;
        }
        self.task_ended(id);
    }

    /// Destroy a task's retained execution.  Returns `Ok(false)` when the task
    /// was already gone, so callers can treat destruction as idempotent.
    fn destroy_task(&mut self, id: TaskId, state: TaskState, why: &str) -> Result<bool> {
        let Some(task) = self.tasks.get_mut(&id) else {
            tracing::trace!(task = id, why, "destroy: task already gone");
            return Ok(false);
        };
        if task.state.is_terminal() {
            tracing::trace!(task = id, why, state = %task.state, "destroy: task already terminal");
            return Ok(false);
        }
        task.transition(state)
            .map_err(UnkernelError::SchedulerInvariant)?;
        task.exec = None;
        task.wake = None;
        self.shared.lock().stats.cancellations += 1;
        tracing::debug!(task = id, why, "task destroyed");
        self.task_ended(id);
        Ok(true)
    }

    /// Consume every queued event.  Called only from the driver loop, never
    /// from inside a guest call, so destroying another task's coroutine here
    /// cannot unwind a stack that is currently executing.
    fn dispatch_events(&mut self) -> Result<bool> {
        let mut pending = Vec::new();
        {
            let mut shared = self.shared.lock();
            while let Some(ev) = shared.events.pop_front() {
                pending.push(ev);
            }
        }
        if pending.is_empty() {
            return Ok(false);
        }
        let mut progressed = false;
        for event in pending {
            match event {
                SchedulerEvent::Switch {
                    previous,
                    next,
                    is_new,
                    previous_dead,
                    wake,
                } => {
                    self.shared.lock().stats.switches += 1;
                    tracing::trace!(previous, next, is_new, previous_dead, "switch");
                    // The boot task's kernel id is only known now (see
                    // `ROOT_TASK`): adopt the pointer the kernel used.
                    if !self.tasks.contains_key(&previous) && self.current == Some(ROOT_TASK) {
                        if let Some(mut task) = self.tasks.remove(&ROOT_TASK) {
                            tracing::debug!(previous, "adopted the boot task's kernel id");
                            task.id = previous;
                            self.tasks.insert(previous, task);
                            self.set_current(Some(previous));
                        }
                    }
                    // A task may legitimately re-elect itself in `schedule()`
                    // (Linux does this whenever the running task wins again).
                    // Nothing is suspended and nothing resumes: hand the wake
                    // straight back so the guest continues where it parked.
                    if previous == next && !previous_dead {
                        self.shared.lock().stats.self_switches += 1;
                        if let Some(wake) = wake {
                            if wake.send(previous).is_err() {
                                self.shared.lock().stats.wakes_dropped += 1;
                            }
                        }
                        self.set_current(Some(next));
                        progressed = true;
                        continue;
                    }
                    if previous_dead {
                        self.destroy_task(previous, TaskState::Cancelled, "previous_dead")?;
                    } else {
                        let task = self.tasks.get_mut(&previous).ok_or_else(|| {
                            UnkernelError::invariant(format!(
                                "wasm_switch_to from unknown task {previous}"
                            ))
                        })?;
                        if task.state != TaskState::Running {
                            return Err(UnkernelError::invariant(format!(
                                "task {previous} switched while {}",
                                task.state
                            )));
                        }
                        task.transition(TaskState::Suspended)
                            .map_err(UnkernelError::SchedulerInvariant)?;
                        debug_assert!(
                            task.wake.is_none(),
                            "task {previous} already held a wake slot"
                        );
                        task.wake = wake;
                        self.shared.lock().stats.suspensions += 1;
                    }

                    if is_new {
                        // The kernel resumes a parked task on a fresh stack
                        // (park.c); any stack still registered for `next`
                        // never runs again (kernel.ts:1095).
                        if self.tasks.contains_key(&next) {
                            self.destroy_task(
                                next,
                                TaskState::Cancelled,
                                "parked stack replaced by ret_from_fork",
                            )?;
                        }
                        let fut = self.exec_future(
                            self.ret_from_fork.clone(),
                            vec![Value::I64(previous), Value::I64(next)],
                        );
                        self.tasks.insert(next, Task::running(next, fut));
                        self.task_started();
                        self.shared.lock().stats.forks += 1;
                    } else {
                        let task = self.tasks.get_mut(&next).ok_or_else(|| {
                            UnkernelError::invariant(format!(
                                "wasm_switch_to to unknown task {next}"
                            ))
                        })?;
                        if task.state != TaskState::Suspended {
                            return Err(UnkernelError::invariant(format!(
                                "wasm_switch_to to task {next} which is {}, not suspended",
                                task.state
                            )));
                        }
                        task.transition(TaskState::Running)
                            .map_err(UnkernelError::SchedulerInvariant)?;
                        // The JavaScript host resolves the parked promise with
                        // the id of the task that switched back to it.
                        if let Some(wake) = task.wake.take() {
                            let _ = wake.send(previous);
                        }
                        self.shared.lock().stats.resumptions += 1;
                    }
                    self.set_current(Some(next));
                    progressed = true;
                }
                SchedulerEvent::Yield { task } => {
                    self.shared.lock().stats.yields += 1;
                    tracing::trace!(task, "yield");
                    // The task stays current; its import returns immediately.
                }
                SchedulerEvent::Exit { task, code } => {
                    let kind = ExitKind::from_code(code);
                    let exit = ExitInfo {
                        code,
                        kind,
                        reason: format!("task {task} called proc_exit({code})"),
                    };
                    tracing::debug!(task, code, "guest requested exit");
                    self.shared.lock().exit = Some(exit);
                }
                SchedulerEvent::StackDrop { task } => {
                    self.destroy_task(task, TaskState::Cancelled, "wasm_stack_drop")?;
                }
                SchedulerEvent::SnapshotPoint { task, result } => {
                    tracing::debug!(task, result, "snapshot point reached");
                }
                SchedulerEvent::Fatal { task, message } => {
                    let exit = ExitInfo {
                        code: 255,
                        kind: ExitKind::Fatal,
                        reason: format!("task {task}: {message}"),
                    };
                    self.shared.lock().exit = Some(exit);
                }
            }
        }
        Ok(progressed)
    }

    /// Drop every retained execution so no suspended coroutine outlives the
    /// runtime.  Idempotent.
    fn shutdown(&mut self) {
        {
            let mut shared = self.shared.lock();
            shared.shutting_down = true;
        }
        let ids: Vec<TaskId> = self.tasks.keys().copied().collect();
        for id in ids {
            if let Some(task) = self.tasks.get_mut(&id) {
                if !task.state.is_terminal() {
                    let _ = task.transition(TaskState::Cancelled);
                }
                task.exec = None;
                task.wake = None;
            }
        }
        self.tasks.clear();
        self.current = None;
        self.shared.lock().current_task = None;
        tracing::debug!("scheduler shut down; all guest stacks released");
    }
}
