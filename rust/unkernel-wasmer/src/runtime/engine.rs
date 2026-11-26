//! Engine construction.
//!
//! The runtime uses Wasmer's native (sys) backend with the Cranelift compiler
//! and the experimental async feature.  Compilation is single-threaded on
//! purpose: the whole execution model is pinned to one thread anyway
//! (`StoreAsync` is `!Send`), so parallel compilation would only add variance
//! to the boot-time measurements.

use wasmer::sys::{Cranelift, CraneliftOptLevel, NativeEngineExt};
use wasmer::{sys::Features, sys::Target, Engine};

/// Build the engine used for both WAT fixtures and the real kernel.
///
/// Cranelift's `None` optimization level is used so compilation is fast and
/// deterministic; guest code here is the Linux kernel plus the kwemu
/// interpreter, which is not sensitive to Cranelift's optimization level.
pub fn build_engine() -> Engine {
    engine_with(CraneliftOptLevel::None)
}

/// Build an engine with Cranelift's optimizing code generation.
pub fn build_engine_optimized() -> Engine {
    engine_with(CraneliftOptLevel::Speed)
}

fn engine_with(level: CraneliftOptLevel) -> Engine {
    let mut compiler = Cranelift::default();
    compiler.opt_level(level);
    Engine::new(Box::new(compiler), Target::default(), Features::default())
}
