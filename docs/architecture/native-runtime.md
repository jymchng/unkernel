# Native runtime: a Rust crate for Unkernel

Status: implemented in `rust/unkernel-wasmer` (crate version `0.1.0`). Built
against `wasmer =7.5.0` with feature `experimental-async`; the crate declares
`rust-version = "1.85"`. Sections below that were written as a design are
annotated in §11 "Implementation status (as built)"; gate evidence lives in
`docs/architecture/wasmer-async-feasibility.md`.

This document specifies `unkernel-runtime`, a native Rust host for the Unkernel
guest. It is a *re-implementation*, not a port: the JS runtime
(`js/core/kernel.ts`, `js/core/wasi.ts`, `js/core/instance.ts`) is the reference
for observable behaviour, and where the JS design is forced by JS/Wasm-JS API
limits (JSPI, `WebAssembly.promising`, guessing memory sharing, throwing import
stubs) the Rust design deliberately diverges. Every divergence is called out in
§9.

`docs/architecture/import-compatibility.md` does not exist in this tree; the
import surface it was meant to describe is reconstructed from the sources in
§3 and tabulated in §8.

---

## 1. Scope

In scope, v1:

* Loading and validating a module (`unkernel.wasm`, the memory-lowered wasm32
  variant: `env.memory` `initial` 170 pages, `maximum` 65536, 56 imports,
  12380 exports).
* Allocating the kernel's memory, placing an initrd, instantiating, booting via
  `_start` (fresh) or `kw_resume` (restore), and reporting the exit result.
* A complete, exact import registry: `unkernel`, `wasi_snapshot_preview1`,
  `env`, and the device modules — resolved by exact `(module, name)` with **no
  dummy stubs** (§5.3).
* The scheduler: guest task switching through `wasm_switch_to` /
  `ret_from_fork` / `wasm_stack_drop`, driven by Wasmer async host functions
  rather than JSPI (§5.4).
* Channels in, events out (§5.5, §5.6), single `Store` state ownership (§5.7).
* Exit semantics, including first-exit-wins and the 253/254/255 codes (§5.8).
* Snapshot and restore (§5.9).

Explicitly out of scope for v1 (each returns `RuntimeError::Unsupported`):

* **SMP / `cpus > 1`.** Wasmer `Store` is `!Send` and a Wasmer `Memory` is
  store-local, so the JS strategy — one instance per thread over one shared
  `WebAssembly.Memory` with `Atomics.or` on `wasm_host_irqs` (`kernel.ts:503`)
  — has no Wasmer equivalent. A UP kernel ignores the CPU count anyway
  (`kernel.ts:213-215`), and the shipped bundle is a UP kernel.
* Browser delivery, JIT tiers other than singlepass/cranelift, and the
  worker/JSPI transport (`instance.ts:46`) are JS-runtime concerns.
* GPU / virtio-gpu, sound, vsock, kws hm and 9p device hosts. Their imports are
  *declared* in the registry as `Feature::Devices` entries that fail resolution
  when the module actually imports them, which is the correct failure mode: see
  §5.3.

## 2. Ground truth: what the guest requires

Facts derived from source, with citations. These are the constraints the crate
must satisfy, not preferences.

| Fact | Source |
| --- | --- |
| The kernel is **one instance on one thread**; each kernel task runs on its own Wasm stack. | `js/core/kernel.ts:5-12` |
| Two module shapes: wasm64 `vmlinux` and the same module lowered to a 32-bit memory and table (`vmlinux32.wasm`); the page and bundle use the lowered one. | `kernel.ts:5-7`, `kernel.ts:139` |
| Imported memory type (`memory64`, `shared`) is **not** visible through the JS API, so JS guesses from the module and retries instantiation once with `shared` flipped, then once with `memory64` flipped. | `kernel.ts:1224-1244` |
| Memory is allocated fixed-size: `initial == maximum`, because the kernel sizes RAM from it once at boot. | `kernel.ts:1160-1163` |
| `memoryMiB` default 2048; `memoryFallbackMiB` is an ordered list of smaller sizes to retry; a fallback below `initrd + 40 MiB` is not attempted. | `kernel.ts:137-144`, `kernel.ts:1174-1181` |
| Boot stages, in order: `memory`, `instantiate`, `start`, `exit` (`BootStage`); the JS loader adds `download`, `compile`, `worker` ahead of them. | `kernel.ts:124`, `instance.ts:44-49` |
| Entry export is `_start` fresh, `kw_resume` on restore. | `kernel.ts:1285` |
| `ret_from_fork(prev, next)` is a *promising* export used to start a new task on a fresh stack. | `kernel.ts:374`, `kernel.ts:1278` |
| An initrd is written at `floor((memSize - initrdLen)/4096)*4096`, and boot is refused early if that leaves the kernel less than 32 MiB past `_end`. | `kernel.ts:1268-1277` |
| Globals read back from exports: `wasm_host_irqs` (**an address**, not a value), `linux_banner` (address), `_end` (address). | `kernel.ts:1261-1263` |
| Host IRQ bits are OR-ed into the word at `wasm_host_irqs`, atomically when memory is shared. | `kernel.ts:498-505` |
| IRQ bit allocations: 1 console, 2 net, 4 sync, 5 input, 6 vsock, 7 shm. | `kernel.ts:51-63` |
| `wasm_switch_to(prev, next, isNew, prevDead)` is the context switch; it *parks* `prev` (a pending resume slot) unless `prevDead`, and when `isNew` it drops the parked stack and starts `next` through `ret_from_fork`. | `kernel.ts:1086-1102` |
| `wasm_stack_drop(task)` forgets a task whose stack will never run again. | `kernel.ts:1079-1081` |
| `wasm_switch_to`, `poll_oneoff`, `sched_yield` and `proc_exit` are the suspending imports; the WASI three suspend only when they would block, otherwise return synchronously. | `wasi.ts:16-19` |
| JS installs a throwing stub for every import the host did not provide, and records the name in `missing`. | `kernel.ts:1133-1140` |
| First exit wins; console is flushed at exit and further guest output is dropped. | `kernel.ts:427-440` |
| Exit kinds: `halt`, `panic`, `trap`, `fatal`, `stopped`. Trap → code 254, fatal → code 255, panic → whatever `proc_exit` passed (253 is `EXIT_PANIC`), stop → code 0 / kind `stopped` by default. | `kernel.ts:92-98`, `kernel.ts:697`, `kernel.ts:747`, `kernel.ts:758`, `wasi.ts:54`, `wasi.ts:335-343` |
| A trap unwinds like a real trap except `STACK_DROPPED`, which is a dropped stack unwinding normally. | `kernel.ts:1146-1148` |
| `proc_exit(code)` parks the kernel forever: nothing may run after it. | `wasi.ts:531-534` |
| WASI preview 1 subset: `args_sizes_get`, `args_get`, `clock_time_get`, `random_get`, `fd_write`, `fd_read`, `fd_close`, `fd_filestat_get`, `fd_prestat_get`, `fd_prestat_dir_name`, `path_open`, `poll_oneoff`, `sched_yield`, `proc_exit`; console is fds 1 and 2, console input is fd 0, the initramfs is a preopen named `"initrd"`. | `wasi.ts:3-14`, `wasi.ts:346-537` |
| Command line is `["vmlinux", cmdline]`. | `kernel.ts:1217-1220` |
| Host-side `unkernel` imports include `wasm_cpu_count`, `wasm_cpu_start`, `wasm_dump_stacktrace`, `wasm_host_irqs`, `wasm_idle`, `wasm_init_flag`, `wasm_init_memory_flag`, `wasm_snapshot_point`, `wasm_stack_drop`, `wasm_switch_to`, and the `wasm_driver_*` net/shm/console family. | `kernel.ts:1061-1130` |
| Console output goes to one ring shared by all CPUs; when the host owns it, output is batched and flushed (`flushOutput`, `consoleFlush`). | `kernel.ts:33`, `kernel.ts:228-235`, `kernel.ts:427-431` |
| Scheduler counters are `switches`, `idles`, `yields`. | `kernel.ts:126-130`, `kernel.ts:443` |
| A snapshot carries memory bytes, the `memory64` flag, and CPU state; a disk changed since the snapshot is rejected before boot. | `kernel.ts:1190-1211` |

