# Testing strategy — native Rust/Wasmer runtime (`rust/unkernel-wasmer`)

Status: **plan**. The native crate does not exist in this tree yet
(`rust/` is absent); this document specifies what it must test, how, and with
which exact commands before those tests are written. It is written against the
host ABI that the current TypeScript runtime already implements, so every
assertion below has a reference implementation to check the native port against.

## 0. What is being ported (the contract under test)

The native runtime is a re-implementation of the host side of the kernel, not a
rewrite of the kernel. The authoritative host-side contract lives in:

- `js/core/kernel.ts` — engine setup, module loading, the `unkernel` import
  module (`wasm_switch_to`, `wasm_ret_from_fork` / `ret_from_fork`,
  `wasm_cpu_start`, `wasm_dump_stacktrace`), boot stages, exit handling.
- `js/core/wasi.ts` — the `wasi_snapshot_preview1` subset the kernel imports,
  the `never()` / `stackDropped()` / `dropStack()` parking primitives, the
  `STACK_DROPPED` sentinel, `nowNs()`.
- `js/cli.ts` — process wiring and exit codes.

Concrete facts the tests must preserve (each is a testable invariant):

| Invariant | Source of truth |
| --- | --- |
| `wasm_switch_to(prev: i64, next: i64, isNew: i32, prevDead: i32) -> i64` is a **suspending** import: it parks `prev` and runs `next`, resolving later with the task id that switches back to `prev`. | `js/core/kernel.ts` `wasm_switch_to` (`new WebAssembly.Suspending`, ~L1085) |
| A switch when the kernel has exited/stopped parks for good (`never()`), it does not trap. | `js/core/kernel.ts` (~L1088), `js/core/wasi.ts:64` |
| A switch where `prevDead` is set resolves the parked stack with `stackDropped()` (a rejected promise carrying `STACK_DROPPED`), never a normal value. | `js/core/kernel.ts` (~L1091), `js/core/wasi.ts:69,79` |
| `isNew` → the new task's stack is dropped (`dropStack`) and it is entered through `ret_from_fork(prev, next)`; returning from `ret_from_fork` is **fatal**, throwing is an **onTrap**. | `js/core/kernel.ts` (~L1096) |
| A switch to a task with no resumer is fatal (`switch to unknown task`). | `js/core/kernel.ts` (~L1103) |
| `resumers` is keyed by `bigint` task id and a resumer is consumed (deleted) on resume. | `js/core/kernel.ts:339,424,1107` |
| Boot stages are exactly `"memory" \| "instantiate" \| "start" \| "exit"`. | `js/core/kernel.ts:124` |
| `wasm_cpu_start` returns `-ENOSYS` when there is no spawn hook / cpu out of range / already exited. | `js/core/kernel.ts` `imports()` (~L1060) |
| Unknown imports are not fatal at instantiate time; they become a throwing stub that names `module.name`. | `js/core/kernel.ts` `imports()` |
| Exit codes: `0` power off, `1` halt or boot failure, `2` restart, `124` `--timeout`, `253` panic, `254` wasm trap, `255` fatal. | `.agents/testing.md:6-7`, `js/core/wasi.ts:54` (`EXIT_PANIC`) |

The parking primitives (`never`, `stackDropped`, `dropStack`, `STACK_DROPPED`)
are the single most fragile part of the port: JS gets them free from Promises +
JSPI, whereas Wasmer needs an explicit future/fiber per suspended task. Section
4 and Section 7 are dedicated to proving they behave identically.

## 1. File ownership under `rust/unkernel-wasmer`

Every test file lists the module(s) it owns and the invariant it defends. No
test file may reach into another module's internals; if a test needs a seam,
that seam is a `pub(crate)` item the owning module exposes deliberately.

