# Native-runtime benchmarks (`rust/unkernel-wasmer`)

Custom benchmark harness for the Rust/Wasmer runtime. It implements the
workloads of [`docs/benchmarks/benchmark-plan.md`](../../docs/benchmarks/benchmark-plan.md)
and writes `unkernel-bench/v1` results into [`results/`](results/).

The harness is **not** cargo's libtest bench harness. `Cargo.toml` declares a
plain `[[bin]]` target (`unkernel-bench`) whose source is
`benches/native/harness.rs`, so the driver is an ordinary binary with its own
`fn main` that lives entirely inside `benches/`. Everything runs on stable Rust
— no `cargo bench`, no `#[bench]`, no nightly.

## Run

```bash
# from the repository root
./scripts/bench/run.sh                       # full run, writes results/
./scripts/bench/run.sh --quick                # 1 sample per workload (smoke test)
./scripts/bench/run.sh --only switch          # just the switch workloads
./scripts/bench/run.sh --samples 20 --warmup 5

# or directly
cd rust/unkernel-wasmer
cargo run --release --bin unkernel-bench -- --help
cargo run --release --bin unkernel-bench -- list    # workload catalogue
```

The kernel bundle defaults to `vendor/build/bundle/unkernel.wasm` and can be
overridden with `--kernel <path>` or `$UNKERNEL_KERNEL`. Build the bundle first if
`vendor/` is empty — the boot/memory workloads have no meaning without it.

Results land in `benches/results/`:

```text
<utc>__<profile>__<subject>.json       raw samples + stats (one file per run)
<utc>__<profile>__<subject>.csv        flat summary
<utc>__<profile>__<subject>.meta.json  machine + software + artifact metadata
latest.json -> <most recent>.json
```

Compare two runs with `./scripts/bench/compare.sh a.json b.json`.

## What each number means

Every record carries a `unit`; timings are wall-clock nanoseconds
(`Instant::elapsed`).

### Runnable here

| Metric | Unit | Measured region |
| --- | --- | --- |
| `switch.one_way_ns` | ns | One `unkernel.wasm_switch_to`: the caller parks, the other task of a two-task ring resumes and later switches back. One sample = one full `Scheduler::run()` of `inner_iters_per_sample` switches; the value is `elapsed / switches`. Fixture module compilation is outside the timed region. |
| `switch.round_trip_ns` | ns | Derived: `2 x switch.one_way_ns`, i.e. park → run next → resume previous, one full round trip of the two-task ring. |
| `boot.compile_ns` | ns | `build_engine()` + `module::load()` on the real bundle: engine construction plus Wasm→machine-code compilation. No instantiation, no guest execution. |
| `boot.setup_ns` | ns | `Kernel::boot()` only: store, guest memory, import object, instantiation. Excludes compilation of the `switch` fixture and excludes guest execution. |
| `boot.first_console_byte_ns` | ns | Start of `Kernel::boot()` until the first byte shows up in the buffered guest console. Lower bound: the console is polled every 1 ms. |
| `boot.prompt_ns` | ns | Start of `Kernel::boot()` until the guest prints the shell prompt `~ #` (ANSI escapes stripped). This is "time to usable shell": setup + guest execution up to user space. |
| `mem.steady_kib` | KiB | `VmRSS` of the harness process while the guest sits at the prompt (`/proc/self/status`). Process-wide, so it includes the harness itself. |
| `mem.peak_kib` | KiB | `VmHWM` (high-water mark) of the harness process at the prompt. Process-wide, includes the harness. |

`boot.compile_ns` uses the same engine builder `Kernel::boot()` uses
(`runtime::build_engine()`, not `build_engine_optimized()`), so the two are
comparable. It runs before the boot series, though, so it also absorbs cold
page-cache effects on the 11 MB bundle — compare it with `boot.setup_ns` only
with that in mind (in the committed run, `compile_ns` median is *larger* than
`setup_ns` median for exactly this reason).

