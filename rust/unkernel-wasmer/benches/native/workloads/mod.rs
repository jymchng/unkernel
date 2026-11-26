//! Workloads, one module per bench-plan section:
//!
//! * [`switch`] — §2.2 task-switch latency (synthetic WAT fixture)
//! * [`boot`] — §2.1 boot stages and §2.6 memory (real kernel bundle)
//! * [`unavailable`] — everything that cannot be measured here, with reasons

pub mod boot;
pub mod switch;
pub mod unavailable;