```
rust/unkernel-wasmer/
├── Cargo.toml
├── src/
│   ├── lib.rs                 # public API: Engine, Runtime, boot()
│   ├── engine.rs              # owns: Wasmer Engine/Store/tunables/memory limits
│   ├── module.rs              # owns: artifact resolution + Module::validate/new
│   ├── imports/
│   │   ├── mod.rs             # import table assembly, unresolved-stub policy
│   │   ├── unkernel.rs        # owns: wasm_switch_to / ret_from_fork / cpu_start / dump_stacktrace
│   │   └── wasi.rs            # owns: wasi_snapshot_preview1 subset (port of js/core/wasi.ts)
│   ├── scheduler.rs           # owns: resumers map, task ids, switch/never/stackDropped
│   ├── memory.rs              # owns: guest memory view, bounds, growth
│   ├── clock.rs               # owns: monotonic source (injectable in tests)
│   └── error.rs               # owns: Trap/Fatal/Halt classification -> exit codes
├── tests/
│   ├── common/mod.rs          # the harness: deadlines, watchdog, clock control, fixtures
│   ├── unit_engine.rs         # engine.rs
│   ├── unit_module.rs         # module.rs
│   ├── unit_imports.rs        # imports/mod.rs + imports/unkernel.rs (resolution only)
│   ├── unit_async_host.rs     # imports/mod.rs (async host-call plumbing)
│   ├── unit_scheduler.rs      # scheduler.rs (single + multiple suspended tasks)
│   ├── unit_cancellation.rs   # scheduler.rs + clock.rs (cancellation)
│   ├── unit_memory.rs         # memory.rs
│   ├── unit_wasi.rs           # imports/wasi.rs
│   ├── unit_errors.rs         # error.rs (propagation + exit-code mapping)
│   ├── integration_boot.rs
│   ├── integration_initrd_console.rs
│   ├── integration_shell.rs
│   ├── integration_processes.rs
│   ├── integration_signals.rs
│   ├── integration_timers.rs
│   ├── integration_shutdown.rs
│   ├── stress_scheduler.rs
│   └── stress_lifecycles.rs
└── benches/                   # see docs/benchmarks/benchmark-plan.md
```

Rule: **unit tests own one module and use WAT fixtures; integration tests own
the whole runtime and use the real kernel artifact.** A unit test never boots
the kernel; an integration test never hand-builds a scheduler state.

## 2. Non-negotiable harness rules

These rules exist because the failure mode of this runtime is a *hang*, and a
hang that looks like a slow test.

1. **One deadline per test, enforced by the harness, never per-test `sleep`.**
   `tests/common/mod.rs` provides `run_with_deadline(Duration, fut)`:

   ```rust
   // returns Err(Deadline) if `fut` has not completed in `d`
   pub fn run_with_deadline<F: Future>(d: Duration, fut: F) -> Result<F::Output, Deadline>;
   ```

   It drives the runtime's executor and, on expiry, *cancels* and returns
   `Err(Deadline)`. Default per-test deadline is 5 s in debug, 30 s for
   integration, 120 s for stress. A test that needs longer declares it once, at
   the top, and the reason lives in a comment — there is no `std::thread::sleep`
   or `tokio::time::sleep` anywhere in the test tree. A grep for `sleep(` in
   `tests/` must fail CI (see Section 9).

2. **A process-level watchdog in addition to the per-test deadline.** A hung
   host import that never yields cannot be interrupted from inside the same
   thread. `common/mod.rs` spawns one watchdog thread per test binary that, on
   total-binary timeout, writes a stack dump of all parked tasks to stderr and
   `abort()`s with a distinctive status. `wasm_dump_stacktrace`
   (`js/core/kernel.ts` `imports()`) is wired into the watchdog so a deadlock
   reports *which tasks are parked and on what*, not just "hung".

3. **Deadlock is defined, then detected.** A deadlock is: every runnable task is
   parked in `never()`/`stackDropped()` while the host still holds the
   runtime open and no timer or I/O completion is pending. The harness detects
   it by **quiescence probing**: after driving the executor to idle, if
   `scheduler.runnable() == 0 && scheduler.pending_timers() == 0 &&
   !exited`, that is a deadlock and the test fails with `Deadlock`, distinct
   from `Deadline`. The quiescence probe is asserted, not slept on.