## 3. Import surface

Three kinds of module contribute to the single `WebAssembly.Imports` object in
JS (`kernel.ts:1061-1130`): the kernel host itself, `WasiHost`
(`wasi.ts:346-537`), and the device hosts, merged with `Object.assign`
(`kernel.ts:1119-1123`). The resulting module set is:

| Module | Provider | Notes |
| --- | --- | --- |
| `env` | crate | `memory` only in the lowered variant; possibly table/globals |
| `unkernel` | crate | scheduler, clocks, randomness, console, IRQ, drivers |
| `wasi_snapshot_preview1` | crate | the 14-function subset in §2 |
| `unkernel` (device entries) | optional features | sound, vsock, shm, virtio, 9p, gl — merged **into `unkernel`**, not into separate modules (`kernel.ts:1119-1123`) |

The crate mirrors this as one provider per module (§6.3), not one flat
namespace, so a name collision cannot be silently resolved by merge order the
way `Object.assign` can.

## 4. Crate layout

Single crate, one optional internal module tree. No proc-macro crate: the import
table is a plain `const` slice plus a coverage test (§8.2), which is cheaper to
maintain than generated code and keeps `cargo expand` out of the debugging loop.

```
rust/unkernel-runtime/
  Cargo.toml
  README.md
  src/
    lib.rs              # public re-exports, crate docs, feature matrix
    config.rs           # KernelConfig, MemoryConfig, ModuleSource, Initrd
    error.rs            # RuntimeError, LinkError, MissingImport, TrapKind
    event.rs            # KernelEvent, BootStage, MemoryStage, ConsoleChunk
    exit.rs             # ExitKind, ExitResult, Stop, ExitCell
    input.rs            # Input, InputEvent
    irq.rs              # Irq bit constants, IrqSink
    kernel.rs           # Kernel (owns the Store), KernelBuilder, boot/wait
    scheduler.rs        # TaskSet, park/resume, switch accounting, idle
    memory.rs           # MemoryPlan, allocation, initrd placement, peek/poke
    state.rs            # KernelState: the Store's data (§5.7)
    store.rs            # Store< KernelState > construction, host services
    registry.rs         # ImportRegistry, ImportProvider, Binding, resolve()
    imports/
      mod.rs            # `pub(crate) fn install(&mut ImportRegistry)`
      kernel.rs         # module "unkernel"
      wasi.rs           # module "wasi_snapshot_preview1"
      env.rs            # module "env": memory, table, globals
      devices.rs        # feature-gated device modules
      table.rs          # const IMPORTS: &[ImportSpec] (name + type + feature)
    console.rs          # output batching, ring replay, stderr tail for panics
    snapshot.rs         # KernelSnapshot, save/restore, compatibility checks
    wasi.rs             # WasiHost: preopens, args, fd table
  tests/
    imports_complete.rs # every import the bundle declares must resolve
    boot.rs             # boot an initrd to a login prompt, assert output
    exit.rs             # halt/panic/trap/stop matrix
    scheduler.rs        # fork/yield/park under a synthetic guest
    memory.rs           # initrd placement, 32 MiB guard, fallbacks
  benches/
    switch.rs           # cost of a parked switch vs a ready-returning switch
  examples/
    boot_initrd.rs
    console.rs
```

`Cargo.toml` sketch:

```
[features]
default   = ["std", "wasi"]
std       = ["dep:thiserror", "dep:parking_lot"]
wasi      = []
snapshot  = []          # KernelSnapshot; off by default, needs a stable layout
devices   = []          # device import modules; off by default -> link error
smp       = []          # reserved; enabling it is a compile_error! in v1

[dependencies]
wasmer = { version = "7.5", features = ["experimental-async"] }
wasmer-types = "7.5"
tokio = { version = "1", features = ["sync"], optional = true }
futures-util = "0.3"
```

No `tokio` runtime in the default feature set: the scheduler needs channels and
`block_on`, not a reactor. `tokio`.{sync} is used only for `Notify`/bounded
channel where they measurably beat the `futures` equivalents; the public API is
runtime-agnostic (§6.6).

## 5. Design

### 5.1 Loading and validation

`ModuleSource` is either bytes, a path, or a pre-parsed `wasmer::Module`
(the analogue of the JS bundle entry, `kernel.ts:133`). Loading is
`Module::from_binary`, never `from_file` at call sites, so the embedder can hand
in a `&[u8]` from any transport.

Validation happens **before** the memory is allocated, and is strictly more
informative than the JS path:

1. Find the `env.memory` import and read its `MemoryType` from the module.
   This gives `minimum`, `maximum`, `memory64` and `shared` exactly, so the
   guess-and-retry loop of `kernel.ts:1224-1244` disappears. If the module
   imports no `env.memory` (a module that defines its own memory), the crate
   defines it instead and the plan is derived from the module's declared limits.
2. Read every import into `ImportReport` and call
   `ImportRegistry::coverage(&module)`. Any `(module, name)` with no binding
   becomes `MissingImport`; **all** of them are collected and returned at once,
   never one per attempt.
3. Classify the module as `ModuleShape::Memory64` or `Memory32Lowered` from
   `module.imports()`, and record it on the `Kernel` for the snapshot
   compatibility check (a snapshot carries the shape it was taken from,
   `kernel.ts:1206`).

