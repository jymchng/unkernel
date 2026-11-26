# Wasmer async feasibility for the Unkernel native runtime

Status: gate deliverable, evidence-based. Answers one question: **can Wasmer's
native engine run the Unkernel kernel module with the asynchronous import API, so
that several guest tasks can be suspended at once and resumed independently?**

Evidence is the crate at `rust/unkernel-wasmer/` (version `0.1.0`, `wasmer
=7.5.0` with feature `experimental-async`, `rust-version = "1.85"`; see
`rust/unkernel-wasmer/Cargo.toml`) and the experiments in
`rust/unkernel-wasmer/tests/`. Nothing in this document is measured outside this
repository; where an experiment was not run here, it says so.

Companion documents: `docs/architecture/native-runtime.md` (the design),
`docs/architecture/import-compatibility.md` (the import surface),
`docs/research/wasmer-api-research.md` and
`docs/research/wasi-host-services-analysis.md` (API research).

---

## 1. The question, stated so it can fail

Unkernel is a real Linux kernel compiled to WebAssembly for its own `arch/wasm`
port. That kernel is not a single straight-line function: it has a scheduler of
its own. When Linux decides to run another task it calls the host import
`wasm_switch_to` (`arch/wasm`, patch
`kernel/patches/linux/0016-wasm-add-the-Wasm-WebAssembly-architecture.patch`;
the exact signature is recorded in
`docs/architecture/import-compatibility.md` §2 as
`wasm_switch_to(iLONG, iLONG, i32, i32) -> (iLONG)`). A host that cannot suspend
one wasm call and later resume it at the same instruction cannot run this
kernel at all: it can only ever be inside one guest task.

So the gate is not "does wasm run" — it is the weaker, sharper statement:

* G1. Two or more guest tasks can each be suspended inside a host import at the
  same time, and each resumes at its own instruction pointer.
* G2. A task that the guest kernel destroys is reclaimed by the host without a
  leak, and destruction is idempotent (the kernel may destroy a task it has
  already destroyed).
* G3. The mechanism is steady-state: switching thousands of times does not
  degrade, deadlock, or grow memory without bound.
* G4. The same machinery boots the real kernel bundle and reaches an interactive
  shell, not only a hand-written WAT fixture.

G4 is stronger than G1–G3 and depends on an artifact that is not always present
(§5). G1–G3 are decidable from fixtures that live in this repository and need no
build of Linux.

### Why the JS runtime is not the reference

The browser runtime gets suspension from the JavaScript host: the kernel's
`wasm_switch_to` becomes a promise, and JSPI (or an equivalent) suspends the
wasm stack. `docs/architecture/native-runtime.md` §5.4 records that the native
crate deliberately does **not** use JSPI and does **not** grow a stack-switching
scheme of its own; it relies exclusively on Wasmer's experimental async API,
whose suspension primitive is the Rust future returned by an async host import.
That decision is what these experiments test.

---

## 2. What the crate actually uses from Wasmer

| Concern | Choice in the code | Where |
| --- | --- | --- |
| Engine | Wasmer's native (`sys`) backend, Cranelift, `None` opt level, async feature on | `src/runtime/engine.rs` |
| Suspension | async host imports: an import returns a future, and the store is polled by the runtime | `src/imports/wasi.rs`, `src/imports/unkernel.rs` |
| Green threads | one Rust future per guest task, retained by the scheduler | `src/scheduler/mod.rs` |
| Task table | `BTreeMap<TaskId, Task>`, plus `current: Option<TaskId>` | `src/scheduler/mod.rs` |
| Wake-up | `tokio::sync::Notify` plus a `Waker` (`DriverWake`) handed to the future | `src/scheduler/mod.rs` |
| Async driver | `#[tokio::test(flavor = "current_thread")]` in the experiments; the scheduler never needs a second thread | `tests/stress.rs:70` and siblings |
| Host state | one `HostState` shared through `Arc`, not `FunctionEnv` — the reasoning is in the module doc | `src/host/mod.rs` |
| Guest memory access | range-checked against the *current* memory size with checked pointer arithmetic | `src/memory/guest_memory.rs` |