4. **Time is injected, never real.** `clock.rs` exposes a `Clock` trait;
   unit and integration tests use a `ManualClock` that advances only when the
   test calls `clock.advance(ns)`. `nowNs()` (`js/core/wasi.ts:91`),
   `clock_time_get`, and timer expiry all read this clock. "Wait for a timer"
   means `clock.advance(deadline_ns); drain()` — never a wall-clock sleep.

5. **Determinism.** `random_get` is fed from a seeded deterministic PRNG in
   tests (`SeededRng(seed)` fixed per test). No test depends on wall time,
   host scheduling, real entropy, or file-system ordering. Same seed ⇒ same
   trace; the harness records the seed in the failure message.

6. **No mocks of the thing under test.** The runtime *is* the host, so there is
   no host to mock: unit tests run real compiled wasm (WAT) against the real
   engine; integration tests run the real kernel artifact against the real
   engine. The only injected seams are the *environment* (clock, RNG, stdio
   buffers, artifact path), never the scheduler, memory, or import resolver.

## 3. Unit tests (WAT fixtures, no kernel artifact)

All unit tests run against the WAT modules in `tests/fixtures/wat/` (Section 8)
which reproduce the `unkernel` ABI. They are gated to run always — **they must
pass on a machine with no kernel artifact**, which is what makes them the
backbone of CI on a kernel-less checkout (this repo has no `vendor/`).

### 3.1 `unit_engine.rs` — engine configuration (`engine.rs`)

- **Asserts**: the engine is built with memory64 enabled when the module
  declares 64-bit memory and 32-bit otherwise; a memory limit / tunable is
  applied; the engine is `Send` where the API promises it; instantiating a
  trivially invalid module fails at `Module::new`, not at call time.
- **Avoids mocks**: instantiates a real `(module (memory i64 ...))` WAT and a
  real `(memory i32 ...)` WAT and reads the resulting `Memory`'s
  `MemoryType::index_type`. No fake engine.
- **Deadlock**: `run_with_deadline(5s, …)`; engine construction that hangs is a
  bug in tunable setup, caught by the deadline, not a sleep.

### 3.2 `unit_module.rs` — module loading (`module.rs`)

- **Asserts**: (a) an explicit artifact path is used verbatim; (b) an env/flag
  path (`UNKERNEL_KERNEL`, mirroring `test/9p-bench.ts`'s
  `UNKERNEL_TEST_KERNEL`) overrides default discovery; (c) a missing artifact
  yields a typed `ArtifactMissing` error, **not** a panic and not a silent
  fallback; (d) a non-wasm file yields `Decode`; (e) `moduleIsMemory64`-style
  detection agrees with the module's declared memory index type.
- **Avoids mocks**: writes real bytes to a temp dir (`tempfile`), points the
  loader at them. The "missing artifact" case points at a real absent path.
- **Deadlock**: N/A (no execution), still wrapped in `run_with_deadline`.

### 3.3 `unit_imports.rs` — import resolution (`imports/mod.rs`, `imports/unkernel.rs`)

- **Asserts**: every import the kernel will need is present in the assembled
  import table; an *unknown* import is installed as a throwing stub whose
  message contains `module.name` (parity with `js/core/kernel.ts` `imports()`),
  and calling it produces a `Fatal` classified as `255`; function signatures
  of `wasm_switch_to` / `ret_from_fork` / `wasm_cpu_start` /
  `wasm_dump_stacktrace` match `(i64,i64,i32,i32)->i64`, `(i64,i64)->()`,
  `(i32,i32)->i32`, `(i64,i64)->()` respectively; a module importing the wrong
  signature fails validation at instantiate.
- **Avoids mocks**: WAT `import-probe.wat` that imports each symbol, calls each
  once, and stores the result in linear memory the test then reads.
- **Deadlock**: the unknown-import stub must throw, not park; a stub that
  parks is a `Deadlock` (quiescence) and fails.

### 3.4 `unit_async_host.rs` — async host calls (`imports/mod.rs`)

- **Asserts**: a host import that completes synchronously does not suspend the
  guest; a host import that must wait (the analogue of `poll_oneoff`) suspends
  only the calling task, the executor keeps running other tasks, and the
  result is delivered exactly once, in order, when the future resolves;
  a host error becomes a trap of the right class.
