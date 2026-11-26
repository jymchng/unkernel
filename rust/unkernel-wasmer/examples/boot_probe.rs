//! Probe: compile (and optionally instantiate) a real kernel module.
//!
//! ```sh
//! cargo run --release --example boot_probe -- ../../vendor/build/bundle/unkernel.wasm
//! ```

use std::path::PathBuf;
use std::time::Instant;

use wasmer::{ExternType, Module, Store};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path: PathBuf = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "../../vendor/build/bundle/unkernel.wasm".to_string())
        .into();
    let bytes = std::fs::read(&path)?;
    println!("module: {} ({} bytes)", path.display(), bytes.len());

    let engine = unkernel_wasmer::runtime::build_engine();
    let t0 = Instant::now();
    let module = Module::new(&engine, bytes)?;
    println!("compile: {:?}", t0.elapsed());

    let imports: Vec<_> = module.imports().collect();
    println!("imports: {}", imports.len());
    for imp in imports {
        println!("  {}.{}: {:?}", imp.module(), imp.name(), imp.ty());
    }
    println!("exports: {}", module.exports().count());

    let _store = Store::new(engine);
    Ok(())
}

/// Keep the import type formatting honest across Wasmer releases.
#[allow(dead_code)]
fn describe(ty: &ExternType) -> String {
    format!("{ty:?}")
}
