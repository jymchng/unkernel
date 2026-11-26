//! Unkernel native-runtime benchmark harness.
//!
//! This is a plain binary (a `[[bin]]` target pointing into `benches/`), not
//! libtest bench harness: it runs on stable Rust, needs no `#[bench]`, and is
//! started with
//!
//! ```text
//! cargo run --release --bin unkernel-bench -- [OPTIONS]
//! ```
//!
//! It implements the workloads of `docs/benchmarks/benchmark-plan.md` against
//! the *real* runtime (`unkernel_wasmer`) and the real kernel bundle, and
//! writes `unkernel-bench/v1` results into `benches/results/`.  Workloads that
//! cannot run here are written with an `error` field explaining exactly what is
//! missing — a number is never invented.
//!
//! `support` is the scheduler fixture wiring used by the integration tests
//! (`tests/harness/mod.rs`); it is included read-only so the synthetic
//! `switch.*` workload drives the same production `Scheduler` the tests do.

#[path = "../../tests/harness/mod.rs"]
mod support;

mod cli;
mod fixtures;
mod meta;
mod report;
mod stats;
mod workloads;

use std::time::Instant;

use report::Record;

fn main() {
    let args = match cli::parse(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(2);
        }
    };

    if args.command == cli::Command::List {
        print_list(&args);
        return;
    }

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");

    let records = runtime.block_on(run(&args));
    drop(runtime);

    let meta = meta::collect(profile_name(), Some(&args.kernel));
    let writer = report::Writer::new(args.out.clone(), "native", profile_name());
    match writer.write(&records, &meta) {
        Ok(path) => {
            println!("\nwrote {}", path.display());
            println!(
                "       {}.csv",
                path.display().to_string().trim_end_matches(".json")
            );
            println!("       {}", path.with_extension("meta.json").display());
        }
        Err(e) => {
            eprintln!(
                "error: could not write results to {}: {e}",
                args.out.display()
            );
            std::process::exit(1);
        }
    }
}

fn profile_name() -> &'static str {
    if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    }
}

async fn run(args: &cli::Args) -> Vec<Record> {
    let mut records = Vec::new();
    let boot_cfg = workloads::boot::BootCfg {
        kernel: args.kernel.clone(),
        memory_mib: args.memory_mib,
        warmup: args.warmup_or(1) as usize,
        samples: args.samples_or(10),
        timeout: args.timeout,
        prompt: "~ #".to_string(),
    };

    if args.wants("switch.") {
        let t = Instant::now();
        let (rec, observed) = workloads::switch::one_way_ns(
            args.warmup_or(200),
            args.samples_or(100),
            args.switch_iters,
        )
        .await;
        println!(
            "  switch.one_way_ns    [{:>8.2?}] {}",
            t.elapsed(),
            summary(&rec)
        );
        // The fixture performs one switch before its loop, so the expected
        // scheduler count is the requested iteration count plus one.
        let expected = args.switch_iters + 1;
        let seen = observed.unwrap_or(0);
        println!(
            "  switch: {} switches observed, {} expected -> {}",
            seen,
            expected,
            if seen == expected { "OK" } else { "MISMATCH" }
        );
        records.push(rec.derive("switch.round_trip_ns", "ns", 2.0));
        records.push(rec.correctness(expected, seen));
    }

    if args.wants("boot.") {
        let t = Instant::now();
        let compile = workloads::boot::compile_ns(&boot_cfg, args.samples_or(5));
        println!(
            "  boot.compile_ns      [{:>8.2?}] {}",
            t.elapsed(),
            summary(&compile)
        );
        records.push(compile);

        let t = Instant::now();
        let stages = workloads::boot::boot_stages(&boot_cfg).await;
        println!("  boot.*               [{:>8.2?}]", t.elapsed());
        for r in &stages {
            println!("    {:<26} {}", r.name, summary(r));
        }
        records.extend(stages);
    }

    if args.wants("mem.") {
        let t = Instant::now();
        let mem = workloads::boot::memory(&boot_cfg).await;
        println!("  mem.*                [{:>8.2?}]", t.elapsed());
        for r in &mem {
            println!("    {:<26} {}", r.name, summary(r));
        }
        records.extend(mem);
    }

    // Workloads this tree cannot measure: always recorded (so the output shows
    // the gap), filtered only when the caller asked for specific names.
    for r in workloads::unavailable::records() {
        if args.only.is_empty() || args.wants(&r.name) {
            records.push(r);
        }
    }

    records
}

fn summary(rec: &Record) -> String {
    match &rec.outcome {
        report::Outcome::Failed(e) => format!("ERROR: {e}"),
        report::Outcome::Samples(s) => {
            let st = stats::stats(s);
            format!(
                "n={} median={:.0} p95={:.0} min={:.0} max={:.0} {}",
                st["n"],
                st["median"].as_f64().unwrap_or(f64::NAN),
                st["p95"].as_f64().unwrap_or(f64::NAN),
                st["min"].as_f64().unwrap_or(f64::NAN),
                st["max"].as_f64().unwrap_or(f64::NAN),
                rec.unit
            )
        }
    }
}

fn print_list(args: &cli::Args) {
    println!("workloads (kernel: {})\n", args.kernel.display());
    for line in [
        (
            "switch.one_way_ns",
            "ns",
            "one wasm_switch_to: park caller, resume the other task",
            "runnable",
        ),
        (
            "switch.round_trip_ns",
            "ns",
            "2 x one_way: park -> run next -> resume prev",
            "runnable",
        ),
        (
            "boot.compile_ns",
            "ns",
            "engine build + wasm compile, no instance",
            "runnable",
        ),
        (
            "boot.setup_ns",
            "ns",
            "Kernel::boot(): store, memory, imports, instantiation",
            "runnable",
        ),
        (
            "boot.first_console_byte_ns",
            "ns",
            "boot start -> first console byte",
            "runnable",
        ),
        (
            "boot.prompt_ns",
            "ns",
            "boot start -> shell prompt '~ #'",
            "runnable",
        ),
        (
            "mem.steady_kib",
            "KiB",
            "process RSS at the shell prompt",
            "runnable",
        ),
        (
            "mem.peak_kib",
            "KiB",
            "process peak RSS (VmHWM) at the shell prompt",
            "runnable",
        ),
        (
            "boot.memory_ns",
            "ns",
            "memory phase of boot",
            "error: not separable",
        ),
        (
            "boot.instantiate_ns",
            "ns",
            "instantiation phase of boot",
            "error: not separable",
        ),
        ("boot.start_ns", "ns", "guest entry", "error: no hook"),
        (
            "boot.exit_ns",
            "ns",
            "stop -> exit",
            "error: run() consumes the handle",
        ),
        (
            "switch.ring_{4,8,16}_ns",
            "ns",
            "per-switch cost vs ring size",
            "error: no K-task fixture",
        ),
        (
            "switch.scale_slope",
            "ns/task",
            "slope of the ring series",
            "error: needs ring series",
        ),
        (
            "fork.ns/exit.ns/wait.ns/churn.per_sec",
            "-",
            "fork/exit/wait",
            "error: no fork fixture",
        ),
        (
            "syscall.*",
            "ns",
            "individual WASI imports",
            "error: no syscall fixture",
        ),
        (
            "cpu.{loop,sha256,memcpy}_ns",
            "ns",
            "CPU-bound guest programs",
            "error: no fixture",
        ),
        (
            "mem.guest_pages",
            "pages",
            "guest linear memory pages",
            "error: no accessor",
        ),
    ] {
        println!("  {:<40} {:<8} {:<48} {}", line.0, line.1, line.2, line.3);
    }
}