- **Avoids mocks**: `async-host.wat` calls a test-only host import
  (`test/async_echo`) whose future the test resolves by hand via a one-shot
  channel; no simulation of the suspend mechanism itself — the real engine's
  async support is exercised.
- **Deadlock**: if the task parks and the test never resolves the channel, the
  deadline fires; if the executor reports zero runnable *while the channel is
  unresolved*, quiescence treats it as expected-park, not deadlock, because the
  test holds a live sender.

### 3.5 `unit_scheduler.rs` — suspend/resume, multiple suspended tasks

This is the heart of the port. Sub-cases:

- **single suspend/resume**: `a.wat` calls `wasm_switch_to(prev=a, next=b,
  isNew=0, prevDead=0)`; the test resumes `a` from `b` via the returned resumer
  and asserts `a` continues at the instruction after the import with the
  resumed `i64` value.
- **new-task entry**: `isNew=1` routes through `ret_from_fork(prev,next)`; the
  test asserts `ret_from_fork` is entered exactly once, that a return from it
  is `Fatal` (255), and that a throw from it is classified as `Trap` (254) —
  the two classifications `js/core/kernel.ts` (~L1096) distinguishes.
- **multiple suspended tasks**: three tasks park in turn (`a→b→c→a`), each with
  its own preserved stack; the test resumes them in a different order than they
  parked and asserts each resumes at its own continuation with its own locals —
  proving the suspended-stack store is keyed by task id and not global.
- **resumer lifecycle**: a resumer is deleted on use
  (`js/core/kernel.ts:1107`); resuming a task twice is `Fatal`(unknown task);
  switching to a task with no resumer is `Fatal`(255) with the
  `switch to unknown task` message.
- **`prevDead` path**: `isNew=0, prevDead=1` resolves the parked stack with
  `stackDropped()`; the resumed import throws `STACK_DROPPED` and the task's
  stack is freed — asserted by drop of the parked future and by the sentinel
  surfacing as the caught value.
- **state-machine transitions**: the scheduler exposes a `TaskState`
  (`Runnable | Parked | Exited`); the test asserts the exact transition
  sequence for a scripted switch trace, including that `never()` keeps a task
  `Parked` forever (not `Exited`) when the kernel has exited
  (`js/core/kernel.ts` ~L1088).
- **switch counter**: `stats.switches` increments once per completed switch;
  asserted against a known trace length.
- **Avoids mocks**: all via WAT tasks that call the *real* `wasm_switch_to`
  import against the *real* scheduler; the test supplies only the sequence of
  "who resumes whom", which is the guest's own choice in production.
- **Deadlock**: the scripted trace is finite; if a task parks and the trace has
  no further resume for it, that is a `Deadlock` (quiescence with zero timers),
  and the test is *expected* to fail that way when intentionally mis-scripted —
  a companion `scheduler_deadlock_is_detected` test asserts the detector fires.

### 3.6 `unit_cancellation.rs` — cancellation of parked tasks

- **Asserts**: cancelling a parked task resolves its suspended import with
  `stackDropped()` (not `never()`), the parked future is dropped (memory
  released), the task becomes `Exited`, and cancelling an already-resumed task
  is a no-op or a typed error (never a double-resume panic); cancelling during
  a switch (between park and resume) is race-free because the scheduler is
  single-threaded per task set and cancellation is enqueued, then applied at
  the next drain.
- **Avoids mocks**: real parked WAT task + real `cancel(task_id)`.
- **Deadlock**: post-cancel quiescence is asserted to be *reached* (all tasks
  `Exited`); a cancel that leaves a task `Parked` fails as `Deadlock`.

### 3.7 `unit_memory.rs` — guest memory bounds/growth (`memory.rs`)

- **Asserts**: an out-of-bounds read/write at `len` and at `len-1` traps (the
  last valid byte succeeds, the first invalid byte traps); a 32-bit guest's
  max pages is capped at 65536 and a growth past it returns `-1`/traps without
  corrupting neighbouring memory; a 64-bit guest may exceed 4 GiB when the
  host allows it; `memory.grow` semantics match the engine's (old page count on
  success, `-1` on failure); the host's slice view is invalidated correctly
  after growth (no dangling pointer aliasing old pages).
