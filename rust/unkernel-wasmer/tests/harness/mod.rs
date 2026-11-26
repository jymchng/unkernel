//! Test harness: build a tiny wasm module wired to the real scheduler.
//!
//! The harness deliberately uses the production `Scheduler`, the production
//! `imports::unkernel::switch_to` and the production state machine.  Only the
//! guest module and the trace sink are fixtures, so a passing test exercises
//! the same code path the Linux kernel takes.

#![allow(dead_code)]

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use unkernel_wasmer::imports::{unkernel, wasi};
use unkernel_wasmer::scheduler::SharedHandle;
use wasmer::{
    imports, AsStoreAsync, Function, Instance, Memory, MemoryType, Module, RuntimeError, Store,
    StoreAsync, Value,
};

/// Raw marker numbers traced by the guest, in order.
pub type Trace = Arc<Mutex<Vec<i32>>>;

/// A switch-import implementation with the real kernel signature.
pub type SwitchFn =
    dyn Fn(i64, i64, i32, i32) -> Pin<Box<dyn Future<Output = Result<i64, RuntimeError>>>>;

/// One instantiated fixture module.
pub struct Fixture {
    /// The async store handle (one writer at a time, as Wasmer requires).
    pub store: StoreAsync,
    /// The instantiated module.
    pub instance: Instance,
    /// State shared with the scheduler and its host imports.
    pub shared: SharedHandle,
    /// Everything the guest and the scheduler traced, in order.
    pub trace: Trace,
    /// Console output captured by the production buffered console.
    pub console_out: Arc<Mutex<Vec<u8>>>,
    /// The guest's linear memory (the fixture imports it, so it is not exported).
    pub memory: Memory,
}

impl Fixture {
    /// Compile and instantiate `wat` with the production switch import.
    ///
    /// `trace` is the guest's `test.trace(i32)` sink.  `wrap_switch`, when
    /// given, wraps the production switch import (the three-task test uses it
    /// to record suspensions).
    pub fn build(wat: &str, extra: ExtraImports) -> Self {
        let engine = unkernel_wasmer::runtime::build_engine();
        let module = Module::new(
            &engine,
            wat::parse_str(wat).expect("the fixture WAT must be valid"),
        )
        .expect("the fixture module must compile");

        let mut store = Store::new(engine);
        // The fixture guest declares `(memory 1)`; give it one page with room
        // to grow, which also exercises the checked memory layer.
        let memory = Memory::new(&mut store, MemoryType::new(1, Some(4), false))
            .expect("create the fixture memory");

        let shared = extra.shared.clone();
        let trace_fn = Function::new_typed(&mut store, {
            let trace = extra.trace.clone();
            move |marker: i32| {
                trace.lock().unwrap().push(marker);
            }
        });

        let inner = unkernel::switch_to(shared.clone());
        let trace_for_switch = extra.trace.clone();
        let switch = Function::new_typed_async(
            &mut store,
            move |prev: i64, next: i64, is_new: i32, prev_dead: i32| {
                if extra.trace_suspends {
                    // Marker 100 + task id: "task <id> suspended".
                    trace_for_switch.lock().unwrap().push(100 + prev as i32);
                }
                inner(prev, next, is_new, prev_dead)
            },
        );

        let mut import_object = imports! {
            "env" => { "memory" => memory.clone() },
            "unkernel" => { "wasm_switch_to" => switch },
            "test" => { "trace" => trace_fn },
        };
        let stack_drop = Function::new_typed(&mut store, unkernel::stack_drop(shared.clone()));
        import_object.define("unkernel", "wasm_stack_drop", stack_drop);
        if extra.wasi_proc_exit {
            let proc_exit = Function::new_typed_async(&mut store, wasi::proc_exit(shared.clone()));
            import_object.define("wasi_snapshot_preview1", "proc_exit", proc_exit);
        }
        if extra.wasi_sched_yield {
            let sched_yield =
                Function::new_typed_async(&mut store, wasi::sched_yield(shared.clone()));
            import_object.define("wasi_snapshot_preview1", "sched_yield", sched_yield);
        }
        for (module, name, function) in extra.raw_imports {
            import_object.define(module, name, function);
        }

        let store_async = store.into_async();
        let instance = {
            // A top-level write lock is the documented way to reach the
            // `AsStoreMut` API from outside a guest call.
            let mut lock = store_async.store().write();
            Instance::new(&mut lock, &module, &import_object).expect("instantiate the fixture")
        };

        Self {
            store: store_async,
            instance,
            shared,
            trace: extra.trace,
            console_out: Arc::new(Mutex::new(Vec::new())),
            memory,
        }
    }

    /// A copy of the raw trace markers collected so far.
    pub fn trace(&self) -> Vec<i32> {
        self.trace.lock().unwrap().clone()
    }

    /// A clonable handle to the async store for the scheduler.
    pub fn store_async(&self) -> StoreAsync {
        self.store.store()
    }

    /// Look up an exported function.
    pub fn function(&self, name: &str) -> Function {
        self.instance
            .exports
            .get_function(name)
            .unwrap_or_else(|e| panic!("missing export {name}: {e}"))
            .clone()
    }

    /// Read an exported i32/i64 global as u64.
    pub fn global(&self, name: &str) -> u64 {
        let g = self
            .instance
            .exports
            .get_global(name)
            .unwrap_or_else(|e| panic!("missing global {name}: {e}"));
        let mut lock = self.store.store().write();
        match g.get(&mut lock) {
            Value::I32(v) => v as u32 as u64,
            Value::I64(v) => v as u64,
            other => panic!("global {name} is {other:?}, expected i32/i64"),
        }
    }
}

