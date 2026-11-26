//! Kernel lifecycle: build, instantiate, boot, stop.
//!
//! This is the native equivalent of `Kernel` in `js/core/kernel.ts`: it owns
//! the store, the guest memory, the import registry and the scheduler, and it
//! reports the same exit codes.

use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use wasmer::{AsStoreAsync, FunctionEnv, Instance, Memory, Store, StoreAsync};

use crate::error::{ExitKind, Result, RuntimeError};
use crate::host::HostState;
use crate::memory::GuestMemory;
use crate::runtime::{config::UnkernelConfig, engine, imports, module};
use crate::scheduler::{ExitInfo, ReturnPolicy, Scheduler, SharedHandle};
use crate::services::{Clock, Console, FdTable};

/// A booted (but not yet run) kernel.
pub struct Kernel {
    config: UnkernelConfig,
    store: StoreAsync,
    instance: Instance,
    memory: Memory,
    host: Arc<HostState>,
    shared: SharedHandle,
    scheduler: Scheduler,
    console_output: Option<Arc<Mutex<Vec<u8>>>>,
    banner: String,
}

impl Kernel {
    /// Load, validate and instantiate the kernel.
    ///
    /// Nothing from the guest runs until [`Kernel::run`]: instantiation only
    /// executes the module's `start` section (`__wasm_call_ctors`), exactly as
    /// `WebAssembly.instantiate` does in the JavaScript runtime.
    pub fn boot(config: UnkernelConfig) -> Result<Self> {
        config.validate()?;
        let engine = engine::build_engine();
        let module = module::load(&engine, &config.kernel)?;
        let bundle = module::bundle_boot(&module);

        let initrd = match &config.initrd {
            Some(path) => Some(std::fs::read(path).map_err(|e| {
                RuntimeError::Config(format!("cannot read initrd {}: {e}", path.display()))
            })?),
            None => bundle.initrd.clone(),
        };
        let cmdline = config
            .cmdline
            .clone()
            .or_else(|| bundle.cmdline.clone())
            .unwrap_or_default();

        let mut store = Store::new(engine);
        let memory = module::host_memory(&mut store, &module, config.memory_mib)?;

        let (console, console_output) = if config.console_stdout {
            (Console::stdio(), None)
        } else {
            let (console, buffer) = Console::buffered();
            (console, Some(buffer))
        };
        if config.console_stdin {
            console.spawn_stdin_reader();
        }

        let shared = SharedHandle::new();
        let host = Arc::new(HostState {
            shared: shared.clone(),
            memory: GuestMemory::new(memory.clone()),
            clock: Clock::new(),
            console,
            fds: Mutex::new(FdTable::new(module::preopen_files(initrd))),
            args: wasi_args(&cmdline),
            console_size: AtomicU32::new(console_size(&config)),
            jit_enabled: false,
            net_rx: Mutex::new(Default::default()),
            net_mac: [0; 6],
        });

        let env = FunctionEnv::new(&mut store, host.clone());
        let import_object = imports::build(&mut store, memory.clone(), host.clone(), &env);
        imports::verify(&module, &import_object)?;
        let (instance, store_async) = imports::instantiate(store, &module, &import_object)?;

        {
            // Validate the export surface before anything runs.
            let lock = store_async.store().write();
            module::check_kernel_exports(&instance, &lock)?;
        }
        let banner = read_banner(&instance, &store_async, &memory);

        let start = export(&instance, "_start")?;
        let ret_from_fork = export(&instance, "ret_from_fork")?;
        let scheduler = Scheduler::new(
            shared.clone(),
            store_async.store(),
            start,
            ret_from_fork,
            ReturnPolicy::Fatal,
        );

        Ok(Self {
            config,
            store: store_async,
            instance,
            memory,
            host,
            shared,
            scheduler,
            console_output,
            banner,
        })
    }

    /// The kernel's `linux_banner` string (a build fingerprint).
    pub fn banner(&self) -> &str {
        &self.banner
    }

