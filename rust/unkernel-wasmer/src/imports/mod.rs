//! Host import implementations.
//!
//! The import registry is explicit: every module and function the kernel
//! imports is registered by name, and an unknown import is a hard
//! instantiation error instead of the silently-throwing stub the JavaScript
//! runtime installs (`js/core/kernel.ts:1135-1139`).

pub mod devices;
pub mod unkernel;
pub mod wasi;
pub mod wasi_sync;