A module that fails step 2 fails with `RuntimeError::Link` and the list of
missing names. That is the whole "no dummy stubs" rule applied at the earliest
possible point (§5.3).

### 5.2 Memory plan and initrd

`MemoryPlan` is computed from config and the module's import type:

* `requested` pages = `memory_mib * 64` (64 KiB pages).
* `maximum` = `requested`, i.e. fixed size. This is not an optimisation; the
  guest reads RAM size once at boot and never grows the memory
  (`kernel.ts:1160-1163`). Declaring `maximum == requested` also means the
  embedder's address-space reservation equals the RAM size.
* The plan must satisfy the import: `minimum >= 170` for the bundle, and
  `requested <= maximum` from the module (65536 pages / 4 GiB for the lowered
  variant). A request below the import minimum is clamped **up** to the
  minimum and logged; a request above the import maximum is
  `RuntimeError::Memory`.
* Fallbacks: try `requested`, then each `memory_fallback_mib` in order. Skip a
  fallback that cannot leave `initrd_len + 40 MiB`, mirroring
  `kernel.ts:1179`, but report every failure in the `Memory` stage event rather
  than only the last error.
* `initrd` is placed at `floor((mem_size - initrd_len) / 4096) * 4096`, and the
  placement is refused if that start is less than 32 MiB past `_end`
  (`kernel.ts:1268-1277`). `_end` is read from the exports after instantiation,
  so the size check splits in two: a pre-instantiation estimate from the
  module's `minimum` (which can reject an obviously impossible initrd before
  2 GiB is allocated) and the authoritative post-instantiation check.
* The initrd is also exposed to the guest as the WASI preopen `"initrd"`
  (`wasi.ts:13`), so `MemoryPlan` records its `(offset, len)` and `WasiHost`
  serves `path_open` from that region only — no host filesystem is reachable in
  v1.

### 5.3 The import registry: exact, and no stubs

JS fills every unresolved import with a function that throws
(`kernel.ts:1133-1140`). That is the right call for a browser runtime that must
boot a *newer* module than it knows about, and the wrong call for a native
runtime: a throwing stub converts a link error into a guest trap at an
unpredictable later moment, inside a critical section, with a stack the host has
to unwind. The Rust crate refuses to instantiate instead.

```rust
pub(crate) enum Binding {
    Sync(wasmer::Function),
    Async(wasmer::Function),     // may suspend (§5.4)
    Memory(wasmer::Memory),
    Table(wasmer::Table),
    Global(wasmer::Global),
}

pub(crate) struct ImportSpec {
    /// Owning wasm module, e.g. "unkernel".
    pub module: &'static str,
    pub name: &'static str,
    /// Rendered Wasm signature, checked against the module's declaration.
    pub ty: &'static str,
    /// Whether this import can suspend the guest.
    pub suspend: bool,
    /// Feature gate; a gated-out import is a link error, not a stub.
    pub feature: Feature,
}

pub struct ImportRegistry { /* providers + const table */ }

impl ImportRegistry {
    pub fn standard() -> Self;                       // env + unkernel + wasi
    pub fn with(&mut self, p: Box<dyn ImportProvider>) -> &mut Self;
    pub fn coverage(&self, module: &wasmer::Module) -> ImportReport;
    pub(crate) fn resolve(
        &self,
        store: &mut wasmer::Store,
        state: FunctionEnv<KernelState>,
        module: &wasmer::Module,
    ) -> Result<wasmer::Imports, LinkError>;
}
```

Rules:

1. Resolution is exact-string, case-sensitive, per module. No wildcards, no
   prefix matching, no merge order.
2. The signature in `IMPORTS` is checked against the module's declared
   signature during `coverage`. A name that exists with a different signature is
   reported as `MissingImport { reason: Signature }`, not bound and left to trap
   on call.
3. A `Feature`-gated import that the module actually needs and that is not
   compiled in is a link error naming the feature to enable
   (`LinkError { missing: [..], hint: "enable feature `devices`" }`).
4. `env.memory`, `env.__indirect_function_table`, and any imported globals are
   resolved from the crate's own allocation, never from the embedder.
5. `ImportReport` is public so an embedder can *ask* "will this module link?"
   without building a memory plan: useful for a `unkernel check` subcommand.

### 5.4 Scheduler: no JSPI, no stack switching

The JS runtime leans on JSPI: `wasm_switch_to` is a `WebAssembly.Suspending`
function that returns a promise which resolves when someone switches *back* to
the task it parked (`kernel.ts:1086-1112`). The suspending call is what parks
the guest on its own stack; the JS engine does the stack juggling.

Rust has no JSPI. Wasmer 7.5's `experimental-async` supplies the equivalent
primitive for this workload: an import can be an `async` host function, and a
`call_async` to a guest export is suspended when the guest reaches that import.
The important structural fact is that **Unkernel never needs a host-side
continuation stack**: the kernel already multiplexes its own task stacks in
guest memory (`park.c`, `kw_stack_*`; `kernel.ts:1077-1081`), and
`ret_from_fork` is how a task is given a fresh one. So the host only needs to
*suspend and later resume a single guest call chain*, which is exactly what a
Wasmer async host function does. No `asyncify`, no fiber, no
`ucontext`-style switch.

Design:

* Every import whose Wasm signature is declared `suspend: true` in `IMPORTS`
  is registered with an async, env-carrying host function (`wasmer::Function`'s
  `*_async*_with_env` constructor — confirm the exact name against 7.5's
  `wasmer::Function` API before implementing). That is exactly the
  set JS wraps in `WebAssembly.Suspending`: `unkernel.wasm_switch_to`
  (`kernel.ts:1087`), `unkernel.wasm_snapshot_point` (`kernel.ts:1083`), and the
  WASI trio `poll_oneoff` (`wasi.ts:486`), `sched_yield` (`wasi.ts:525`),
  `proc_exit` (`wasi.ts:531`). Note that `wasm_idle` is *not* in this set: it is
  not an import at all. Idleness is the kernel's `poll_oneoff` clock
  subscription, and the host's `wake()` resolves the pending idle promise
  (`kernel.ts:336`, `kernel.ts:1054-1058`).
* The fast path returns a ready future. `sched_yield` that has nothing to do,
  `poll_oneoff` with a ready fd, `wasm_switch_to` when `prev` is dead or the
  kernel has already exited — all return immediately. Cost is one extra boxed
  future poll per call, not a thread park. `benches/switch.rs` exists to keep
  that overhead honest.
