# Benchmark plan — native Rust/Wasmer runtime (`rust/unkernel-wasmer`)

Status: **plan**. The crate (`rust/unkernel-wasmer`) does not exist in this tree
yet and the kernel artifact is **not present** (`vendor/` is absent). This
document specifies the workloads, methodology, output format, and the exact
commands for the native-vs-baseline comparison to run *once the artifact
exists*. **No numbers are recorded here. A benchmark result file is created only
by running the benchmark; nothing in this plan may be filled in from estimate,
memory, or extrapolation.**

## 1. Purpose and what is compared

We want to answer, with reproducible evidence:

1. Does the native Wasmer runtime reproduce the JS host's behaviour
   (`js/core/kernel.ts`, `js/core/wasi.ts`) at comparable-or-better
   performance and lower memory?
2. Where does the cost go — boot, scheduling, fork/exit, syscalls, guest CPU,
   memory?

Two subjects:

- **Subject N — native**: `rust/unkernel-wasmer` (Wasmer engine, async host
  imports reproducing the `wasm_switch_to` / `ret_from_fork` suspend-resume
  ABI).
- **Subject J — baseline (JS/Node)**: `js/cli.ts` + `js/core/kernel.ts`
  running under Node with JSPI.

**Subject J is BLOCKED in the current environment** — see Section 7. It is
documented here so the comparison is complete, not so it can be faked.

## 2. Workloads

Each workload is a named scenario with a fixed setup, a measured region, and a
declared unit. Every workload must be runnable against Subject N now (with
WAT fixtures where the kernel is absent) and against Subject N with the real
artifact once available.

### 2.1 Boot stages

Measure the four boot stages the host already names
(`js/core/kernel.ts:124` — `"memory" | "instantiate" | "start" | "exit"`):

| Metric | Measured region | Unit |
| --- | --- | --- |
| `boot.memory_ns` | allocate initial memory / apply tunables until memory is ready | ns |
| `boot.instantiate_ns` | `Module::new` + `Instance::new` (imports resolved) | ns |
| `boot.start_ns` | from `start` entry to kernel's first idle/prompt | ns |
| `boot.exit_ns` | from shutdown request to `exit` stage reached | ns |
| `boot.total_ns` | process spawn to exit stage | ns |