- **Avoids mocks**: WAT that writes/reads at computed offsets and reports the
  observed page count to the test through a return value.
- **Deadlock**: none expected; deadline-guarded.

### 3.8 `unit_wasi.rs` — WASI subset semantics (`imports/wasi.rs`)

One test group per import the kernel uses (the set is fixed by
`js/core/wasi.ts`): `args_get`/`args_sizes_get`, `environ_get`/
`environ_sizes_get`, `clock_time_get`/`clock_res_get`, `random_get`,
`fd_write`/`fd_read`, `fd_close`/`fd_seek`/`fd_fdstat_get`/`fd_readdir`,
`path_open`, `poll_oneoff`, `sched_yield`, `proc_exit`, `proc_raise`.

- **Asserts**, per import: correct `errno` encoding, correct out-pointer writes,
  the documented edge cases — notably `poll_oneoff` with a zero timeout reports
  the *readable stdin event* (the case `test/wasi-node.ts` guards against
  uvwasi getting wrong, and `js/core/wasi.ts` `wasi_stdin_readable`
  implements); `proc_exit(253)` is reported as panic, other codes as power
  off/halt per the mapping; `clock_time_get` reads the injected clock
  exactly; `random_get` is the seeded PRNG; `sched_yield` does not switch tasks
  (it is a cooperative hint) but returns success.
- **Avoids mocks**: the "host side" of each call is the *real* `imports/wasi.rs`
  implementation; the guest is WAT that sets up args/env/iovecs in linear
  memory and calls the import. Test-supplied stdio are in-memory buffers, which
  is the same mechanism production uses for `exec` capture.
- **Deadlock**: `poll_oneoff` with a finite timeout is completed by advancing the
  manual clock, then draining; a poll that never completes fails the deadline.

### 3.9 `unit_errors.rs` — error propagation and exit-code mapping (`error.rs`)

- **Asserts**: a guest trap classifies as `254`; a host `Fatal` as `255`; a
  guest `proc_exit(253)` as `253`; boot failure as `1`; a `--timeout` kill as
  `124`; recovery/restart path as `2`; power-off as `0` (mapping from
  `.agents/testing.md:6-7`). Each is asserted as the *exit code the CLI would
  return*, not just the enum, so `js/cli.ts` parity is checked at the boundary.
  Also: an error thrown inside a suspended task surfaces once, at the resume
  point, without leaking to sibling tasks; `wasm_dump_stacktrace` includes the
  faulting module/offset.
- **Avoids mocks**: WAT `trap.wat` (unreachable), `panic.wat` (proc_exit 253),
  `fatal.wat` (call unknown import), each run through the real classifier.

## 4. Integration tests (real kernel artifact)

These boot the real `vmlinux*.wasm` from the artifact path in
`UNKERNEL_KERNEL` (default discovery mirrors `test/9p-bench.ts`'s
`UNKERNEL_TEST_KERNEL`). **They are gated behind the `real-kernel` cargo
feature and `#[ignore]`-free only when the artifact is present.** On a checkout
without the artifact (this repo: no `vendor/`) they must report **BLOCKED**, not
fail: the harness checks `ArtifactMissing` at the top and emits
`SKIP(reason = "kernel artifact absent")`, which `cargo nextest` records as
`skipped`, and CI treats as a distinct outcome from pass/fail. They are never
silently green.

Every integration test asserts end-state (output text, exit code, scheduler
quiescence), never timing; the injected-clock rule of Section 2.4 applies, so
"sleep 1" in a guest is "advance the manual clock past the sleep deadline".

