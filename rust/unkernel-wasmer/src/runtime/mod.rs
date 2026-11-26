//! Runtime layer: engine, module loading, import registry, kernel lifecycle.

pub mod config;
pub mod engine;
pub mod imports;
pub mod kernel;
pub mod module;

use std::path::Path;
use std::time::Duration;

pub use config::UnkernelConfig;
pub use engine::build_engine;
pub use kernel::Kernel;

use crate::error::{ExitKind, Result, RuntimeError};
use crate::scheduler::ExitInfo;

/// Boot a kernel and run it until it exits, optionally with a wall-clock limit.
///
/// Returns the guest's exit code, mirroring the JavaScript CLI: 0 power off,
/// 1 halt, 2 restart, 124 the host's timeout, 253 panic, 254 trap, 255 fatal.
pub async fn run(config: UnkernelConfig, timeout_secs: Option<u64>) -> Result<u8> {
    let kernel = Kernel::boot(config)?;
    let shared = kernel.shared();
    let exit = match timeout_secs {
        None => kernel.run().await?,
        Some(secs) => match tokio::time::timeout(Duration::from_secs(secs), kernel.run()).await {
            Ok(result) => result?,
            Err(_) => ExitInfo {
                code: 124,
                kind: ExitKind::Stopped,
                reason: format!("timeout after {secs}s"),
            },
        },
    };

    if exit.kind == ExitKind::Panic {
        eprintln!("[host] kernel panic: {}", exit.reason);
    }
    eprintln!("[host] kernel exited: {} (code {})", exit.reason, exit.code);
    let stats = shared.lock().stats;
    eprintln!(
        "[host] scheduler: {} switches, {} suspensions, {} resumptions, {} forks, \
         {} cancellations, {} completions, {} failures, {} max live tasks, {} yields",
        stats.switches,
        stats.suspensions,
        stats.resumptions,
        stats.forks,
        stats.cancellations,
        stats.completions,
        stats.failures,
        stats.max_live_tasks,
        stats.yields
    );
    Ok(exit.code as u8)
}

/// Print a module's import/export surface, its memory type and its bundled
/// boot metadata.  Used to check a kernel build against the import registry
/// before booting it.
pub fn inspect(path: &Path) -> Result<u8> {
    let engine = engine::build_engine();
    let module = module::load(&engine, path)?;
    let bundle = module::bundle_boot(&module);

    println!("module: {}", path.display());
    match module::imported_memory_type(&module) {
        Some(ty) => println!(
            "env.memory: min {} pages ({:.1} MiB), max {} pages, shared {}",
            ty.minimum.0,
            f64::from(ty.minimum.0) * 65536.0 / (1024.0 * 1024.0),
            ty.maximum
                .map(|m| m.0.to_string())
                .unwrap_or_else(|| "none".to_string()),
            ty.shared
        ),
        None => println!("env.memory: missing (not an Unkernel kernel)"),
    }
    println!(
        "initrd: {} bytes",
        bundle.initrd.as_ref().map(|i| i.len()).unwrap_or(0)
    );
    println!(
        "cmdline: {:?}",
        bundle.cmdline.as_deref().unwrap_or("<none>")
    );

    let imports: Vec<_> = module.imports().collect();
    println!("imports: {}", imports.len());
    for import in &imports {
        println!(
            "  {}.{}: {}",
            import.module(),
            import.name(),
            kind(import.ty())
        );
    }
    println!("exports: {}", module.exports().count());

    let mut missing = Vec::new();
    for import in &imports {
        if matches!(import.ty(), wasmer::ExternType::Memory(_)) {
            continue;
        }
        if !crate::runtime::imports::provides(import.module(), import.name()) {
            missing.push(format!("{}.{}", import.module(), import.name()));
        }
    }
    if missing.is_empty() {
        println!("registry: every function import is implemented");
        Ok(0)
    } else {
        println!("registry: MISSING {}", missing.join(", "));
        Err(RuntimeError::UnresolvedImports(missing.join(", ")))
    }
}

fn kind(ty: &wasmer::ExternType) -> String {
    match ty {
        wasmer::ExternType::Function(ft) => {
            let params: Vec<String> = ft.params().iter().map(|t| format!("{t:?}")).collect();
            let results: Vec<String> = ft.results().iter().map(|t| format!("{t:?}")).collect();
            format!("func ({}) -> ({})", params.join(", "), results.join(", "))
        }
        wasmer::ExternType::Memory(m) => format!(
            "memory min={} max={:?}",
            m.minimum.0,
            m.maximum.map(|m| m.0)
        ),
        wasmer::ExternType::Global(g) => format!("global {:?}", g.ty),
        wasmer::ExternType::Table(t) => format!("table {:?}", t.ty),
        wasmer::ExternType::Tag(t) => format!("tag {:?}", t),
    }
}