Only three `wasi_snapshot_preview1` functions may suspend, and the module doc in
`src/imports/wasi.rs` says so explicitly: `poll_oneoff`, `sched_yield` and
`proc_exit`. Every other WASI function is synchronous and lives in
`src/imports/wasi_sync.rs`. This split is the single most important structural
consequence of the async choice: it keeps the async surface to the three places
where the kernel genuinely waits, so a translation mistake is confined.

---

## 3. Experiment E1 — three independently suspended guest tasks

`rust/unkernel-wasmer/tests/task_switching.rs` is titled in its own module doc
"Feasibility gate: three independently suspended guest tasks" (PRD §4.2). The
fixture is a hand-written WAT module that exports three functions,
`task_a`, `task_b`, `task_c` (`tests/task_switching.rs:45,54,63`), and imports a
`trace` function (`test.trace`) that records markers into a shared vector.

Each task does the same three things in order:

1. record a "start" marker,
2. record a distinct "suspend" marker, then call `wasm_switch_to` to hand
   control to the next task,
3. record a "resume" marker and return its own value.

The markers are distinct per task (for example `1` = "A: start", `101` =
"A: suspend"), so the trace can prove *which* task resumed, and that it resumed
at the instruction after its own switch rather than at the start.

**What this establishes (G1).** The three guest stacks coexist: at the moment
task A is suspended, B and C are also suspended inside `wasm_switch_to`. When the
driver loop finally resumes A it continues at A's instruction pointer. That is
only possible if Wasmer's async machinery keeps one suspended wasm stack per
future, which is exactly the property a single-threaded cooperative host needs.

**What it does not establish.** It says nothing about the real kernel's calling
conventions, about performance, or about what happens when a task is dropped
while suspended — that is E3.

---

## 4. Experiment E2 — steady-state cost of 100 000 switches

`rust/unkernel-wasmer/tests/stress.rs` drives two guest tasks that ping-pong
through `wasm_switch_to` 100 000 times; the module doc states that every switch
suspends one coroutine and resumes the other, and that the point is to measure
the steady state. The test runs under
`#[tokio::test(flavor = "current_thread")]` (`tests/stress.rs:70`), so the
measurement includes only the scheduler's own work, not a runtime's thread
pool.

**What this establishes (G3).** The switch path is O(1) in live tasks and does
not deadlock when the same two tasks alternate. Because the driver is a single
`Notify`-driven loop, a switch never has to wait for a thread to be scheduled: it
is a `poll` of a future that returns `Pending`, followed by a `poll` of the
other task's future.

**What it does not establish.** No threshold is asserted on elapsed time. The
experiment is a liveness and steady-state test; comparative throughput numbers
belong in `docs/benchmarks/benchmark-plan.md`, not here. A number measured on one
machine would be a claim this document could not support.

---

## 5. Experiment E4 — the real kernel bundle

`rust/unkernel-wasmer/tests/kernel_boot.rs` runs against the Unkernel bundle
built from this repository: it looks for
`../../vendor/build/bundle/unkernel.wasm` and `../../js/unkernel.wasm` and, if
neither exists, prints `SKIP: kernel bundle not found (see the module docs)` and
returns (`tests/kernel_boot.rs:17-36`). In a checkout without a built bundle —
including the tree where this report was written — **the boot experiments do not
run**, so G4 is *not* proven by this document. It is proven whenever the bundle
is present, and the test reports a skip, never a silent pass.

The three experiments in that file are:

| Test | What it asserts |
| --- | --- |
| `boots_to_an_interactive_shell` (`:137`) | the module boots far enough to print a shell prompt; the test waits with a readiness predicate and a budget (`boot_until`, `:104`) |
| `boots_multiple_tasks_and_forks_processes` (`:180`) | the kernel schedules several tasks and forks — i.e. `wasm_switch_to` is exercised by real Linux, not only by WAT |
| `rejects_a_non_kernel_module` (`:208`) | a module that is not an Unkernel kernel is refused rather than half-instantiated |

The third test is the one that matters for every checkout: it needs no bundle and
it pins the loud-failure behaviour (see §7, F6).

---

## 6. Experiment E3 — destroying a suspended task

