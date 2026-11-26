//! The import registry.
//!
//! Every module/name the kernel imports is registered explicitly.  After
//! building the object, [`verify`] walks the module's import list and reports
//! any name this runtime does not provide — an unresolved import aborts
//! instantiation with a precise list, instead of the JavaScript runtime's
//! behaviour of installing a stub that throws when called
//! (`js/core/kernel.ts:1135-1139`).

use std::sync::Arc;

use wasmer::{Function, FunctionEnv, Imports, Instance, Memory, Module, Store, StoreAsync};

use crate::error::{Result, RuntimeError};
use crate::host::HostState;
use crate::imports::{devices, unkernel, wasi, wasi_sync};

/// Register every import the kernel needs.
///
/// `memory` is the host-provided `env.memory`; `env` carries the host state for
/// the one async import that needs the store after a suspension
/// (`poll_oneoff`).
pub fn build(
    store: &mut Store,
    memory: Memory,
    host: Arc<HostState>,
    env: &FunctionEnv<Arc<HostState>>,
) -> Imports {
    let mut imports = Imports::new();
    let shared = host.shared.clone();

    imports.define("env", "memory", memory);

    // --- task switching ---------------------------------------------------
    imports.define(
        "unkernel",
        "wasm_switch_to",
        Function::new_typed_async(store, unkernel::switch_to(shared.clone())),
    );
    imports.define(
        "unkernel",
        "wasm_snapshot_point",
        Function::new_typed(store, unkernel::snapshot_point(shared.clone())),
    );
    imports.define(
        "unkernel",
        "wasm_stack_drop",
        Function::new_typed(store, unkernel::stack_drop(shared.clone())),
    );

    // --- WASI: synchronous -------------------------------------------------
    let wasi_module = "wasi_snapshot_preview1";
    imports.define(
        wasi_module,
        "random_get",
        Function::new_typed_with_env(store, env, wasi_sync::random_get()),
    );
    imports.define(
        wasi_module,
        "clock_time_get",
        Function::new_typed_with_env(store, env, wasi_sync::clock_time_get()),
    );
    imports.define(
        wasi_module,
        "fd_write",
        Function::new_typed_with_env(store, env, wasi_sync::fd_write()),
    );
    imports.define(
        wasi_module,
        "fd_read",
        Function::new_typed_with_env(store, env, wasi_sync::fd_read()),
    );
    imports.define(
        wasi_module,
        "args_sizes_get",
        Function::new_typed_with_env(store, env, wasi_sync::args_sizes_get()),
    );
    imports.define(
        wasi_module,
        "args_get",
        Function::new_typed_with_env(store, env, wasi_sync::args_get()),
    );
    imports.define(
        wasi_module,
        "fd_prestat_get",
        Function::new_typed_with_env(store, env, wasi_sync::fd_prestat_get()),
    );
    imports.define(
        wasi_module,
        "path_open",
        Function::new_typed_with_env(store, env, wasi_sync::path_open()),
    );
    imports.define(
        wasi_module,
        "fd_close",
        Function::new_typed_with_env(store, env, wasi_sync::fd_close()),
    );
    imports.define(
        wasi_module,
        "fd_filestat_get",
        Function::new_typed_with_env(store, env, wasi_sync::fd_filestat_get()),
    );

    // --- WASI: asynchronous ------------------------------------------------
    imports.define(
        wasi_module,
        "proc_exit",
        Function::new_typed_async(store, wasi::proc_exit(shared.clone())),
    );
    imports.define(
        wasi_module,
        "sched_yield",
        Function::new_typed_async(store, wasi::sched_yield(shared.clone())),
    );
    imports.define(
        wasi_module,
        "poll_oneoff",
        Function::new_typed_with_env_async(store, env, wasi::poll_oneoff()),
    );

    // --- console geometry and diagnostics ----------------------------------
    imports.define(
        "unkernel",
        "wasm_driver_console_size",
        Function::new_typed(store, devices::console_size(host.clone())),
    );
    imports.define(
        "unkernel",
        "wasm_dump_stacktrace",
        Function::new_typed_with_env(store, env, devices::dump_stacktrace()),
    );

    // --- devices: explicitly absent ---------------------------------------
    imports.define(
        "unkernel",
        "wasm_driver_fb_init",
        Function::new_typed(store, devices::fb_init()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_fb_mode",
        Function::new_typed(store, devices::fb_mode()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_fb_attach",
        Function::new_typed(store, devices::fb_attach()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_virtio_init",
        Function::new_typed(store, devices::virtio_init()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_virtio_features",
        Function::new_typed(store, devices::virtio_features()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_virtio_set_features",
        Function::new_typed(store, devices::virtio_set_features()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_virtio_config",
        Function::new_typed(store, devices::virtio_config()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_virtio_status",
        Function::new_typed(store, devices::virtio_status()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_virtio_queue_max",
        Function::new_typed(store, devices::virtio_queue_max()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_virtio_queue_set",
        Function::new_typed(store, devices::virtio_queue_set()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_virtio_interrupt",
        Function::new_typed(store, devices::virtio_interrupt()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_virtio_notify",
        Function::new_typed(store, devices::virtio_notify()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_block_info",
        Function::new_typed(store, devices::block_info()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_block_reap",
        Function::new_typed(store, devices::block_reap()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_block_submit",
        Function::new_typed(store, devices::block_submit()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_shm_init",
        Function::new_typed(store, devices::shm_init()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_shm_request",
        Function::new_typed(store, devices::shm_request()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_shm_reply",
        Function::new_typed(store, devices::shm_reply()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_shm_detach",
        Function::new_typed(store, devices::shm_detach()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_shm_attach",
        Function::new_typed(store, devices::shm_attach()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_net_init",
        Function::new_typed(store, devices::net_init()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_net_rx_len",
        Function::new_typed(store, devices::net_rx_len()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_net_recv",
        Function::new_typed(store, devices::net_recv()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_net_send",
        Function::new_typed(store, devices::net_send()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_input_init",
        Function::new_typed(store, devices::input_init()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_input_read",
        Function::new_typed(store, devices::input_read()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_input_state",
        Function::new_typed(store, devices::input_state()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_sound_init",
        Function::new_typed(store, devices::sound_init()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_sound_event",
        Function::new_typed(store, devices::sound_event()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_sound_write",
        Function::new_typed(store, devices::sound_write()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_vsock_init",
        Function::new_typed(store, devices::vsock_init()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_vsock_send",
        Function::new_typed(store, devices::vsock_send()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_vsock_rx_len",
        Function::new_typed(store, devices::vsock_rx_len()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_vsock_recv",
        Function::new_typed(store, devices::vsock_recv()),
    );
    imports.define(
        "unkernel",
        "wasm_driver_vsock_keep",
        Function::new_typed(store, devices::vsock_keep()),
    );

    // --- kwemu's JIT tier: explicitly not offered --------------------------
    imports.define(
        "unkernel",
        "kw_host_jit_caps",
        Function::new_typed(store, devices::jit_caps()),
    );
    imports.define(
        "unkernel",
        "kw_host_jit_compile",
        Function::new_typed(store, devices::jit_compile()),
    );
    imports.define(
        "unkernel",
        "kw_host_jit_free",
        Function::new_typed(store, devices::jit_free()),
    );

    imports
}

/// Check that every import the module declares is registered.
pub fn verify(module: &Module, imports: &Imports) -> Result<()> {
    let mut missing = Vec::new();
    for import in module.imports() {
        let ns = import.module();
        let name = import.name();
        let found = imports
            .get_namespace_exports(ns)
            .map(|exports| exports.get_extern(name).is_some())
            .unwrap_or(false);
        if !found {
            missing.push(format!("{ns}.{name}"));
        }
    }
    if missing.is_empty() {
        Ok(())
    } else {
        Err(RuntimeError::UnresolvedImports(missing.join(", ")))
    }
}

/// Instantiate the kernel and return the instance plus the async store handle.
pub fn instantiate(
    store: Store,
    module: &Module,
    imports: &Imports,
) -> Result<(Instance, StoreAsync)> {
    use wasmer::AsStoreAsync;
    let store_async = store.into_async();
    let instance = {
        let mut lock = store_async.store().write();
        Instance::new(&mut lock, module, imports)
            .map_err(|e| RuntimeError::Instantiation(e.to_string()))?
    };
    Ok((instance, store_async))
}

/// Every `(module, function)` this runtime implements.
///
/// Kept as data so `unkernel-wasmer inspect` can check a kernel build against
/// it without instantiating anything, and so the registry test can prove the
/// list matches the real kernel exactly.
pub const IMPLEMENTED: &[(&str, &str)] = &[
    ("unkernel", "wasm_switch_to"),
    ("unkernel", "wasm_snapshot_point"),
    ("unkernel", "wasm_stack_drop"),
    ("unkernel", "wasm_dump_stacktrace"),
    ("unkernel", "wasm_driver_fb_init"),
    ("unkernel", "wasm_driver_fb_mode"),
    ("unkernel", "wasm_driver_fb_attach"),
    ("unkernel", "wasm_driver_virtio_init"),
    ("unkernel", "wasm_driver_virtio_features"),
    ("unkernel", "wasm_driver_virtio_set_features"),
    ("unkernel", "wasm_driver_virtio_config"),
    ("unkernel", "wasm_driver_virtio_status"),
    ("unkernel", "wasm_driver_virtio_queue_max"),
    ("unkernel", "wasm_driver_virtio_queue_set"),
    ("unkernel", "wasm_driver_virtio_interrupt"),
    ("unkernel", "wasm_driver_virtio_notify"),
    ("unkernel", "wasm_driver_console_size"),
    ("unkernel", "wasm_driver_block_info"),
    ("unkernel", "wasm_driver_block_reap"),
    ("unkernel", "wasm_driver_block_submit"),
    ("unkernel", "wasm_driver_shm_init"),
    ("unkernel", "wasm_driver_shm_request"),
    ("unkernel", "wasm_driver_shm_reply"),
    ("unkernel", "wasm_driver_shm_detach"),
    ("unkernel", "wasm_driver_shm_attach"),
    ("unkernel", "wasm_driver_net_init"),
    ("unkernel", "wasm_driver_net_rx_len"),
    ("unkernel", "wasm_driver_net_recv"),
    ("unkernel", "wasm_driver_net_send"),
    ("unkernel", "wasm_driver_input_init"),
    ("unkernel", "wasm_driver_input_read"),
    ("unkernel", "wasm_driver_input_state"),
    ("unkernel", "wasm_driver_sound_init"),
    ("unkernel", "wasm_driver_sound_event"),
    ("unkernel", "wasm_driver_sound_write"),
    ("unkernel", "wasm_driver_vsock_init"),
    ("unkernel", "wasm_driver_vsock_send"),
    ("unkernel", "wasm_driver_vsock_rx_len"),
    ("unkernel", "wasm_driver_vsock_recv"),
    ("unkernel", "wasm_driver_vsock_keep"),
    ("unkernel", "kw_host_jit_caps"),
    ("unkernel", "kw_host_jit_free"),
    ("unkernel", "kw_host_jit_compile"),
    ("wasi_snapshot_preview1", "random_get"),
    ("wasi_snapshot_preview1", "clock_time_get"),
    ("wasi_snapshot_preview1", "proc_exit"),
    ("wasi_snapshot_preview1", "fd_write"),
    ("wasi_snapshot_preview1", "fd_read"),
    ("wasi_snapshot_preview1", "poll_oneoff"),
    ("wasi_snapshot_preview1", "sched_yield"),
    ("wasi_snapshot_preview1", "args_sizes_get"),
    ("wasi_snapshot_preview1", "args_get"),
    ("wasi_snapshot_preview1", "fd_prestat_get"),
    ("wasi_snapshot_preview1", "path_open"),
    ("wasi_snapshot_preview1", "fd_close"),
    ("wasi_snapshot_preview1", "fd_filestat_get"),
];

/// Imports this runtime implements that the shipped bundle does **not**
/// declare.
///
/// `unkernel.wasm_stack_drop` exists in the kernel tree for builds that park a
/// task and resume it on a fresh stack (SMP, and the `wasm64` variant); the
/// single-CPU bundle in `vendor/build/bundle/unkernel.wasm` never imports it.
/// It is implemented anyway because the module is a build artefact: an SMP or
/// differently configured kernel would import it, and the scheduler tests
/// exercise the path (`tests/task_cancellation.rs`).
pub const EXTRA_PROVIDED: &[(&str, &str)] = &[("unkernel", "wasm_stack_drop")];

/// Whether this runtime implements `module`/`name` (the memory import aside).
pub fn provides(module: &str, name: &str) -> bool {
    IMPLEMENTED.contains(&(module, name))
}

/// Whether the name is provided even though the shipped kernel does not import
/// it (see [`EXTRA_PROVIDED`]).
pub fn is_extra(module: &str, name: &str) -> bool {
    EXTRA_PROVIDED.contains(&(module, name))
}
