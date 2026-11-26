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

use wasmer::{
    imports, AsStoreAsync, Function, Instance, Memory, MemoryType, Module, RuntimeError, Store,
    StoreAsync, Value,
};
use unkernel_wasmer::imports::{unkernel, wasi};
use unkernel_wasmer::scheduler::SharedHandle;

/// Raw marker numbers traced by the guest, in order.
pub type Trace = Arc<Mutex<Vec<i32>>>;

/// A switch-import implementation with the real kernel signature.
pub type SwitchFn = dyn Fn(
    i64,
    i64,
    i32,
    i32,
) -> Pin<Box<dyn Future<Output = Result<i64, RuntimeError>>>>;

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
}

impl Fixture {
    /// Compile and instantiate `wat` with the production switch import.
    ///
    /// `trace` is the guest's `test.trace(i32)` sink.  `wrap_switch`, when
    /// given, wraps the production switch import (the three-task test uses it
    /// to record suspensions).
    pub fn build(
        wat: &str,
        extra: ExtraImports,
    ) -> Self {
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
        let switch = Function::new_typed_async(&mut store, move |prev: i64, next: i64, is_new: i32, prev_dead: i32| {
            if extra.trace_suspends {
                // Marker 100 + task id: "task <id> suspended".
                trace_for_switch.lock().unwrap().push(100 + prev as i32);
            }
            inner(prev, next, is_new, prev_dead)
        });

        let mut import_object = imports! {
            "env" => { "memory" => memory },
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