* All guest entry points that can reach a suspending import must be driven with
  `call_async`: `_start`, `kw_resume`, and `ret_from_fork`. There is no sync
  variant of `Kernel::boot`; the blocking API is `boot_blocking`, a thin
  `block_on` over `boot_async`, documented as "must not be called from inside a
  runtime that also needs to progress". This is the concrete consequence of
  Wasmer's rule that an async-linking instance can only be entered
  asynchronously, and it is why the crate's primary API is `async`.
* `TaskSet` owns the park table (`kernel.ts:1093`, `resumers`):
  `HashMap<TaskId, oneshot::Sender<TaskId>>`. `wasm_switch_to(prev, next, …)`
  installs a sender for `prev` unless `prev_dead`, and if `next` is already
  parked it takes its sender and completes it with `prev` — a handoff that
  resumes the other task's future directly, with no polling loop.
* `isNew` ⇒ drop the parked entry for `next` and schedule
  `ret_from_fork(prev, next)` as a *new* async task on the executor, exactly as
  the JS uses `queueMicrotask` (`kernel.ts:1094-1100`). The new task is tracked
  in the same `TaskSet` so an exit can cancel every live call.
* An exit or stop resolves **all** parked tasks with a sentinel and drops every
  receiver: `wasm_switch_to` returning "the kernel is gone" is what makes the
  remaining call chains unwind without a trap (`kernel.ts:1088`,
  `wasi.ts:532-534` `proc_exit` parks forever).
* `wasm_stack_drop(task)` removes the entry; a later switch to it is a fatal
  ("switch to unknown task"), matching `kernel.ts:1104-1105`.
* Idleness is `poll_oneoff`: the host waits on the input channel and the clock
  with an optional deadline, increments `stats.idles`, and returns. It replaces
  `Atomics.waitAsync` on the IRQ word (`kernel.ts:30`): in a native runtime the
  wake is a channel send (the analogue of `wake()` at `kernel.ts:1054-1058`),
  not a memory notification.
* Only one guest call chain is on the stack at a time, so guest-visible state
  stays consistent; this is what lets §5.7 keep `&mut KernelState` honest.

Not attempted in v1: cooperative preemption of a guest that never yields. The
JS runtime has the same limit (it only regains control at a suspending import),
and Wasmer's fuel/epoch interruption is an orthogonal safety net that the
embedder can enable through `Store` configuration without changing this design.

### 5.5 Channels

Two directions, both bounded, both typed:

* **Host → kernel** (`Input`): `InputEvent::{Bytes, Resize, Close}`. A cloneable
  `Input` handle is what an embedder's UI thread or a stdin pump talks to. Bytes
  land in the console input ring that `fd_read(0)` drains
  (`wasi.ts:8`); `Resize` updates what `wasm_driver_console_size`
  (`kernel.ts:1069`) reports; `Close` makes `fd_read` see EOF and is the
  cleanest way to make an idle guest exit. A full channel applies backpressure
  to the sender and is never dropped silently.
* **Kernel → host** (`EventStream`, §5.6): the single ordered stream of
  `KernelEvent`. Console output is coalesced into `ConsoleChunk` up to
  `config.output_chunk_bytes` (default 64 KiB) or `flush_interval` (default
  none), reproducing the batching role of `flushOutput`/`consoleFlush`
  (`kernel.ts:235`, `kernel.ts:427-431`) without its ring-buffer fairness
  problem: a slow embedder fills the channel and gets `KernelEvent::Dropped` on
  overflow of the *diagnostic* stream only, never of console output.
* **Cancellation**: `KernelHandle::stop` and `Drop` on the `Kernel` send a
  `HostRequest::Stop`, which the idle/wait paths observe. `Drop` must not block
  on the guest; it cancels the driver future and joins the executor thread with
  a bounded grace period, then reports `ExitKind::Stopped`.

`Input` is a wrapper over `futures::channel::mpsc::Sender` in the default
build (bounded, `Send + Sync`, no runtime) and over `tokio::sync::mpsc` when
feature `tokio` is on. The public type is the same either way.

### 5.6 Events

One enum, one stream, ordered. Ordering matters: the exit event must be the
last thing an observer sees, after all console output and the `exit` stage.

```rust
pub enum KernelEvent {
    Stage(BootStage),
    Output(ConsoleChunk),      // guest console bytes, fds 1 and 2 merged in order
    Log(LogLine),              // host diagnostics: the [host] lines
    Exit(ExitResult),
    Trap(TrapInfo),            // guest trap detail before the Exit that follows
    Warning(Warning),
}
```

* `Stage` fires at `memory`, `instantiate`, `start`, `exit`, matching
  `BootStage` (`kernel.ts:124`). The JS loader's `download`/`compile`/`worker`
  stages have no native analogue and are not emitted; an embedder that wants
  them instruments its own loader.
* `MemoryStage` carries `mib`, `requested_mib`, `failures: Vec<String>` and
  `memory64` (`kernel.ts:117-122`), so a fallback is visible rather than implied.
* `Log` and `Output` are separated because JS separates them
  (`KernelConfig.write` vs `KernelConfig.log`, `kernel.ts:233-235`): console is
  guest bytes that may contain binary, log is host diagnostics that are always
  UTF-8.
* `Warning` covers the advisory cases the JS logs but continues past: a UP
  kernel ignoring `cpus`, a memory request clamped to the import minimum, a
  snapshot whose monotonic lag was absorbed (`kernel.ts:1048-1051`).
* `EventStream::next()` is async; `try_next()` exists for embedders driving
  their own poll loop. `EventStream` is `Send`.

### 5.7 Store and state ownership

One `wasmer::Store<KernelState>` per kernel. `KernelState` is the *only* store
data and holds everything a host function can touch:

```rust
pub struct KernelState {
    plan: MemoryPlan,
    memory: Option<wasmer::Memory>,   // set once instantiated
    exports: ExportHandles,           // cached typed handles, no string lookups
    irq_addr: u32,                    // wasm_host_irqs, an address (1261)
    kernel_end: u64,                  // _end
    banner: String,                   // linux_banner, for the fingerprint
    tasks: TaskSet,
    wasi: WasiHost,
    console: ConsoleSink,
    exit: ExitCell,
    stats: KernelStats,
    clock: Clock,
    output_chunk_bytes: usize,
}
```

Ownership rules, in priority order, because they are what makes this design
sound:

1. `Store` is single-threaded. `Kernel` owns it and is therefore `!Send`;
   everything an embedder shares lives in `KernelHandle`, which is
   `Clone + Send + Sync` and holds only channels and atomics.
2. Host functions receive `FunctionEnvMut<KernelState>`; they get
   `&mut KernelState` and `&mut Store` at once, and every accessor is written to
   need both in that order (`state.data_mut()` before `store`).
3. No host function may re-enter the guest. Any nested guest call
   (`ret_from_fork` is the only one) is *scheduled* onto the executor, never
   invoked inside a host function frame. This is the native equivalent of the
   JS `queueMicrotask` at `kernel.ts:1097`, and it is what keeps rule 2 from
   deadlocking on the store.