Assertion for correctness alongside timing: the stages fire **in order** and
each fires exactly once (see the testing plan's `integration_boot.rs`).

### 2.2 Task-switch latency

Measure the cost of one `wasm_switch_to` round trip — park `prev`, run `next`,
resume `prev` — which is the single hottest primitive in the runtime.

- **`switch.one_way_ns`**: park→run-next.
- **`switch.round_trip_ns`**: park→run-next→resume-prev (a two-task ring).
- **`switch.ring_{2,4,8,16}_ns`**: per-switch cost as the parked-task ring
  grows, to expose any O(tasks) behaviour in the resumer store
  (`js/core/kernel.ts:339` `resumers: Map<bigint, _>`).
- **`switch.scale_slope`**: derived (ns per task in the ring) — reported, not
  asserted.

Guest: the WAT `a.wat`/`b.wat` ring fixture (see testing plan §8.1), looping
inside the guest. The measured region must be **inside the guest loop**, timed
by the host clock around a single `run_until_idle`, with the loop count known,
so per-switch cost = elapsed / switches. `stats.switches` is read to confirm the
denominator.

### 2.3 Fork / exit / wait

- **`fork.ns`**: one `ret_from_fork` new-task creation through the child's first
  instruction (the `isNew=1` path, `js/core/kernel.ts` ~L1096).
- **`exit.ns`**: child reaching exit until its stack is dropped and the parent is
  resumed.
- **`wait.ns`**: parent blocked in wait until reaped.
- **`churn.per_sec`**: N fork→exit cycles per second (reported as a rate; N
  fixed, e.g. 10_000, and the denominator is `stats` tasks retired).

Guest: `fork.wat` ring fixture (testing plan §8.2); with the artifact, the
real shell forking.

### 2.4 Representative syscalls (`imports/wasi.rs`)

One metric per syscall the kernel actually uses (the set fixed by
`js/core/wasi.ts`), each a round trip guest→host→guest with a fixed payload:

| Syscall | Payload | Unit |
| --- | --- | --- |
| `syscall.fd_write` | write 4 KiB to an in-memory capture fd | ns/call |
| `syscall.fd_read` | read 4 KiB from a preloaded buffer | ns/call |
| `syscall.clock_time_get` | monotonic read | ns/call |
| `syscall.random_get` | 32-byte fill (seeded PRNG, so it is comparable) | ns/call |
| `syscall.poll_oneoff` | zero-timeout poll, stdin readable (the case `test/wasi-node.ts` guards) | ns/call |
| `syscall.sched_yield` | cooperative yield | ns/call |
| `syscall.args_get` / `environ_get` | one-shot, reported once | ns |
| `syscall.path_open`+`fd_close` | open/close a small file on a temp fs | ns/pair |

Reported per-call latency **and** throughput (calls/s) so both the fixed cost
and the amortised cost are visible.

### 2.5 CPU-bound guest work

Guest code with no host calls, to isolate raw wasm execution (engine overhead,
JIT vs interpreter if Wasmer is configured both ways):

- **`cpu.{loop,sha256,memcpy}_ns`**: a fixed guest program (a hot loop; a
  SHA-256 over N bytes; a memcpy of N bytes) — report ns and bytes/s.
- Compare Wasmer's backends (Singlepass, Cranelift, LLVM if enabled) as
  **separate rows**, each labelled with the backend — never averaged together.

Guest: `test/wasi/*.c`-style fixtures or dedicated `cpu.wat`; with the artifact,
a guest binary doing the same work.

### 2.6 Memory

- **`mem.boot_peak_kib`**: peak RSS at boot.
- **`mem.steady_kib`**: RSS at the idle prompt.
- **`mem.per_task_kib`**: RSS delta per additional parked task (ring of 1..16) —
  the native port must not keep a whole kernel copy per suspended task.
- **`mem.after_churn_kib`**: RSS after 10k fork/exit cycles minus steady —
  leak probe (asserted ≤ bound in tests; **reported**, with the raw series, in
  the benchmark).
- **`mem.guest_pages`**: guest linear memory pages at boot and at exit.

RSS is sampled from the OS (`/proc/self/status` VmHWM/VmRSS on Linux, or the
Wasmer/tokio allocator counters if available) — the exact source is recorded in
the metadata so a reader can reproduce it.

## 3. Methodology

### 3.1 Warmup

Every workload runs a warmup phase that is **discarded**: engine creation,
module compile, and first-call costs are paid before measurement starts. Warmup
is defined per workload in the scenario table (e.g. 200 warmup switches for
2.2; one full boot for 2.1). The number of discarded warmup iterations is
recorded in the output metadata.

### 3.2 Sampling

- **Samples**: a fixed number per metric, default **N = 100** for micro
  workloads (2.2–2.4), **N = 20** for boot (2.1) and churn (2.3), **N = 10** for
  memory (2.6). Each sample is one independently timed run of the measured
  region — for micro workloads, a batch of K inner iterations per sample to get
  above timer granularity, with K recorded.
- **Ordering**: samples are interleaved when comparing backends or subjects
  (round-robin A,B,A,B…) so drift in machine state affects both equally.
- **Outlier policy**: **none removed.** Median/p95/p99/max are computed over the
  full sample set; a trimmed mean is *additionally* reported for context but
  never replaces the untrimmed statistics.

### 3.3 Reported statistics

For every metric emit: `n`, `min`, `median`, `p95`, `p99`, `max`, `mean`,
`stddev`, and the raw sample vector. Percentiles use the nearest-rank method on
the sorted samples; the method is named in the metadata so p95 is unambiguous.
**No single-number "score" is computed** — summaries that hide the tail are
forbidden, because this runtime's failure mode is a p99/p-max spike (a switch
that occasionally blocks).

### 3.4 Clean-machine rules

- Benchmarks run on an otherwise idle machine; a background load check
  (`/proc/loadavg`, recorded) must be near zero, else the run is marked
  `contended: true` and may be excluded from comparison.
- CPU frequency governor, turbo state, and container CPU quota (if any) are
  recorded; the WAT/guest and workload parameters are pinned.
- The **kernel artifact is pinned by SHA-256** in the metadata; two runs with
  different artifact hashes are not comparable and the harness refuses to
  diff them.
