//! Module loading and the bundle's boot metadata.
//!
//! A bundle (`unkernel.wasm`) carries its initrd, command line and device-data
//! template in custom sections written by `kernel/tools/bundle.mjs`, and the
//! JavaScript runtime reads them the same way (`js/core/kernel.ts:291-303`).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use wasmer::{MemoryType, Module};

use crate::error::{Result, RuntimeError};

/// The metadata a bundle carries.
#[derive(Debug, Default, Clone)]
pub struct BundleBoot {
    /// Initramfs image (`unkernel.initrd`).
    pub initrd: Option<Vec<u8>>,
    /// Kernel command line (`unkernel.cmdline`).
    pub cmdline: Option<String>,
    /// Device-data disk template (`unkernel.datadisk`), unused by this runtime.
    pub datadisk: Option<Vec<u8>>,
}

/// Read the module's boot metadata.
pub fn bundle_boot(module: &Module) -> BundleBoot {
    BundleBoot {
        initrd: module
            .custom_sections("unkernel.initrd")
            .next()
            .map(|s| s.to_vec()),
        cmdline: module.custom_sections("unkernel.cmdline").next().map(|s| {
            String::from_utf8_lossy(&s)
                .trim_end_matches('\0')
                .to_string()
        }),
        datadisk: module
            .custom_sections("unkernel.datadisk")
            .next()
            .map(|s| s.to_vec()),
    }
}

/// Read and compile a kernel module.
pub fn load(engine: &wasmer::Engine, path: &Path) -> Result<Module> {
    let bytes = std::fs::read(path)
        .map_err(|e| RuntimeError::Module(format!("cannot read {}: {e}", path.display())))?;
    Module::new(engine, bytes).map_err(|e| RuntimeError::Module(format!("{}: {e}", path.display())))
}

/// The `env.memory` import type declared by the module, if it declares one.
pub fn imported_memory_type(module: &Module) -> Option<MemoryType> {
    for import in module.imports() {
        if let wasmer::ExternType::Memory(ty) = import.ty() {
            return Some(*ty);
        }
    }
    None
}

/// Build the host memory for a module.
///
/// The kernel sizes its RAM from the memory it is given and never grows it.
/// The host memory therefore has a fixed size, and its maximum is set to the
/// same value so the engine reserves no more address space than needed
/// (`js/core/kernel.ts:1151-1164`).  The declared import type must accept it:
/// the host's minimum must be at least the module's minimum, and the host's
/// maximum at most the module's maximum.
pub fn host_memory(
    store: &mut wasmer::Store,
    module: &Module,
    mib: usize,
) -> Result<wasmer::Memory> {
    let pages = (mib * 1024 * 1024 / 65536) as u32;
    match imported_memory_type(module) {
        Some(declared) if declared.shared => Err(RuntimeError::Config(
            "the module imports a shared memory (SMP build); this runtime implements \
             single-CPU execution only"
                .to_string(),
        )),
        Some(declared) => {
            // `Pages` is a typed wrapper in Wasmer 7.
            let min = declared.minimum.0;
            let max = declared.maximum.map(|m| m.0).unwrap_or(pages);
            if pages < min {
                return Err(RuntimeError::Config(format!(
                    "memory_mib={mib} is below the module's declared minimum of {min} pages \
                     ({:.1} MiB)",
                    f64::from(min) * 65536.0 / (1024.0 * 1024.0)
                )));
            }
            if pages > max {
                return Err(RuntimeError::Config(format!(
                    "memory_mib={mib} exceeds the module's declared maximum of {max} pages \
                     ({:.1} MiB)",
                    f64::from(max) * 65536.0 / (1024.0 * 1024.0)
                )));
            }
            wasmer::Memory::new(store, MemoryType::new(pages, Some(pages), false)).map_err(|e| {
                RuntimeError::Config(format!("cannot allocate {mib} MiB of guest memory: {e}"))
            })
        }
        None => Err(RuntimeError::Module(
            "the module does not import env.memory: not an Unkernel kernel".to_string(),
        )),
    }
}

/// The read-only files of the preopened `/`: the initrd, as `initrd`.
pub fn preopen_files(initrd: Option<Vec<u8>>) -> BTreeMap<String, Arc<Vec<u8>>> {
    let mut files = BTreeMap::new();
    if let Some(initrd) = initrd {
        files.insert("initrd".to_string(), Arc::new(initrd));
    }
    files
}

/// Check that the module looks like the Unkernel kernel: the exports the
/// runtime calls must exist with the expected types.
pub fn check_kernel_exports(
    instance: &wasmer::Instance,
    store: &impl wasmer::AsStoreRef,
) -> Result<()> {
    // `_start` takes nothing; `ret_from_fork(prev, next)` takes two i64 task
    // identifiers (verified against the shipped module).
    let expected: [(&str, usize); 2] = [("_start", 0), ("ret_from_fork", 2)];
    for (name, arity) in expected {
        let f = instance
            .exports
            .get_function(name)
            .map_err(|_| RuntimeError::Export(format!("missing export {name}")))?;
        let ty = f.ty(store);
        if ty.params().len() != arity {
            return Err(RuntimeError::Export(format!(
                "export {name} takes {} parameters, expected {arity}",
                ty.params().len()
            )));
        }
    }
    Ok(())
}
