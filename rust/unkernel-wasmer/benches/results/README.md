# Benchmark results

Output of `./scripts/bench/run.sh` (or `cargo run --release --bin unkernel-bench`).
One run writes four sibling files:

| File | Contents |
| --- | --- |
| `<utc>__<profile>__<subject>.json` | `unkernel-bench/v1`: every record with its raw, untrimmed `samples`, the `stats` block, `params`, `unit`, `warmup_iters`, `inner_iters_per_sample`, plus `meta`. |
| `<utc>__<profile>__<subject>.csv` | Flat one-line-per-metric summary (`name,unit,n,min,median,p95,p99,max,mean,stddev,error`) for spreadsheets. |
| `<utc>__<profile>__<subject>.meta.json` | `unkernel-bench-meta/v1`: machine, software, artifact SHA-256, build. |
| `latest.json` | Symlink to the most recent `.json`. |

Fields a reader should check before trusting a comparison:

* `meta.artifact.sha256` / `meta.artifact.bytes` — which kernel bundle was used.
* `meta.artifact.present` — `false` means the boot/memory workloads recorded an
  `error` instead of a number.
* `meta.contended` and `meta.machine.loadavg_at_start` — the machine's state.
  `contended` is `true` when the 1-minute load average at run start exceeded
  half of the logical core count.
* `meta.software.rustc`, `meta.software.wasmer` — the exact toolchain.
* Per record: `warmup_iters`, `inner_iters_per_sample`, `params`, and the raw
  `samples` (never trimmed; `stats` summarises them with nearest-rank
  percentiles).

Records with an `error` field are workloads that could not run; the string says
exactly what is missing. They never carry a numeric value.

Use `./scripts/bench/compare.sh a.json b.json` to diff two runs.
