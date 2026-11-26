//! Guest fixtures (WAT) used by the synthetic workloads.
//!
//! The only fixture is the two-task ping-pong module: it is *identical* to the
//! one the scheduler stress test runs (`tests/stress.rs::ping_pong_wat`), just
//! with a parameterised iteration count, so `switch.*` measures the same guest
//! shape the test suite already validates.

/// The ping-pong module source, verbatim, with `{n}` as the iteration count.
const PING_PONG: &str = include_str!("fixtures/ping_pong.wat");

/// Ping-pong module that performs `iters` `wasm_switch_to` calls in total
/// (both tasks share one guest counter and stop when it reaches `iters`).
pub fn ping_pong(iters: u64) -> String {
    PING_PONG.replace("{n}", &iters.to_string())
}