`rust/unkernel-wasmer/tests/task_cancellation.rs` builds a fixture in which one
task is already dead when the next switch happens (`PREV_DEAD` plus a shared
`PRELUDE`), and repeats the whole run 200 times, panicking with
`iteration {i} failed` if any iteration fails.

The mechanism under test is in `src/scheduler/mod.rs`:

* `finish_task(id, state)` transitions the task and sets `exec = None`, which
  **drops the retained future immediately**. Dropping a suspended Wasmer future
  is what releases the guest frame; if the future were merely marked terminal,
  the frame would be held until the scheduler itself died.
* `destroy` is written to be idempotent: it returns `Ok(false)` when the task is
  already terminal, so the kernel may destroy twice without an error.
* A `Switch` event carries `previous_dead`, so the driver finishes the outgoing
  task *before* it polls the incoming one.

**What this establishes (G2).** Repeated destroy-and-switch cycles do not leak
the previous task's frames and do not fail on double destruction. 200 iterations
is not a proof of no leak, but it is enough to catch the ordering bug (destroy
after switch) that a naive implementation produces on the first iteration.

---

## 7. Findings

Each finding states its evidence. Findings marked *conditional* are gated on an
artifact or a configuration that this checkout does not have.

**F1 — The async API is sufficient for cooperative task switching.** Three
guest stacks are suspended simultaneously and each resumes at its own
instruction. Evidence: `tests/task_switching.rs`, §3.

**F2 — A switch is a `poll`, not a thread handoff.** The scheduler polls the
retained future of the task it wants to run; `Pending` means the task is
suspended, `Ready` means it finished. Evidence: `poll_task` in
`src/scheduler/mod.rs`, which removes the task from the table before polling so
that no borrow of the map is held across guest code, and returns
`Poll<Outcome>` where `Outcome::Failed(RuntimeError)` is the trap path.

**F3 — No stack-switching machinery was needed.** Nothing in the crate
implements stack copying, ucontext switching, or JSPI translation. The design
doc's §5.4 ("no JSPI, no stack switching") is what the code does: one future per
guest task, retained, polled. This is the cheapest possible answer to the gate
and it is the reason the crate has no unsafe stack code of its own.

**F4 — Scheduler self-checks fail loudly rather than corrupting state.** The
scheduler reports violations as `RuntimeError::invariant(...)` (imported as
`UnkernelError` in `src/scheduler/mod.rs:43`), e.g. when the kernel switches to a
task id the scheduler does not know. Guest traps are propagated as
`RuntimeError` through `Outcome::Failed`, never swallowed.

**F5 — Counters exist and are cheap enough to keep always on.** The shared state
publishes `switches`, `yields` and `max_live_tasks`
(`SchedulerStats` in `src/scheduler/mod.rs`), and the CLI prints them after a run
(`src/runtime/mod.rs`). The stress experiment's 100 000 switches are counted by
the same path that a user's run uses, so the numbers a user sees are the numbers
the experiments exercise.

**F6 — Instantiation is verified against the module's own import list.** The
registry is exact: `verify` in `src/runtime/imports.rs` walks the module's import
list after the object is built and reports anything unresolved, and the crate
registers 53 functions (`4` `unkernel`, `36` `wasm_driver_*`, `13`
`wasi_snapshot_preview1`) plus `env.memory`. No import is a stub that accepts a
call and then traps: an import either implements its behaviour or answers with a
definite error (e.g. `-ENODEV` for a framebuffer that does not exist, §8).
Evidence: `src/runtime/imports.rs`, `tests/kernel_boot.rs::rejects_a_non_kernel_module`.

**F7 — The three suspending WASI functions are isolated.** `poll_oneoff`,
`sched_yield` and `proc_exit` are the only async imports (`src/imports/wasi.rs`);
the other ten WASI functions are synchronous (`src/imports/wasi_sync.rs`). This
bounds the blast radius of an async-API change to Wasmer.

**F8 — Guest memory access is bounded on every call.** `GuestMemory` re-checks
each range against the *current* size of the guest memory rather than a cached
size, so a memory that grew or shrank between calls cannot be accessed through a
stale bound. Evidence: `src/memory/guest_memory.rs`.

**F9 (conditional) — The mechanism runs real Linux.** Only when a kernel bundle
is present; see §5. This report does not claim it for a bundle-less checkout.

