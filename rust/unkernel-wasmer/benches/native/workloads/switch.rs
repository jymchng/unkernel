//! Bench plan §2.2 — task-switch latency.
//!
//! Methodology: the guest module (see `fixtures/ping_pong.wat`) switches
//! between two tasks `iters` times; one *sample* is a complete scheduler run of
//! `inner_iters_per_sample` switches.  The number reported is
//! `elapsed / switches`, in nanoseconds, i.e. one `wasm_switch_to` call:
//! park the caller, resume the other task.
//!
//! The measured region covers exactly `Scheduler::run().await` — module
//! compilation and instantiation happen before the timer starts, and the
//! shared-counter bookkeeping inside the guest is part of the switch cost.

use std::time::Instant;

use unkernel_wasmer::scheduler::{ReturnPolicy, Scheduler, SharedHandle};

use crate::fixtures;
use crate::report::Record;
use crate::support::{new_trace, ExtraImports, Fixture};

/// Run one ping-pong sample of `iters` switches; returns (ns per switch, switches seen).
async fn one_sample(iters: u64) -> Result<(f64, u64), String> {
    let shared = SharedHandle::new();
    let extra = {
        let mut e = ExtraImports::new(shared.clone(), new_trace());
        // The fixture calls `proc_exit(0)` when the counter reaches `iters`.
        e.wasi_proc_exit = true;
        // Trace markers are not needed and would add cost inside the switch.
        e.trace_suspends = false;
        e
    };
    let fixture = Fixture::build(&fixtures::ping_pong(iters), extra);
    let scheduler = Scheduler::new(
        shared.clone(),
        fixture.store_async(),
        fixture.function("task_a"),
        fixture.function("ret_from_fork"),
        ReturnPolicy::Fatal,
    );

    let started = Instant::now();
    let exit = scheduler
        .run()
        .await
        .map_err(|e| format!("scheduler run failed: {e}"))?;
    let elapsed = started.elapsed();

    if exit.code != 0 {
        return Err(format!("guest exited with code {} instead of 0", exit.code));
    }
    // The guest performs one extra switch before entering its loop (the
    // `wasm_switch_to(0, 1, 1, 0)` in `task_a`), so divide by what the
    // scheduler actually counted rather than by the requested iteration count.
    let switches = shared.lock().stats.switches as u64;
    if switches == 0 {
        return Err("scheduler reported zero task switches".to_string());
    }
    Ok((elapsed.as_secs_f64() * 1e9 / switches as f64, switches))
}

/// `switch.one_way_ns`: ns per single `wasm_switch_to`.
pub async fn one_way_ns(warmup_iters: u64, samples: usize, iters: u64) -> (Record, Option<u64>) {
    let name = "switch.one_way_ns";
    // Warmup: a short, discarded run of the same fixture.
    if let Err(e) = one_sample(warmup_iters).await {
        return (
            Record::failed(name, "ns", format!("warmup run failed: {e}")),
            None,
        );
    }

    let mut values = Vec::with_capacity(samples);
    let mut observed = None;
    for i in 0..samples {
        match one_sample(iters).await {
            Ok((ns, switches)) => {
                values.push(ns);
                if observed.is_none() {
                    observed = Some(switches);
                }
            }
            Err(e) => {
                return (
                    Record::failed(name, "ns", format!("sample {i} failed: {e}")),
                    observed,
                )
            }
        }
    }
    let rec = Record::new(name, "ns")
        .warmup(warmup_iters)
        .inner(observed.unwrap_or(iters))
        .param("ring", 2u64)
        .param("backend", "cranelift")
        .param("fixture", "tests/stress.rs::ping_pong_wat")
        .samples(values);
    (rec, observed)
}