4. `KernelState` holds the `Memory` handle so host functions never index memory
   by an address without bounds checking; `memory.rs` exposes
   `read_u8/write_u8/read_u32/write_u32/cstr/bytes` returning `Result<_, Fault>`
   instead of the JS `u8()`/`dv()` views over a possibly-detached buffer
   (`kernel.ts:729-741`). A Wasm32 address that exceeds `size()` is a
   `Fault::OutOfBounds`, mapped to an `EINVAL`/`EFAULT` errno or a fatal
   depending on the import, never a Rust panic (a panic in a host function
   would poison the store).
5. Panics are caught at the import boundary (`catch_unwind` around every host
   function body in the generated table, or a `wasmer::Store` with
   `panic` → trap configured). `KernelState` is `UnwindSafe` by construction:
   no `&mut` aliasing across a host call, no `RefCell` borrowed across a
   suspend point.

### 5.8 Exit semantics

```rust
pub struct ExitResult {
    pub code: i32,
    pub reason: String,
    pub kind: ExitKind,
    pub error: Option<String>,
}

pub enum ExitKind { Halt, Panic, Trap, Fatal, Stopped }
```

Reproduced exactly from the JS:

* `proc_exit(253)` ⇒ `Panic`, reason `panic: <tail of stderr>` (`wasi.ts:337-339`,
  the last 4 KiB of fd 2, `kernel.ts:684-686`). Any other `proc_exit(code)` ⇒
  `Halt` with that code (`wasi.ts:340-342`).
* A guest trap ⇒ `Trap`, code 254, reason from the Wasm trap message
  (`kernel.ts:697`, `kernel.ts:1149`).
* A host-detected inconsistency (unknown task, missing export, impossible
  switch) ⇒ `Fatal`, code 255 (`kernel.ts:747`, `kernel.ts:1105`).
* `stop()` ⇒ `Stopped`, code 0, reason "stopped by the host"
  (`kernel.ts:758`).
* **First exit wins** (`kernel.ts:428`). Implemented as `ExitCell` — an
  `AtomicU8` state machine plus a `OnceLock<ExitResult>` — so a second exit from
  another task is a no-op rather than an overwrite, and `wait()` can be called
  from any thread.
* On exit: flush the console chunk, emit `Stage(Exit)`, then `Exit`, then close
  the event stream. Guest output after exit is dropped, mirroring
  `kernel.ts:429-431`.
* `exit` also resolves every parked task (§5.4) so no future leaks past the
  result.

### 5.9 Snapshot and restore (feature `snapshot`)

`KernelSnapshot` is the native counterpart of `KernelSnapshot` in the JS
(`kernel.ts:210`, `kernel.ts:1190-1211`):

```rust
pub struct KernelSnapshot {
    pub memory: Vec<u8>,
    pub memory64: bool,
    pub shape: ModuleShape,
    pub cmdline: String,
    pub banner: String,
    pub taken_at: SystemTime,
    pub clock: ClockState,     // monotonic + wall offset, see kernel.ts:1040-1051
    pub has_initrd: bool,
}
```

Restore: refuse if `shape`, `memory64`, `banner` or `has_initrd` disagree with
the module and config (the analogue of `snapshotCpuMismatch`,
`kernel.ts:1192-1196` and `snapshotDiskMismatch`); allocate memory at exactly
`memory.len()` because "the kernel sized RAM from this memory at boot" and there
are no fallbacks on restore (`kernel.ts:1206-1211`); copy the bytes in; call
`kw_resume` instead of `_start` (`kernel.ts:1285`). The monotonic/wall clock
split is carried over because the guest's wall clock must stay right across the
gap (`kernel.ts:1040-1051`).

`Kernel::snapshot()` is only valid once the `start` stage has fired and before
`Exit`, and only when the guest is not inside a suspending import — the
`wasm_snapshot_point` export (`kernel.ts:1126`) is the guest's cooperation
point for that, and the crate returns `RuntimeError::Unsupported` rather than
taking a torn snapshot.

### 5.10 WASI host

A direct reimplementation of `WasiHost` (`wasi.ts:346-537`) against a Rust
`WasiHost` struct in store state, with three changes:

1. Errors are `Result<u32, Fault>` internally and rendered to `errno` at the
   boundary, so a host bug cannot masquerade as `EIO` for the guest while being
   invisible to the embedder. A `Fault` also raises a `Log` event.
2. `poll_oneoff` subscribes to the `Input` channel and the clock
   (`wasi.ts:9`); with zero timeout it is a pure readiness query and returns
   synchronously. Multiple clock subscriptions are supported because it is
   nearly free once the wait is a real timer future.
3. `path_open` under the `"initrd"` preopen is served from the initrd region of
   linear memory; the JS version's `ROFS` behaviour for `CREATE|TRUNC`
   (`wasi.ts:470-472`) is preserved. There is no ambient filesystem.

### 5.11 Errors

One error enum, no `unwrap` in host functions, no panics across the FFI
boundary, and no `Box<dyn Error>` in the public result type (so `RuntimeError:
Clone + Send + Sync` and can be stored in `ExitResult`/events):

```rust
pub enum RuntimeError {
    Module(String),
    Link(LinkError),
    Instantiate(String),
    Memory { requested_mib: u32, failures: Vec<String> },
    InitrdTooBig { left: u64, need: u64 },
    MissingExport(&'static str),
    SnapshotMismatch(&'static str),
    Unsupported(&'static str),
    Trap { kind: TrapKind, message: String },
}
```

`MissingExport` is a boot-time error, not a stage event: the crate reads
`_start`/`kw_resume`, `ret_from_fork`, `wasm_host_irqs`, `_end` eagerly at
instantiation and fails fast (`kernel.ts:1255-1263`).

## 6. Public API skeleton

Signatures only; no bodies. `?` denotes fallible.

### 6.1 Crate root

```rust
// src/lib.rs
pub use config::{Initrd, KernelConfig, MemoryConfig, ModuleSource};
pub use error::{LinkError, MissingImport, RuntimeError, TrapKind};
pub use event::{BootStage, ConsoleChunk, KernelEvent, LogLine, MemoryStage, Warning};
pub use exit::{ExitKind, ExitResult, Stop};
pub use input::{Input, InputEvent};
pub use irq::Irq;
pub use kernel::{Kernel, KernelBuilder, KernelHandle, KernelStats};
#[cfg(feature = "snapshot")]
pub use snapshot::KernelSnapshot;

/// The guest shape this crate was compiled against.
pub const ABI_VERSION: u32 = 1;
```

### 6.2 Config