Sample counts follow the bench plan where they are affordable: `switch.*` uses
N = 100 samples of `--switch-iters` (default 20 000) switches after 200 warmup
switches; boot/memory use `--samples` (default 10) with one warmup boot. Every
record states its own `warmup_iters`, `inner_iters_per_sample` and `params`, so
a run is always self-describing. `--samples` / `--warmup` override both.

### Recorded as `error`, with the reason

These are in the plan but cannot be measured in this tree. They are written to
the results file with an `error` string — never with a made-up number — so a
reader sees the gap instead of a hole.

| Metric | Why it cannot run |
| --- | --- |
| `boot.memory_ns`, `boot.instantiate_ns` | `Kernel::boot()` performs store/memory/imports/instantiation in one call and returns only afterwards; there is no stage hook. `boot.setup_ns` covers the whole region, `boot.compile_ns` isolates compilation. |
| `boot.start_ns` | The runtime does not timestamp the guest entry point; `boot.prompt_ns` covers setup plus guest execution to the prompt. |
| `boot.exit_ns` | `Kernel::run(self)` consumes the kernel handle, so no stop can be requested while the guest runs. |
| `switch.ring_{4,8,16}_ns`, `switch.scale_slope` | `Scheduler::new` accepts exactly two entry points (`start`, `ret_from_fork`) and no import creates an extra task, so only a two-task ring is constructible. |
| `fork.ns`, `exit.ns`, `wait.ns`, `churn.per_sec` | No fork fixture: there is no purpose-built guest that forks, and the runtime exposes no per-fork timestamp. |
| `syscall.*` | The WASI imports are driven by the guest's own user space; no fixture issues a single syscall in a loop. |
| `cpu.{loop,sha256,memcpy}_ns` | No CPU-bound guest fixture (hot loop / SHA-256 / memcpy) in this tree. |
| `mem.guest_pages` | The runtime returns the wasmer `Memory` but exposes no page-count accessor through the async store. |

If a workload is added later, delete its entry from
`benches/native/workloads/unavailable.rs` and implement it next to the others —
the results schema does not change.

## Layout

```text
benches/
├── native/
│   ├── harness.rs            entry point (the `unkernel-bench` bin target)
│   ├── cli.rs                argument parsing
│   ├── fixtures.rs           WAT fixture accessors
│   ├── fixtures/ping_pong.wat two-task switch fixture (verbatim from tests/stress.rs)
│   ├── meta.rs               machine/software/artifact metadata (+ SHA-256)
│   ├── report.rs             records, JSON/CSV/`.meta.json` writers, timestamps
│   ├── stats.rs              nearest-rank percentiles, mean, stddev
│   └── workloads/
│       ├── switch.rs         §2.2 task-switch latency
│       ├── boot.rs           §2.1 boot stages, §2.6 memory
│       └── unavailable.rs    workloads that cannot run, with reasons
└── results/                  output (committed for reference runs)
```

`harness.rs` includes `tests/harness/mod.rs` with `#[path]` so the synthetic
`switch.*` workload drives exactly the same production `Scheduler` wiring the
integration tests use. `tests/` is only read, never modified.

## Methodology notes

* Warmup iterations are run and discarded before sampling; their count is
  reported per record.
* Every sample is kept in the JSON (`samples`, untrimmed) next to the summary
  (`n`, `min`, `median`, `p95`, `p99`, `max`, `mean`, `stddev`); percentiles use
  the nearest-rank method.
* Standard deviation is the sample standard deviation (n−1); it is 0 for n = 1.
* `switch.*` records a `correctness_check` (`expected` vs `observed` scheduler
  switch count) so a timing that measured the wrong thing is visible.
* Machine state is recorded in `meta` (CPU model, cores, RAM, governor, cgroup
  CPU quota, load average at start, `contended`). `meta.contended` is set by
  rule: the 1-minute load average at run start exceeded half of the logical
  cores. Runs on a busy machine are still real numbers, but the flag and
  `loadavg_at_start` say so — check it before comparing two runs.