| File | Boots | Asserts | Deadlock detection |
| --- | --- | --- | --- |
| `integration_boot.rs` | kernel with `--no-*` devices | boot stages fire in order `memory → instantiate → start → exit` (`js/core/kernel.ts:124`); power-off exit `0`; console prints the kernel banner | deadline 30 s; quiescence after exit |
| `integration_initrd_console.rs` | kernel + initramfs | init runs, `/init` mounts, console echo round-trips through `fd_read`/`fd_write`; the base shell prompt appears | deadline 30 s; a missing prompt is `Timeout`, distinct from `Deadlock` |
| `integration_shell.rs` | kernel + base initramfs | typing `echo hi` / `uname -a` returns the expected bytes; `exit` returns `0`; `false` returns `1` | as above |
| `integration_processes.rs` | kernel + shell | spawn N processes, each prints its pid; `wait` returns each child's status; concurrent processes interleave without stack corruption (the multi-task path through the real scheduler) | 60 s; asserts all N reaped before quiescence |
| `integration_signals.rs` | kernel + shell | `kill -TERM` to a child terminates it, `wait` reports signal death; `SIGINT` at the shell is handled; `proc_raise` path | 60 s; quiescence with a live child = `Deadlock` |
| `integration_timers.rs` | kernel + shell | `sleep`/`nanosleep` complete on manual-clock advance, not wall time; `poll_oneoff` wakes on the clock; a zero-timeout poll returns immediately | 30 s; a timer that never fires on `advance` is `Deadlock` |
| `integration_shutdown.rs` | kernel + shell | `poweroff` → exit `0`; `halt` → exit `1`; `reboot` → exit `2`; the graceful path drains stdout/stderr before exit; no task left `Parked` (`never()`) at shutdown | 30 s; leftover `Parked` tasks at exit = `Deadlock` |

"No mocks" for integration: the kernel is the real artifact; the host is the
real native runtime; the only injected things are artifact path, stdio buffers,
clock, and RNG.

## 5. Stress tests

Both are `#[ignore]` by default and run in the nightly `stress` CI job (and on
demand), each with a raised deadline and the watchdog armed.

### 5.1 `stress_scheduler.rs` — 100k scheduler transitions

- **Asserts**: run a scripted ring of tasks through `wasm_switch_to` for
  **100_000** completed switches; assert `stats.switches == 100_000`, that
  no resumer leaks (map length returns to baseline), that peak parked-task
  count never exceeds the ring size, and that total wall time stays under the
  deadline (a switch that degrades to O(tasks) per call shows up as a
  deadline breach — but the *assertion* is correctness, the deadline is only a
  tripwire).
- **Avoids mocks**: real WAT tasks, real scheduler; the 100k is produced by the
  guest looping, not by the test.
- **Deadlock**: a single missed resume stalls the ring; the quiescence probe +
  deadline catch it and `wasm_dump_stacktrace` names the stalled task id.

### 5.2 `stress_lifecycles.rs` — 10k guest task lifecycles

- **Asserts**: create and retire **10_000** tasks, each of which starts via
  `ret_from_fork` (`isNew=1`), runs briefly, and exits; assert task ids are
  monotonic and never reused, that each task's parked stack is dropped on exit
  (no growth in the suspended-stack store — sample allocator/map size every
  1000 tasks), and that RSS growth over the run is bounded (a leak of parked
  futures would grow linearly). Final assertion: scheduler reports zero tasks
  and zero resumers.
- **Avoids mocks**: real WAT tasks through the real new-task path — the same
  path the kernel uses when it forks a process.
- **Deadlock**: lifecycle stalls manifest as a deadline breach; the watchdog
  stack dump shows which task id failed to retire.

## 6. Cancellation tests

Covered in `unit_cancellation.rs` (Section 3.6) for the scheduler primitive and
additionally asserted at the integration layer: `integration_shutdown.rs`
cancels all tasks at shutdown and asserts none remain parked; and a
`cancellation_during_boot` case cancels the boot task mid-`start` and asserts a
clean `Fatal` with no orphaned `never()` futures keeping the memory alive
(the `never()` doc comment in `js/core/wasi.ts:60-63` explains why a fresh
unsettled promise per park matters — the native port must release the parked
future on cancel for the same reason).

## 7. Parity oracle against the TypeScript runtime