```rust
// src/config.rs
pub enum ModuleSource {
    Bytes(Vec<u8>),
    Path(std::path::PathBuf),
    Module(wasmer::Module),
}

pub struct MemoryConfig {
    /// Default 2048, as in the JS runtime (kernel.ts:137).
    pub mib: u32,
    /// Tried in order when `mib` cannot be allocated. Default empty.
    pub fallback_mib: Vec<u32>,
    /// `None` = take it from the module's `env.memory` import type.
    pub memory64: Option<bool>,
    /// `None` = take it from the import type. `true` + a non-shared module is
    /// an error in v1 (no SMP, §1).
    pub shared: Option<bool>,
}

pub struct Initrd {
    pub bytes: Vec<u8>,
    /// Exposed to the guest as the WASI preopen with this name.
    /// Default "initrd" (wasi.ts:13).
    pub preopen: String,
}

pub struct KernelConfig {
    pub module: ModuleSource,
    pub memory: MemoryConfig,
    /// Default: the module's bundled one, else "" (kernel.ts:139).
    pub cmdline: Option<String>,
    /// Default: the module's bundled initramfs (kernel.ts:141).
    pub initrd: Option<Initrd>,
    /// Console output chunking. Default 64 KiB.
    pub output_chunk_bytes: usize,
    /// Bounded capacity of the event channel. Default 1024.
    pub event_capacity: usize,
    /// Bounded capacity of the input channel. Default 64.
    pub input_capacity: usize,
    /// Raise a warning instead of failing when `cpus > 1` is requested.
    pub allow_ignored_cpus: bool,
    /// CPUs requested. Anything but 1 is Unsupported in v1.
    pub cpus: u32,
    #[cfg(feature = "snapshot")]
    pub restore: Option<KernelSnapshot>,
}

impl Default for KernelConfig { /* ... */ }
```

### 6.3 Building, booting, waiting

```rust
// src/kernel.rs
impl Kernel {
    pub fn builder(config: KernelConfig) -> KernelBuilder;
}

pub struct KernelBuilder { /* ... */ }

impl KernelBuilder {
    /// Replace the standard registry (env + unkernel + wasi).
    pub fn with_registry(self, registry: ImportRegistry) -> Self;
    /// Supply a device/import provider (§5.3 rule 3).
    pub fn with_provider(self, provider: Box<dyn ImportProvider>) -> Self;
    /// Sandbox tuning: memory limits, fuel, interruption.
    pub fn with_store_setup(self, f: impl Fn(&mut wasmer::Store) + Send + 'static) -> Self;

    /// Validate, plan memory, instantiate, place the initrd, and start.
    /// Returns as soon as the kernel is running; the exit result comes from
    /// `Kernel::wait`.
    pub async fn boot(self) -> Result<Kernel, RuntimeError>;
    /// Convenience for embedders without an async context.
    pub fn boot_blocking(self) -> Result<Kernel, RuntimeError>;
    /// "Will this module link?" — no memory is allocated.
    pub fn check(&self) -> Result<ImportReport, LinkError>;
}

impl Kernel {
    pub fn handle(&self) -> KernelHandle;
    pub fn stats(&self) -> KernelStats;
    pub fn stage(&self) -> BootStage;
    pub fn result(&self) -> Option<&ExitResult>;
    /// Wasm32 pages actually allocated.
    pub fn memory_pages(&self) -> u32;
    pub fn fingerprint(&self) -> &str;            // linux_banner (kernel.ts:1262)

    /// Resolve when the kernel exits. Idempotent; also `&self`-callable via
    /// `KernelHandle::wait`.
    pub async fn wait(self) -> ExitResult;
    pub fn wait_blocking(self) -> ExitResult;

    /// Cooperative shutdown: sets the pending exit and wakes idle tasks.
    pub fn stop(&self, stop: Stop);

    #[cfg(feature = "snapshot")]
    pub fn snapshot(&self) -> Result<KernelSnapshot, RuntimeError>;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KernelStats {
    pub switches: u64,
    pub idles: u64,
    pub yields: u64,
}

#[derive(Debug, Clone, Default)]
pub struct Stop {
    pub code: Option<i32>,
    pub reason: Option<String>,
}
```

`KernelHandle` is the only cross-thread surface:

```rust
#[derive(Clone)]
pub struct KernelHandle { /* Arc<Inner>: input tx, event-free counters, exit cell */ }

impl KernelHandle {
    pub fn input(&self) -> Input;
    pub fn raise(&self, irq: Irq);
    pub fn stop(&self, stop: Stop);
    pub fn stats(&self) -> KernelStats;
    pub fn exited(&self) -> Option<ExitResult>;
    pub async fn wait(&self) -> ExitResult;
}
```

`Kernel` is `!Send` (it owns the `Store`); `KernelHandle` is `Send + Sync`.
Getting this wrong is the single easiest way to make the crate unsound, so both
are documented and asserted with a `static_assertions` test.

### 6.4 Events and input

```rust
// src/event.rs
pub enum BootStage {
    Memory(MemoryStage),
    Instantiate,
    Start,
    Exit(ExitResult),
}

pub struct MemoryStage {
    pub mib: u32,
    pub requested_mib: u32,
    pub failures: Vec<String>,
    pub memory64: bool,
}

pub struct ConsoleChunk {
    pub fd: ConsoleFd,        // Stdout | Stderr (merged in order on the wire)
    pub bytes: Vec<u8>,
}

pub struct LogLine(pub String);
pub struct Warning(pub String);

pub enum KernelEvent {
    Stage(BootStage),
    Output(ConsoleChunk),
    Log(LogLine),
    Exit(ExitResult),
    Trap(TrapKind),
    Warning(Warning),
}

pub struct EventStream { /* bounded receiver + coalescing buffer */ }

impl EventStream {
    pub async fn next(&mut self) -> Option<KernelEvent>;
    pub fn try_next(&mut self) -> Option<KernelEvent>;
    /// Stop coalescing and hand over whatever is buffered.
    pub fn flush(&mut self) -> Option<ConsoleChunk>;
}

// src/input.rs
pub enum InputEvent {
    Bytes(Vec<u8>),
    Resize { cols: u16, rows: u16 },
    Close,
}

#[derive(Clone)]
pub struct Input { /* bounded sender, Send + Sync */ }

impl Input {
    pub fn send(&self, ev: InputEvent) -> Result<(), InputClosed>;
    pub fn send_bytes(&self, b: &[u8]) -> Result<(), InputClosed>;
    pub fn resize(&self, cols: u16, rows: u16) -> Result<(), InputClosed>;
    pub fn close(&self) -> Result<(), InputClosed>;
}
```

### 6.5 IRQ