/// Extra imports a fixture needs besides `env.memory`, `test.trace` and
/// `unkernel.wasm_switch_to`.
pub struct ExtraImports {
    /// Shared scheduler state.
    pub shared: SharedHandle,
    /// Guest trace sink.
    pub trace: Trace,
    /// Record `"<task>: suspend"` when the guest switches away.
    pub trace_suspends: bool,
    /// Additional `(module, name, function)` imports.
    pub raw_imports: Vec<(&'static str, &'static str, Function)>,
    /// Register the production `wasi_snapshot_preview1.proc_exit` import.
    pub wasi_proc_exit: bool,
    /// Register the production `wasi_snapshot_preview1.sched_yield` import.
    pub wasi_sched_yield: bool,
}

impl ExtraImports {
    /// Minimal imports: shared state and a trace sink.
    pub fn new(shared: SharedHandle, trace: Trace) -> Self {
        Self {
            shared,
            trace,
            trace_suspends: true,
            raw_imports: Vec::new(),
            wasi_proc_exit: false,
            wasi_sched_yield: false,
        }
    }
}

/// Create an empty trace sink.
pub fn new_trace() -> Trace {
    Arc::new(Mutex::new(Vec::new()))
}

// ---------------------------------------------------------------------------
// Fixtures that use the production import registry.
// ---------------------------------------------------------------------------

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::AtomicU32;

use unkernel_wasmer::host::HostState;
use unkernel_wasmer::memory::GuestMemory;
use unkernel_wasmer::runtime::imports as registry;
use unkernel_wasmer::services::{Clock, Console, FdTable};
use wasmer::{FunctionEnv, Instance as WasmerInstance};

impl Fixture {
    /// Instantiate `wat` against the *production* import registry.
    ///
    /// The registry registers every import the kernel needs; the fixture module
    /// simply declares the subset it uses, which is exactly how the real kernel
    /// is wired.
    pub fn with_registry(wat: &str, files: &[(&str, &[u8])], args: &[&str]) -> Self {
        let engine = unkernel_wasmer::runtime::build_engine();
        let module = Module::new(
            &engine,
            wat::parse_str(wat).expect("the fixture WAT must be valid"),
        )
        .expect("the fixture module must compile");

        let mut store = Store::new(engine);
        let memory = Memory::new(&mut store, MemoryType::new(4, Some(64), false))
            .expect("create the fixture memory");

        let shared = SharedHandle::new();
        let (console, console_out) = Console::buffered();
        let files: BTreeMap<String, Arc<Vec<u8>>> = files
            .iter()
            .map(|(name, data)| ((*name).to_string(), Arc::new(data.to_vec())))
            .collect();
        let args = args
            .iter()
            .map(|a| {
                let mut v = a.as_bytes().to_vec();
                v.push(0);
                v
            })
            .collect();

        let host = Arc::new(HostState {
            shared: shared.clone(),
            memory: GuestMemory::new(memory.clone()),
            clock: Clock::new(),
            console,
            fds: Mutex::new(FdTable::new(files)),
            args,
            console_size: AtomicU32::new(0),
            jit_enabled: false,
            net_rx: Mutex::new(VecDeque::new()),
            net_mac: [0; 6],
        });

        let env = FunctionEnv::new(&mut store, host.clone());
        let imports = registry::build(&mut store, memory.clone(), host.clone(), &env);
        registry::verify(&module, &imports).expect("the fixture's imports must all be registered");

        let store_async = store.into_async();
        let instance: WasmerInstance = {
            let mut lock = store_async.store().write();
            Instance::new(&mut lock, &module, &imports).expect("instantiate the fixture")
        };

        Self {
            store: store_async,
            instance,
            shared,
            trace: new_trace(),
            console_out,
            memory,
        }
    }

    /// Call a guest export that returns a single `i32`, synchronously.
    pub fn call_i32(&self, name: &str) -> Result<i32, RuntimeError> {
        let function = self.function(name);
        let mut lock = self.store.store().write();
        let results = function.call(&mut lock, &[])?;
        match results.first() {
            Some(Value::I32(v)) => Ok(*v),
            other => panic!("{name} returned {other:?}, expected one i32"),
        }
    }

    /// Read a `u32` out of guest memory.
    pub fn read_u32(&self, addr: u32) -> u32 {
        let lock = self.store.store().read();
        GuestMemory::new(self.memory.clone())
            .read_u32(&lock, u64::from(addr))
            .expect("in-bounds read")
    }

    /// Read a `u64` out of guest memory.
    pub fn read_u64(&self, addr: u32) -> u64 {
        let lock = self.store.store().read();
        GuestMemory::new(self.memory.clone())
            .read_u64(&lock, u64::from(addr))
            .expect("in-bounds read")
    }

    /// Read a byte range out of guest memory.
    pub fn read_bytes(&self, addr: u32, len: usize) -> Vec<u8> {
        let lock = self.store.store().read();
        GuestMemory::new(self.memory.clone())
            .read(&lock, u64::from(addr), len)
            .expect("in-bounds read")
    }

    /// Everything the guest wrote to its console.
    pub fn console_output(&self) -> String {
        String::from_utf8_lossy(&self.console_out.lock().unwrap()).into_owned()
    }
}