Where possible, the native runtime is checked against the existing JS host as an
oracle — *not* as a mock. The `test/wasi/*.c` fixtures (`hello.c`, `loop.c`,
`p0.c`, `trap.c`, `calls.c`, `ver.c`, `cat.c`, `ls.c`, `put.c`) are compiled
to wasm and run under both hosts in `integration_shell.rs`; stdout/stderr and
exit code must match byte-for-byte. This is the strongest single guard that the
native port reproduces the ABI rather than merely "not crashing".

## 8. Synthetic-fixture strategy (when the kernel artifact is unavailable)

This repo has **no `vendor/`**, so integration tests are BLOCKED here. The
runtime must still be fully exercised. The fixtures in
`rust/unkernel-wasmer/tests/fixtures/wat/` reproduce the `unkernel` ABI with
hand-written WAT that mirrors exactly what the kernel's `arch/wasm/kernel/*`
does at the import boundary (referenced in `js/core/wasi.ts:4` as
`arch/wasm/kernel/wasi.c`).

### 8.1 The switch ABI, minimal `a.wat`

```wat
(module
  (import "unkernel" "wasm_switch_to"
    (func $switch (param i64 i64 i32 i32) (result i64)))
  (memory (export "memory") 1)
  (global $started (mut i32) (i32.const 0))
  ;; entry: switch from self (id 1) to task 2, not new, prev alive.
  ;; The import parks us and resolves later with the id that switches back.
  (func (export "start")
    (local $self i64) (local $next i64) (local $who i64)
    (local.set $self (i64.const 1))
    (local.set $next (i64.const 2))
    (local.set $who (call $switch (local.get $self) (local.get $next)
                                  (i32.const 0) (i32.const 0)))
    ;; resumed: record who resumed us at [0]
    (i32.store (i32.const 0) (i32.wrap_i64 (local.get $who)))))
```

`b.wat` is the symmetric partner with ids swapped. The harness parks `a`, makes
`b` run, then resumes `a` through the resumer returned by `wasm_switch_to`,
asserting `a` observes the resumed `who` at address 0. This is the exact
suspend/resume contract of Section 3.5, needing no kernel.

### 8.2 The new-task / fork ABI, minimal `fork.wat`

```wat
(module
  (import "unkernel" "wasm_switch_to"
    (func $switch (param i64 i64 i32 i32) (result i64)))
  (import "unkernel" "ret_from_fork"
    (func $ret_from_fork (param i64 i64) (result i32)))
  (memory (export "memory") 1)
  ;; parent switches to a brand-new task (isNew = 1); the host must enter
  ;; the child through ret_from_fork, then resume the parent with stackDropped
  ;; or a value — the fixture asserts which.
  (func (export "fork_child")
    (drop (call $switch (i64.const 1) (i64.const 2) (i32.const 1) (i32.const 0))))
  (func (export "child_body") (result i32)
    (i32.store (i32.const 4) (i32.const 0xCAFE))
    (i32.const 7))  ;; child returns 7; returning from ret_from_fork is fatal only
                    ;; if misused — the host supplies this body, not the WAT.
)
```

The harness registers `child_body` as the body `ret_from_fork` invokes; the test
asserts the child ran (`[4] == 0xCAFE`), that a *return* from `ret_from_fork`
is classified `Fatal`(255) and a *throw* as `Trap`(254), matching
`js/core/kernel.ts` (~L1096). A second fixture with `isNew=0, prevDead=1`
exercises the `stackDropped()`/`STACK_DROPPED` path (Section 3.5) with no kernel
present.

### 8.3 Other fixtures

- `probe-imports.wat` — imports and calls every symbol once (3.3).
- `async-echo.wat` — calls the test-only async host import (3.4).
- `bounds-{32,64}.wat` — OOB read/write/grow probes (3.7).
- `wasi-{args,clock,rng,poll,fd,exit}.wat` — one per WASI group (3.8).
- `trap.wat`, `panic.wat`, `fatal.wat` — error classes (3.9).

Fixture rule: a WAT fixture must encode *only* the ABI under test; it must not
contain logic that the kernel would provide. If an assertion needs kernel
behaviour, it belongs in an (artifact-gated) integration test instead.

## 9. Exact commands