    /// The state shared with the scheduler, for statistics after the run.
    pub fn shared(&self) -> SharedHandle {
        self.shared.clone()
    }

    /// The scheduler's counters so far.
    pub fn stats(&self) -> crate::scheduler::SchedulerStats {
        self.shared.lock().stats
    }

    /// Captured console output (only in buffered mode).
    pub fn console_output(&self) -> Option<Arc<Mutex<Vec<u8>>>> {
        self.console_output.clone()
    }

    /// Whether the runtime has decided to stop.
    pub fn exit(&self) -> Option<ExitInfo> {
        self.shared.lock().exit.clone()
    }

    /// Ask the kernel to stop (the equivalent of `Kernel.stop()`).
    pub fn stop(&mut self, reason: &str) {
        let mut state = self.shared.lock();
        state.exit = Some(ExitInfo {
            code: 255,
            kind: ExitKind::Stopped,
            reason: reason.to_string(),
        });
        state.shutting_down = true;
        state.wake_driver();
    }

    /// Queue console input for the guest.
    ///
    /// The kernel's console driver polls for input while idle, so queuing bytes
    /// is enough; the notification wakes a parked `poll_oneoff` early.
    pub fn feed_input(&self, bytes: &[u8]) {
        self.host.console.feed(bytes);
    }

    /// Guest memory, for diagnostics and tests.
    pub fn memory(&self) -> &Memory {
        &self.memory
    }

    /// The instance, for tests that inspect exports.
    pub fn instance(&self) -> &Instance {
        &self.instance
    }

    /// The async store handle.
    pub fn store(&self) -> &StoreAsync {
        &self.store
    }

    /// Run the guest until it exits or the scheduler stops.
    pub async fn run(self) -> Result<ExitInfo> {
        if let Some(text) = self.config.scripted_input.clone() {
            // A plain OS thread keeps this independent of the executor: the
            // runtime must not need a `LocalSet` just to type into the console.
            let console = self.host.console.clone();
            let delay = Duration::from_millis(self.config.input_delay_ms);
            std::thread::spawn(move || {
                std::thread::sleep(delay);
                console.feed(text.as_bytes());
            });
        }
        tracing::info!(
            banner = %self.banner,
            memory_mib = self.config.memory_mib,
            "booting kernel"
        );
        self.scheduler.run().await
    }
}

fn wasi_args(cmdline: &str) -> Vec<Vec<u8>> {
    // argv = ["vmlinux", cmdline] (`js/core/kernel.ts:1218`), each NUL-terminated.
    let mut args = vec![b"vmlinux\0".to_vec()];
    if !cmdline.is_empty() {
        let mut arg = cmdline.as_bytes().to_vec();
        arg.push(0);
        args.push(arg);
    }
    args
}

fn console_size(config: &UnkernelConfig) -> u32 {
    // (rows << 16) | cols (`js/core/kernel.ts:776-779`); 0 means "unknown".
    match config.console_cols.zip(config.console_rows) {
        Some((cols, rows)) => ((u32::from(rows) & 0xffff) << 16) | (u32::from(cols) & 0xffff),
        None => 0,
    }
}

fn export(instance: &Instance, name: &str) -> Result<wasmer::Function> {
    instance
        .exports
        .get_function(name)
        .cloned()
        .map_err(|_| RuntimeError::Export(format!("missing export {name}")))
}

fn read_banner(instance: &Instance, store: &StoreAsync, memory: &Memory) -> String {
    let Ok(global) = instance.exports.get_global("linux_banner") else {
        return String::new();
    };
    let mut lock = store.store().write();
    let addr = match global.get(&mut lock) {
        wasmer::Value::I32(v) => v as u32 as u64,
        wasmer::Value::I64(v) => v as u64,
        _ => return String::new(),
    };
    let guest = GuestMemory::new(memory.clone());
    guest
        .read_cstr(&lock, addr, 512)
        .unwrap_or_default()
        .trim()
        .to_string()
}
