//! Native Rust/Wasmer execution backend for the Unkernel Linux WebAssembly
//! kernel.
//!
//! Unkernel compiles a real Linux kernel (its own `arch/wasm`) to WebAssembly
//! and performs its own task switching; the host only has to keep one
//! independent guest stack per Linux task and resume it when Linux schedules
//! that task.  The JavaScript implementation gets those stacks from JSPI
//! (`WebAssembly.Suspending` / `WebAssembly.promising`); this crate gets them
//! from Wasmer's experimental async API: one retained `call_async` future per
//! task, each owning a corosensei coroutine.
//!
//! The three modules that matter:
//!
//! * [`scheduler`] — the task registry, the state machine and the single
//!   driver loop that polls guest futures.
//! * [`imports`] — the host functions the kernel imports.
//! * [`memory`] — checked guest-memory access.
//!
//! See `docs/architecture/wasmer-async-feasibility.md` for the experiments
//! that establish the execution model and `docs/architecture/native-runtime.md`
//! for the design.

pub mod error;
pub mod host;
pub mod imports;
pub mod memory;
pub mod runtime;
pub mod scheduler;
pub mod services;

pub use error::{ExitKind, Result, RuntimeError};
pub use scheduler::{ExitInfo, ReturnPolicy, Scheduler, SchedulerStats, TaskId, TaskState};