```sh
# From rust/unkernel-wasmer/ (or with -p unkernel-wasmer from the workspace root)

# Unit + integration (integration auto-SKIP when the artifact is absent)
cargo test                     # debug, all non-ignored
cargo test --release --features real-kernel   # integration actually runs when UNKERNEL_KERNEL is set

# Point integration at a specific artifact (same idea as test/9p-bench.ts)
UNKERNEL_KERNEL=/path/to/vmlinux.wasm cargo test --features real-kernel --test integration_boot

# Faster runner with per-test timeouts and a distinct SKIP state
cargo nextest run --profile ci          # profile ci sets slow-timeout/terminate-after

# Stress (nightly + on demand)
cargo test --release --features real-kernel --test stress_scheduler -- --ignored --nocapture
cargo test --release --features real-kernel --test stress_lifecycles -- --ignored --nocapture

# One test, verbosely
cargo test --test unit_scheduler multiple_suspended_tasks -- --nocapture --exact

# Prove the "no per-test sleep" rule (must return nothing)
! grep -rn --include='*.rs' -E '\b(sleep|thread::sleep|tokio::time::sleep)\(' tests/
```

CI outcome vocabulary: `pass`, `fail`, `skipped(artifact absent)` — the last is
**BLOCKED**, reported separately, never counted as green.

## 10. Adversarial questions for an independent test review

Answer every one with evidence (file + test name) or open an issue. If any
answer is "we don't test that", the plan is incomplete.

1. **Deadlock vs. timeout.** Show me the test that forces a genuine deadlock
   (every task parked, no timers) and asserts it is reported as `Deadlock` and
   *not* `Timeout`. How does the harness distinguish them?
2. **Is there any `sleep` anywhere?** A test that "waits for the timer" — does
   it advance an injected clock, or does it sleep? Paste the code.
3. **Suspend/resume with three tasks resumed out of order.** Which test proves
   each task resumes at *its own* continuation with *its own* locals, so a
   single global stack cannot pass?
4. **`prevDead` and `STACK_DROPPED`.** Which test asserts that a dead
   predecessor's parked import throws `STACK_DROPPED` (not a value, not
   `never()`), and that the parked stack is freed?
5. **`never()` vs `stackDropped()`.** When the kernel has exited, a switch must
   park forever (`never`), not reject; when the task died, it must reject
   (`stackDropped`). Point to the two tests that pin both.
6. **`ret_from_fork` misuse.** Which test asserts returning from
   `ret_from_fork` is Fatal(255) and throwing is Trap(254), matching
   `js/core/kernel.ts`?
7. **Unknown import.** Is the unresolved-import stub *proven* to throw with the
   `module.name` text and classify as 255 — or is it merely "expected to"?
8. **Memory bounds exactness.** Which test checks the *last valid byte* passes
   and the *first invalid byte* traps, for both 32- and 64-bit memory, including
   after `memory.grow`?
9. **Zero-timeout `poll_oneoff` with readable stdin.** This is the exact bug
   `test/wasi-node.ts` guards uvwasi against. Which native test reproduces the
   stdin-readable case?
10. **Seeded determinism.** Can you show a failing run's seed and reproduce the
    identical trace from it? Where is the seed printed?
11. **Parity oracle.** Does `integration_shell.rs` actually run the
    `test/wasi/*.c` fixtures under *both* hosts and diff stdout/stderr/exit
    byte-for-byte — or does it only run the native side?
12. **BLOCKED honesty.** On a machine with no kernel artifact, do the
    integration tests report `skipped(artifact absent)` — and does CI refuse to
    count that as pass? Show the run.
13. **100k/10k stress bounds.** Are the stress assertions about *correctness*
    (counter equals, no leak, zero resumers at end), with time only a tripwire —
    or have numbers been smuggled in as pass/fail thresholds?
14. **Leak on cancel.** After cancelling a parked task, is the parked future
    actually dropped, or does an unsettled `never()` equivalent keep the
    kernel's memory reachable (the hazard the `never()` doc comment calls out)?
15. **No mocks of the engine.** Grep the test tree for any hand-rolled
    scheduler/memory/import-resolver that stands in for the real module. There
    must be none — only WAT guests and real modules.
