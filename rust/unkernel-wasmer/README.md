# unkernel-wasmer

Native Rust backend for the Unkernel Linux WebAssembly kernel, built on
[Wasmer](https://wasmer.io) 7.5 with the experimental async API.

Unkernel is a real Linux kernel (its own `arch/wasm` port) compiled to
WebAssembly. The JavaScript runtime in `js/` executes it in a browser or Node;
this crate executes the same module on the host CPU with a native engine. It is
not a reimplementation of the kernel — it is the other end of the same host
interface.

```console
$ cargo run --release -- run ../../vendor/build/bundle/unkernel.wasm --memory 2048
```

## Why async

The kernel schedules its own tasks. Whenever Linux picks another task it calls
the host import `wasm_switch_to`, which means the host must be able to suspend
one wasm call stack and resume another. This crate gets that from Wasmer's
async host imports: an import returns a future, the runtime keeps one future per
guest task, and a switch is a `poll` of the other future. There is no JSPI, no
stack copying, and no thread per task.

The whole async surface is three `wasi_snapshot_preview1` functions —
`poll_oneoff`, `sched_yield`, `proc_exit`. Everything else is synchronous.

See `docs/architecture/wasmer-async-feasibility.md` for the gate experiments and
`docs/architecture/native-runtime.md` for the design.

## Status

Version `0.1.0`. What works, and what does not, is enumerated in
`docs/architecture/wasmer-async-feasibility.md` §8. In short:

* cooperative task switching, task destruction and long switch runs are tested
  with WAT fixtures that need no kernel build;
* booting the real kernel is tested but *skipped* unless a bundle exists at
  `vendor/build/bundle/unkernel.wasm` (or `js/unkernel.wasm`);
* SMP (`wasm_cpu_count`, `wasm_cpu_start`), `wasm_init_flag` and
  `fd_prestat_dir_name` are not implemented;
* snapshotting is a no-op (`wasm_snapshot_point` answers "nothing to commit"),
  and there is no `snapshot` cargo feature.

## Layout

```
src/
  lib.rs              crate docs
  main.rs             CLI (`run`, `inspect`)
  runtime/            engine, module loading, import registry, kernel lifecycle, config
  scheduler/          the cooperative scheduler: driver loop, task state machine, switch events
  imports/            host functions: unkernel.rs (switching), wasi.rs (async), wasi_sync.rs, devices.rs
  host/               HostState shared by every import
  services/           clocks, console, file-descriptor table
  memory/             bounds-checked access to guest linear memory
tests/
  task_switching.rs   three independently suspended guest tasks (feasibility gate)
  stress.rs           100 000 guest switches
  task_cancellation.rs destroying a suspended task, 200 iterations
  kernel_boot.rs      the real kernel bundle (skips if absent)
  harness/            WAT fixture builder with a `trace` import
```

## CLI

`run` boots a module:

| Flag | Meaning |
| --- | --- |
| `<KERNEL>` | module path, default `unkernel.wasm` |
| `--initrd <PATH>` | initrd to expose to the guest |
| `--memory <MIB>` | guest RAM, default 2048 |
| `--cpus <N>` | CPU count reported to the guest, default 1 |
| `--append <CMDLINE>` | kernel command line override |
| `--interactive` | attach the terminal to the guest console |
| `--quiet` | do not mirror guest output to stdout |
| `--size <COLSxROWS>` | console window size |
| `--input <TEXT>` | type text into the guest console |
| `--timeout <SECONDS>` | stop the guest after this long |

`inspect <KERNEL>` validates a module and prints its import/export surface,
its memory type and its bundled boot metadata — useful when answering "why does
this module not instantiate?". Instantiation is strict: `verify` walks the
module's import list and reports anything the registry does not provide. There
are no stubs, so an unimplemented import fails loudly at load time rather than
trapping mid-boot.

## Building and testing

```sh
cargo build
cargo test --test task_switching     # three suspended tasks
cargo test --test stress --release   # 100 000 switches
cargo test --test task_cancellation  # 200 destroy cycles
cargo test --test kernel_boot -- --nocapture   # needs the bundle, else SKIP
```

The boot tests look for `../../vendor/build/bundle/unkernel.wasm` and
`../../js/unkernel.wasm`; without one they print
`SKIP: kernel bundle not found` and pass. Build the bundle from the repository
root before trusting a green run of `kernel_boot`.

## Reading the code

* `src/scheduler/mod.rs` starts with the "why this shape" note; the driver loop,
  the switch event and the reclamation path are all in that file.
* `src/host/mod.rs` explains why state is shared through `HostState` rather than
  Wasmer's `FunctionEnv`.
* `src/imports/wasi.rs` is short on purpose: if a function needs the async API,
  it belongs there, and nowhere else.

## Licence

MIT. See `LICENSE` at the repository root.
