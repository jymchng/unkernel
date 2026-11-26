//! Host state shared by every import.
//!
//! # Why this is not a `FunctionEnv`
//!
//! Wasmer's `FunctionEnv<T>` is the usual way to attach state to imports, but
//! it has two properties that do not fit this runtime:
//!
//! 1. A `FunctionEnv` lives *inside the store*, so reaching it requires a
//!    store lock.  Inside an async import the store lock is already held by
//!    the coroutine that called it, so the first `env.write().await` before a
//!    suspension point deadlocks.
//! 2. Sync and async imports need the same state, and only sync imports
//!    require `Send + Sync`, while async imports are polled with the store
//!    unlocked.
//!
//! Instead the state lives in an `Arc<HostState>` captured by each closure
//! (satisfying `Send + Sync`), and guest memory is reached through
//! `Store::with_current`, which is exactly the accessor Wasmer's own host-call
//! trampoline uses.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use wasmer::{AsStoreMut, AsStoreRef};

use crate::error::{Result, RuntimeError};
use crate::memory::GuestMemory;
use crate::scheduler::SharedHandle;
use crate::services::{Clock, Console, FdTable};

/// Everything a host import needs.
pub struct HostState {
    /// Scheduler events and counters.
    pub shared: SharedHandle,
    /// The guest's linear memory.
    pub memory: GuestMemory,
    /// Clock sources.
    pub clock: Clock,
    /// The console.
    pub console: Arc<Console>,
    /// Descriptor table (console + read-only initrd).
    pub fds: Mutex<FdTable>,
    /// `argv`, each entry NUL-terminated, as WASI expects.
    pub args: Vec<Vec<u8>>,
    /// Console window size, `(rows << 16) | cols`, 0 when unknown.
    pub console_size: AtomicU32,
    /// Whether the kwemu JIT tier is offered (always false here).
    pub jit_enabled: bool,
    /// Frames received for the guest's network device.
    pub net_rx: Mutex<VecDeque<Vec<u8>>>,
    /// MAC address written into guest memory by `wasm_driver_net_init`.
    pub net_mac: [u8; 6],
}

impl HostState {
    /// Read guest memory (bounds-checked).
    pub fn read(&self, store: &impl AsStoreRef, addr: u64, len: usize) -> Result<Vec<u8>> {
        self.memory.read(store, addr, len)
    }

    /// Write guest memory (bounds-checked).
    pub fn write(&self, store: &mut impl AsStoreMut, addr: u64, data: &[u8]) -> Result<()> {
        self.memory.write(store, addr, data)
    }

    /// Read a little-endian `u32` from guest memory.
    pub fn read_u32(&self, store: &impl AsStoreRef, addr: u64) -> Result<u32> {
        self.memory.read_u32(store, addr)
    }

    /// Write a little-endian `u32` into guest memory.
    pub fn write_u32(&self, store: &mut impl AsStoreMut, addr: u64, value: u32) -> Result<()> {
        self.memory.write_u32(store, addr, value)
    }

    /// Write a little-endian `u64` into guest memory.
    pub fn write_u64(&self, store: &mut impl AsStoreMut, addr: u64, value: u64) -> Result<()> {
        self.memory.write_u64(store, addr, value)
    }

    /// Console window size word.
    pub fn console_size(&self) -> u32 {
        self.console_size.load(Ordering::Relaxed)
    }

    /// Publish a scheduler event and wake the driver.
    pub fn publish(&self, event: crate::scheduler::SchedulerEvent) {
        let mut state = self.shared.lock();
        state.push(event);
        state.wake_driver();
    }

    /// The task currently running, as the kernel sees it.
    pub fn current_task(&self) -> crate::scheduler::TaskId {
        self.shared
            .lock()
            .current_task
            .unwrap_or(crate::scheduler::MAIN_TASK)
    }
}