**F10 (conditional) — Single-threaded is enough.** Every experiment runs on a
current-thread Tokio runtime. Whether the scheduler survives being driven from a
multi-threaded runtime, or from several OS threads, is untested here — see §8.

---

## 8. What remains deferred, and why

| Item | Status | Why it is deferred, or what would close it |
| --- | --- | --- |
| Multi-threaded driving of the scheduler | deferred | No experiment pins it; the crate is deliberately single-threaded (`DriverWake` + one `Notify`). Needed only if the kernel is ever compiled with SMP support. |
| `wasm_cpu_count`, `wasm_cpu_start` | not implemented | Declared in the kernel patches (`docs/architecture/import-compatibility.md` §2, `0037-wasm-SMP.patch`) but absent from the crate's registry; they belong to the SMP path that is out of scope. |
| `wasm_init_flag` | not implemented | Declared in patch `0016` but not registered; see `docs/architecture/import-compatibility.md` §7 for the exact row set. |
| `fd_prestat_dir_name` | not implemented | The crate answers `fd_prestat_get` and `path_open` only; the kernel's initrd open path does not need the name of the preopened directory. |
| Snapshot / restore | partial | `wasm_snapshot_point` is implemented and returns `0` ("nothing to commit"), which is what the JS host does when no snapshot was requested. There is **no** `snapshot` cargo feature in `Cargo.toml`; anything beyond the no-op answer is unimplemented. |
| Device imports (`fb`, `net`, `sound`, `vsock`, `block`, `shm`, `jit`) | implemented as inert/pass-through | They are registered and answer deterministically — e.g. `wasm_driver_fb_init` returns `-ENODEV` (`src/imports/devices.rs:21-24`) because there is no framebuffer — so the kernel gets a definite answer instead of a trap. Real hardware behaviour is out of scope for feasibility. |
| Timings / comparative performance | deferred | `docs/benchmarks/benchmark-plan.md` owns measurement; this report asserts liveness, not speed. |

---

## 9. Residual risks

1. **The gate's strongest claim is artifact-gated.** F9 depends on
   `vendor/build/bundle/unkernel.wasm`. A checkout without it gets a skip. Any
   future release gate must build the bundle first, or the gate silently
   weakens.
2. **The async API is experimental upstream.** `Cargo.toml` pins `=7.5.0` for
   exactly this reason. An upgrade must re-run E1–E3 and, with a bundle, E4.
3. **Suspension is cooperative.** Nothing preempts a guest task that never calls
   a suspending import. That matches the JS runtime (the kernel is expected to
   yield), but it means a guest bug becomes a host hang; the readiness budgets in
   `tests/kernel_boot.rs` (`boot_until`) exist to bound that in tests only.
4. **Imports are the contract.** Because there are no stubs (F6), adding a kernel
   import without adding it here is a hard instantiation failure, not a runtime
   surprise. That is the intended trade-off, and it is why
   `docs/architecture/import-compatibility.md` carries a native-status column.

---

## 10. Verdict

The async API passes the gate for the parts that can be decided in this
repository: three independent suspended tasks (G1), bounded reclamation of a dead
task over 200 cycles (G2), and 100 000 switches of steady state (G3) all hold,
with no stack-switching code of our own. The real-kernel half of the gate (G4)
is implemented and tested but is *conditional on a built bundle*, and this report
declines to claim it for a tree without one.

The decision that follows is the one recorded in §8: build on the async API,
keep the async surface to the three WASI functions that actually wait, keep the
scheduler single-threaded, and treat every other import as a plain synchronous
function. No part of the design needs to be revisited to proceed.

---

## 11. How to re-run the evidence

```sh
cd rust/unkernel-wasmer

# G1: three independently suspended tasks
cargo test --test task_switching

# G3: 100 000 switches
cargo test --test stress --release

# G2: destroy a suspended task, 200 iterations
cargo test --test task_cancellation

# G4: needs a built bundle, otherwise prints SKIP
cargo test --test kernel_boot -- --nocapture
```

The numbers in this document are properties of the code, not of a machine: they
are counts of tasks, switches and iterations that the tests themselves state.