- `--release` only. A debug build's numbers are recorded as
  `profile: "debug"` and are never compared to release.

## 4. Output format and location

All raw results are written under:

```
rust/unkernel-wasmer/benches/results/
├── <utc-timestamp>__<profile>__<subject>.json     # raw, one file per run
├── <utc-timestamp>__<profile>__<subject>.csv      # same data, flat for spreadsheets
├── <utc-timestamp>__<profile>__<subject>.meta.json # machine + version metadata
└── latest.json -> <most recent>.json              # symlink for convenience
```

`<subject>` is `native` (always) or `js-baseline` (only when runnable — see §7).
`<profile>` is `release` (or `debug`).

### 4.1 JSON schema (raw)

```jsonc
{
  "schema": "unkernel-bench/v1",
  "run_id": "2026-01-01T00:00:00Z",
  "subject": "native",
  "profile": "release",
  "benchmarks": [
    {
      "name": "switch.round_trip_ns",
      "unit": "ns",
      "warmup_iters": 200,
      "inner_iters_per_sample": 1000,
      "params": { "ring": 2, "backend": "cranelift" },
      "samples": [ /* raw ns, one per sample, untrimmed */ ],
      "stats": {
        "n": 100, "min": 0, "median": 0, "p95": 0, "p99": 0,
        "max": 0, "mean": 0, "stddev": 0
      },
      "percentile_method": "nearest-rank",
      "correctness_check": { "stats_switches": 0, "expected": 0, "passed": true }
    }
  ],
  "meta": { /* see 4.2, echoed here too so a JSON file is self-contained */ }
}
```

The `samples` array and `stats` are both written: stats are a convenience, the
raw vector is the source of truth and lets a reviewer recompute any percentile.
`correctness_check` ties each timing to a check that the workload actually did
the work it claims (switch count matched, checksum matched) — a fast number that
did nothing is a failed benchmark.

### 4.2 Metadata (machine + version)

Collected by the harness and written to both `.meta.json` and the embedded
`meta`:

```jsonc
{
  "schema": "unkernel-bench-meta/v1",
  "timestamp_utc": "2026-01-01T00:00:00Z",
  "machine": {
    "cpu_model": "", "arch": "", "logical_cores": 0, "physical_cores": 0,
    "ram_kib": 0, "os": "", "kernel": "", "container": false,
    "cpu_quota_cores": null, "governor": "", "loadavg_at_start": [0,0,0]
  },
  "software": {
    "rustc": "", "cargo": "", "wasmer": "x.y.z", "backend_default": "cranelift",
    "node": ""            // filled for the js-baseline subject; "" for native
  },
  "artifact": {
    "path": "", "sha256": "", "bytes": 0,
    "present": false      // false => integration workloads SKIPPED, see §7
  },
  "build": { "profile": "release", "features": ["real-kernel"], "git_commit": "" },
  "contended": false
}
```

The artifact `sha256` is mandatory whenever `present: true`; a run with an
unhashed artifact is rejected by the writer.

### 4.3 CSV (flat)

One row per (benchmark, sample) is **not** emitted (too large); instead one row
per benchmark with the statistic columns, plus a `samples_csv` sidecar when
`--emit-raw` is passed. Columns: `name,unit,params_json,n,min,median,p95,p99,max,mean,stddev,correctness_passed,run_id`.

## 5. Scenario matrix (what runs where)

| Workload | Needs kernel artifact? | Runnable now? | Subject |
| --- | --- | --- | --- |
| 2.2 switch latency (WAT ring) | no | **yes** | native |
| 2.3 fork/exit/wait (WAT) | no | **yes** | native |
| 2.4 syscalls (WAT + real imports) | no | **yes** | native |
| 2.5 CPU-bound guest (WAT/.c) | no | **yes** | native |
| 2.6 memory (WAT) | no | **yes** | native |
| 2.1 boot stages | **yes** | **BLOCKED** | native |
| 2.3 fork/exit with real shell | **yes** | **BLOCKED** | native |
| all of the above on JS baseline | **yes** + Node ≥ 24 | **BLOCKED** | js-baseline |

Where a workload is runnable without the artifact, it must say so in the result
(`params.synthetic: true`) so a synthetic-fixture number is never mistaken for a
real-kernel number.

