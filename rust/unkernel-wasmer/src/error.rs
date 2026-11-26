//! Error taxonomy for the native runtime.
//!
//! The distinction between a *guest* trap and a *host* error matters: the
//! former is the untrusted guest misbehaving (or the kernel panicking), the
//! latter is the runtime or its host services failing.  Exit handling maps
//! them to different codes (see [`ExitKind`]).

use thiserror::Error;

/// Result alias used across the runtime.
pub type Result<T> = std::result::Result<T, RuntimeError>;

/// A host-side error.
#[derive(Debug, Error)]
pub enum RuntimeError {
    /// Configuration was rejected before anything ran.
    #[error("configuration error: {0}")]
    Config(String),

    /// The module could not be read, decoded, validated or compiled.
    #[error("module error: {0}")]
    Module(String),

    /// One or more imports required by the module were not registered.
    #[error("unresolved imports: {0}")]
    UnresolvedImports(String),

    /// Instantiation failed (import type mismatch, start function trapped).
    #[error("instantiation failed: {0}")]
    Instantiation(String),

    /// A required export is missing or has an unexpected type.
    #[error("missing or invalid export: {0}")]
    Export(String),

    /// A host function rejected guest input (bad pointer, bad length, bad fd).
    #[error("guest memory error: {0}")]
    GuestMemory(String),

    /// The guest trapped (unreachable, out of bounds, stack exhaustion, ...).
    #[error("guest trap: {0}")]
    GuestTrap(String),

    /// The scheduler reached a state that must never happen.
    #[error("scheduler invariant violated: {0}")]
    SchedulerInvariant(String),

    /// The guest exited through `proc_exit`.
    #[error("guest exited with code {code} ({kind:?})")]
    GuestExit {
        /// The exit code the guest asked for.
        code: u32,
        /// How the exit is classified.
        kind: ExitKind,
    },

    /// A host service (device, console, timer, filesystem) failed.
    #[error("host service failure ({service}): {message}")]
    HostService {
        /// Which service failed.
        service: &'static str,
        /// What went wrong.
        message: String,
    },

    /// A configured host resource limit was exceeded.
    #[error("resource limit exceeded ({limit}): {message}")]
    ResourceLimit {
        /// The limit that was hit.
        limit: &'static str,
        /// Detail.
        message: String,
    },

    /// An operation was cancelled because the kernel is shutting down.
    #[error("runtime is shutting down")]
    ShuttingDown,
}

impl RuntimeError {
    /// Convenience constructor for a scheduler invariant violation.
    pub fn invariant(msg: impl Into<String>) -> Self {
        Self::SchedulerInvariant(msg.into())
    }

    /// Convenience constructor for a guest-visible host failure.
    pub fn host(service: &'static str, msg: impl Into<String>) -> Self {
        Self::HostService {
            service,
            message: msg.into(),
        }
    }
}

/// How a guest run ended.  Mirrors `ExitKind` in `js/core/kernel.ts:88`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitKind {
    /// Orderly power-off / halt / reboot: exit codes 0, 1 and 2.
    Halt,
    /// The guest requested a panic (code 253).
    Panic,
    /// A wasm trap or an exception escaping the guest (code 254).
    Trap,
    /// A host runtime invariant broke (code 255).
    Fatal,
    /// A host or administrative stop was requested.
    Stopped,
}

impl ExitKind {
    /// Classify a kernel exit code exactly as the JavaScript runtime does.
    ///
    /// `js/core/kernel.ts:88`: "halt" (0 power off, 1 halt, 2 restart),
    /// "panic" (253), "trap" (254), "fatal" (255), "stopped" (`Kernel.stop()`).
    pub fn from_code(code: u32) -> Self {
        match code {
            253 => Self::Panic,
            254 => Self::Trap,
            255 => Self::Fatal,
            _ => Self::Halt,
        }
    }

    /// The symbolic name used in logs and reports.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Halt => "halt",
            Self::Panic => "panic",
            Self::Trap => "trap",
            Self::Fatal => "fatal",
            Self::Stopped => "stopped",
        }
    }
}

impl From<wasmer::RuntimeError> for RuntimeError {
    fn from(e: wasmer::RuntimeError) -> Self {
        Self::GuestTrap(e.to_string())
    }
}