```rust
// src/irq.rs
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Irq(pub u32);

impl Irq {
    pub const CONSOLE: Irq = Irq(1);   // kernel.ts:51
    pub const NET: Irq = Irq(2);       // kernel.ts:52
    pub const SYNC: Irq = Irq(4);      // kernel.ts:57
    pub const INPUT: Irq = Irq(5);     // kernel.ts:60
    pub const VSOCK: Irq = Irq(6);     // kernel.ts:62
    pub const SHM: Irq = Irq(7);       // kernel.ts:63
    pub const fn bits(self) -> u32;
}
```

### 6.6 Import registry surface

```rust
// src/registry.rs
pub enum Feature { Core, Wasi, Devices, Snapshot }

pub struct MissingImport {
    pub module: &'static str,
    pub name: &'static str,
    pub reason: MissingReason,     // Unbound | Signature | FeatureDisabled(Feature)
    pub expected: &'static str,    // rendered signature
}

pub struct LinkError {
    pub missing: Vec<MissingImport>,
    pub hint: Option<&'static str>,
}

pub struct ImportReport {
    pub resolved: usize,
    pub total: usize,
    pub missing: Vec<MissingImport>,
}

impl ImportReport {
    pub fn is_complete(&self) -> bool;
}

pub trait ImportProvider: Send + Sync {
    fn module(&self) -> &'static str;
    /// Discover this provider's entries for `coverage`/`resolve`.
    fn specs(&self) -> &'static [ImportSpec];
}
```

### 6.7 State, for embedders that need a look inside

`KernelState` is opaque — no public constructor, no public mutable field — with
a small read-only surface so diagnostics do not force an embedder to fork the
crate:

```rust
impl KernelState {
    pub fn memory_bytes(&self) -> u64;
    pub fn max_pages(&self) -> u32;
    pub fn kernel_end(&self) -> u64;
    pub fn initrd_range(&self) -> Option<Range<u64>>;
    pub fn cstr(&self, addr: u64, max: usize) -> Result<String, Fault>;
    pub fn read(&self, addr: u64, len: usize) -> Result<&[u8], Fault>;
}
```

## 7. Invariants

The crate is correct when all of these hold. Each is testable, and each maps to
a test file in §4.

1. No dummy stubs exist anywhere. Every entry in `IMPORTS` has a binding, and a
   module import with no binding produces `LinkError` before instantiation.
2. The number of imports the bundle declares equals the number the registry
   resolves (56 today).
3. Memory is allocated with `maximum == initial`, and the guest is told the
   truth about its own RAM size by construction.
4. Every guest pointer is bounds-checked; no host function can panic on guest
   input.
5. First exit wins, and no future outlives the exit.
6. `Stage` events are emitted in the order memory → instantiate → start → exit,
   and `Exit` is the last event on the stream.
7. `Kernel: !Send`, `KernelHandle: Send + Sync`.
8. A restored kernel runs `kw_resume`, never `_start`.

## 8. Import compatibility

### 8.1 Table

`docs/architecture/import-compatibility.md` records the same surface, per import, with a native-status column; the table below
is the authoritative one for this crate and is derived from §2. `suspend`
mirrors the JS `WebAssembly.Suspending` wrapper; `feature` gates it.

| Module | Name | Suspend | Feature | Reference |
| --- | --- | --- | --- | --- |
| `env` | `memory` | – | core | `kernel.ts:1225-1231` |
| `env` | `__indirect_function_table` | – | core | lowered module |
| `wasi_snapshot_preview1` | `args_sizes_get`, `args_get` | no | wasi | `wasi.ts:350` |
| `wasi_snapshot_preview1` | `clock_time_get`, `random_get` | no | wasi | `wasi.ts:6` |
| `wasi_snapshot_preview1` | `fd_write`, `fd_read`, `fd_close` | no | wasi | `wasi.ts:7`, `wasi.ts:12` |
| `wasi_snapshot_preview1` | `fd_filestat_get` | no | wasi | `wasi.ts:12` |
| `wasi_snapshot_preview1` | `fd_prestat_get`, `fd_prestat_dir_name`, `path_open` | no | wasi | `wasi.ts:12-13` |
| `wasi_snapshot_preview1` | `poll_oneoff` | **yes** | wasi | `wasi.ts:9`, `wasi.ts:16` |
| `wasi_snapshot_preview1` | `sched_yield` | **yes** | wasi | `wasi.ts:9`, `wasi.ts:16` |
| `wasi_snapshot_preview1` | `proc_exit` | **yes** | wasi | `wasi.ts:10`, `wasi.ts:531` |
| `unkernel` | `wasm_switch_to` | **yes** | core | `kernel.ts:1087` |
| `unkernel` | `wasm_snapshot_point` | **yes** | snapshot | `kernel.ts:1083` |
| `unkernel` | `wasm_stack_drop` | no | core | `kernel.ts:1079` |
| `unkernel` | `wasm_cpu_count`, `wasm_cpu_start` | no | core | `kernel.ts:1075-1076` |
| `unkernel` | `wasm_init_flag`, `wasm_init_memory_flag` | no | core | `kernel.ts:1071-1075` |
| `unkernel` | `wasm_host_irqs` | no | core | `kernel.ts:1261` |
| `unkernel` | `wasm_dump_stacktrace` | no | core | `kernel.ts:1063` |
| `unkernel` | `wasm_driver_console_size` | no | core | `kernel.ts:1069` |
| `unkernel` | `wasm_driver_net_*`, `wasm_driver_shm_init` | no | devices | `kernel.ts:1061-1130` |
| `unkernel` (sound, vsock, shm, virtio, 9p, gl entries) | per-device | no | devices | `kernel.ts:1119-1123` |

### 8.2 Coverage test

`tests/imports_complete.rs` loads the bundled module, runs
`ImportRegistry::coverage`, and asserts `report.missing.is_empty()` and
`report.total == 56`. It is the guard that makes "no dummy stubs" safe: the day
the guest grows an import, the test fails with the name and signature instead of
the runtime trapping at 3 a.m.

## 9. Divergences from the JS runtime, and why

| JS behaviour | Rust behaviour | Why |
| --- | --- | --- |
| Guesses `shared`/`memory64` and retries instantiation up to twice (`kernel.ts:1224-1244`) | Reads the `env.memory` import type and fails once, precisely | Wasmer exposes the import type; the retry is a Web API limitation, not a design |
| Throwing stub for each unresolved import (`kernel.ts:1133-1140`) | `LinkError` listing every unresolved import before instantiation | A native runtime can and should refuse; a stub defers the failure into a random guest trap |
| JSPI `WebAssembly.Suspending` for switch/idle/exit | Wasmer async host functions + `call_async` entry | No JSPI outside a JS engine; the guest already owns its task stacks, so no host continuation stack is needed |
| Renders WASI errors straight to `errno` | `Result<_, Fault>` internally, `errno` at the boundary, plus a `Log` event | Host bugs should be visible to the embedder, not silently `EIO` to the guest |
| One shared `WebAssembly.Memory` across per-thread instances | One store, one memory, `cpus` must be 1 | Wasmer `Store` is `!Send` and memories are store-local |
| Console through a shared ring across CPUs | Console through the event channel with chunking | Only one CPU in v1; ordering is guaranteed by the single store |
| `performance.now()`-based boot timing | `KernelStats` counters + `Stage` timestamps on events | No global clock in scope; the embedder stamps if it wants wall times |
| Blocking `Atomics.waitAsync` for idle | Await on the input/IRQ channel | The wake is a message, not a memory notification |