## 6. Anti-patterns this plan forbids

- **Inventing numbers.** No benchmark figure appears in any doc, comment, or PR
  description unless it was produced by a run whose `.json` is committed under
  `benches/results/` and whose `artifact.sha256` + `meta` are present.
- **Averages hiding the tail.** p99/max are always reported; a summary that
  quotes only the mean is rejected in review.
- **Cross-machine comparison.** Two runs are only compared if `meta.machine`
  matches on cpu_model/arch/cores/os and `meta.artifact.sha256` matches;
  otherwise the diff tool refuses and the operator reruns.
- **Trimming outliers away.** Allowed only as a clearly-labelled extra column,
  never as the primary statistic.
- **Benchmarking the debug build** and comparing it to release.
- **Timing a region that did no work** — every metric carries a
  `correctness_check`.

## 7. Baseline status — explicit BLOCKED statements

The JS/Node baseline (`js/cli.ts` + `js/core/kernel.ts`) **cannot be benchmarked
in this environment and is BLOCKED**. Two independent blockers, both must be
cleared before any `subject: "js-baseline"` row may be written:

1. **Kernel artifact absent.** `vendor/` is not in this repo; there is no
   `vmlinux*.wasm` to boot. Every js-baseline workload boots the real kernel,
   so none can run here. (The artifact is also required for Subject N's
   boot/fork/real-shell workloads — those native rows are likewise BLOCKED, as
   marked in §5, and must not be filled in.)
2. **Node ≥ 24 with JSPI.** The JS host relies on `WebAssembly.Suspending` /
   JSPI for `wasm_switch_to` (`js/core/kernel.ts` `wasm_switch_to`), which
   requires a Node with JSPI enabled. This container has **Node 25.9** (JSPI
   works), so this blocker is *currently satisfied* — but it is recorded as a
   precondition because the baseline is not runnable here for reason (1)
   regardless.

Therefore:

- `benches/results/*__js-baseline.*` **must not exist** until an environment has
  both the kernel artifact (with a recorded `sha256`) and Node ≥ 24. If such a
  file is ever committed, the run must be reproducible from its `meta`.
- The comparison table in any report carries a literal
  `JS baseline: BLOCKED (requires kernel artifact + Node >= 24)` note until
  both are cleared. No placeholder, estimated, or "roughly" js-baseline numbers
  may be written in their place.

## 8. Exact commands

```sh
# From rust/unkernel-wasmer/

# Synthetic (no artifact) benchmarks — runnable today
cargo bench --bench switch      -- --warmup 200 --samples 100
cargo bench --bench fork_exit   -- --warmup 100 --samples 20
cargo bench --bench syscalls    -- --warmup 200 --samples 100
cargo bench --bench cpu         -- --warmup 200 --samples 100 --backend cranelift
cargo bench --bench memory      -- --warmup 10  --samples 10

# Real-kernel boot/fork (BLOCKED here: no artifact). Requires the artifact:
UNKERNEL_KERNEL=/path/to/vmlinux.wasm \
  cargo bench --features real-kernel --bench boot -- --warmup 1 --samples 20

# Compare two native runs (refuses if machine or artifact sha differ)
cargo run --release --bin bench-diff -- \
  benches/results/A.json benches/results/B.json

# JS baseline (BLOCKED here). Only in an env with the artifact + Node>=24:
#   node js/cli.ts --bench ...   (see js/cli.ts for the flag surface)
```

Every `cargo bench` invocation writes the JSON/CSV/meta files described in §4
to `benches/results/`; the benchmark harness is the only writer, so there is no
manual step that could introduce an invented number.

## 9. Review checklist for a benchmark result PR

1. Does every `benchmarks[].samples` vector come from a committed run, with
   `meta` and `artifact.sha256` present (or `present:false` + `synthetic:true`)?
2. Are p95/p99/max present for every metric, or is a tail hidden?
3. Is any js-baseline row present? If so, was the artifact hash + Node version
   recorded and is the run reproducible? If not, the row must be removed and
   replaced with the BLOCKED note.
4. Do `correctness_check.passed` fields all read `true` (the workload did the
   work it timed)?
5. Were any numbers copied into prose without a corresponding `.json`? Reject.
6. Does `meta.machine` match every run being compared?