## 10. Open questions

1. **SMP.** Nothing in Wasmer 7.5 supports a shared guest memory across
   threads. If SMP matters for the native target, the options are (a) one
   process per CPU behind a Unix socket, or (b) revisit when Wasmer grows
   threads support. Deferred, and gated behind the disabled `smp` feature.
2. **Preemption.** Fuel or epoch interruption would let the host bound a guest
   that never yields. It is embedder-configurable through `with_store_setup`,
   but a default policy needs a measurement of what it costs on a boot.
3. **`ImportSpec.ty` as a string.** Comparing rendered signatures is simple and
   debuggable but can drift from `wasmer_types::FunctionType`. A follow-up
   should build `FunctionType` constants and render only for display.
4. **Snapshot durability.** The JS snapshot is an in-memory structure; a file
   format with a version and a guest-build hash is needed before this is useful
   outside a test.
5. **`wasm_dump_stacktrace`.** In JS it captures a JS `Error().stack`
   (`kernel.ts:1064`), which is meaningful because the guest ran on JS frames.
   Natively the useful analogue is a Wasmer backtrace of the suspended call
   chain; the format the kernel expects in the buffer is not yet specified.

---

## 11. Implementation status (as built)

This section is the ledger between the design above and the code in
`rust/unkernel-wasmer/`. It does not restate the design; it says, for each
promise, whether the crate keeps it. Evidence for the gate itself (and the
experiments behind it) is in `docs/architecture/wasmer-async-feasibility.md`.

### 11.1 What is built

| Design area | Status in the crate | Where |
| --- | --- | --- |
| §5.1 Loading and validation | built: modules are built, and `verify` walks the module's import list, reporting anything unresolved. There are no stubs. | `src/runtime/imports.rs` |
| §5.2 Memory plan | built: guest memory is created from `memory_mib` (default 2048, matching the JS runtime) and every access is bounds-checked against the *current* size. | `src/runtime/config.rs`, `src/memory/guest_memory.rs` |
| §5.3 Import registry, exact | built: 56 functions registered — 43 `unkernel` (task switching, stack destruction, console geometry, the `wasm_driver_*` device families, `kw_host_jit_*`) and 13 `wasi_snapshot_preview1` — plus `env.memory`. The shipped bundle imports 55 of them: `unkernel.wasm_stack_drop` is registered but not imported by the single-CPU kernel (`runtime::imports::EXTRA_PROVIDED`, pinned by `tests/import_registry.rs`). | `src/runtime/imports.rs`, `src/imports/` |
| §5.4 Scheduler, no JSPI | built as designed: one retained future per guest task, polled by a single-threaded driver; `wasm_switch_to` suspends and resumes without any stack-switching code of our own. | `src/scheduler/mod.rs` |
| §5.6 Events | built: the guest's switch becomes a `Switch` event carrying `next`, `is_new`, `previous_dead` and `wake`; the driver consumes it before polling. | `src/scheduler/events.rs` |
| §5.7 Store and state ownership | built: one `HostState` shared through `Arc` rather than `FunctionEnv` (the module doc gives the reason). | `src/host/mod.rs` |
| §5.8 Exit semantics | built: `ExitKind` classifies the guest's outcome (`Halt`, `Panic`, and the trap case), and the CLI returns the guest's exit code. | `src/error.rs`, `src/runtime/kernel.rs` |
| §5.10 WASI host | built: three suspending functions (`poll_oneoff`, `sched_yield`, `proc_exit`) in the async module; the other ten in the synchronous module. | `src/imports/wasi.rs`, `src/imports/wasi_sync.rs` |
| §5.11 Errors | built: a single `RuntimeError` with a `Result` alias, including an `invariant` constructor used by the scheduler for its own self-checks. | `src/error.rs` |

### 11.2 What is deferred

| Item | Why it is not built |
| --- | --- |
| `wasm_cpu_count`, `wasm_cpu_start` | SMP path (patch `0037`); the crate is single-threaded by design. |
| `wasm_init_flag` | Declared in patch `0016`, never registered; the module the crate boots does not import it. |
| `fd_prestat_dir_name` | The initrd open path only needs `fd_prestat_get` and `path_open`. |
| Snapshot and restore, beyond the no-op | `wasm_snapshot_point` returns `0` ("nothing to commit"), reproducing the JS host's answer when no snapshot was requested. There is **no** `snapshot` cargo feature in `Cargo.toml`, so §5.9 above is design only. |
| Real device behaviour (`fb`, `net`, `sound`, `vsock`, `block`, `shm`, `jit`) | Registered and deterministic, but inert or pass-through — e.g. `wasm_driver_fb_init` returns `-ENODEV`. A definite answer is what the kernel needs; hardware emulation is out of scope. |
| Multi-threaded driving | Every test runs `#[tokio::test(flavor = "current_thread")]`; nothing pins the scheduler's behaviour under a multi-threaded runtime. |

### 11.3 What was added that the design did not foresee

* A **CLI** with two subcommands, `run` (boot a module, with `--memory`,
  `--cpus`, `--append`, `--initrd`, `--interactive`, `--quiet`, `--size`,
  `--input`, `--timeout`) and `inspect` (validate a module and print its
  import/export surface, memory type and bundled boot metadata). The design was
  written as a library only.
* **Scheduler counters** — `switches`, `yields`, `max_live_tasks` — exposed
  through the shared state and printed after a run. They exist so the stress
  experiment and a user's run are measured by the same path.
* **A WAT fixture harness** with a `trace` import, which is what makes the
  three-task gate and the 100 000-switch experiment possible without a kernel
  build (`rust/unkernel-wasmer/tests/harness/mod.rs`).

### 11.4 Where to look for the evidence

`docs/architecture/wasmer-async-feasibility.md` §3–§6 report the four
experiments (three suspended tasks, 100 000 switches, task destruction, real
kernel boot), §7 lists findings with the file each one rests on, and §8 lists
what stays deferred. The boot experiments skip, loudly, when
`vendor/build/bundle/unkernel.wasm` is absent — so a green `cargo test` in a
tree without a bundle is not evidence that the kernel boots.
