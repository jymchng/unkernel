# PRD: Native Rust/Wasmer Execution Backend for Unkernel

**Project:** Unkernel Native Runtime  
**Repository:** `jymchng/unkernel`  
**Primary implementation language:** Rust  
**Runtime:** Wasmer  
**Target environment:** Linux server  
**Architecture:** Native execution backend alongside the existing JavaScript/JSPI backend  
**Initial scope:** Single-CPU Linux kernel execution, async task switching, host-service integration  
**Status:** Approved for implementation  
**Priority:** High

---

# 1. Executive Summary

## 1.1 Objective

Implement a native Rust execution backend for Unkernel using Wasmer's native execution engine and experimental asynchronous function API.

The primary objective is to remove Unkernel's dependency on JavaScript Promise Integration (JSPI) for server-side execution.

The existing JavaScript implementation relies on:

- `WebAssembly.Suspending` to expose asynchronous host functions to WebAssembly.
- `WebAssembly.promising` to invoke WebAssembly functions that can suspend.
- JavaScript Promises to retain and resume suspended Linux task stacks.
- JavaScript resolver maps to implement the Linux task scheduler's host-side switching mechanism.

This implementation must reproduce the required execution semantics using Wasmer's native Rust APIs.

The resulting architecture should allow Unkernel to run as a native server-side process without requiring Node.js, a browser, or a JavaScript runtime.

## 1.2 Core design decision

Build a separate Rust runtime rather than attempting to retrofit the existing JavaScript implementation.

The architecture will be:

```text
                 Control Plane
              Lauren / HTTP / RPC
                       |
                       |
                Runtime Manager
                       |
                       |
             Unkernel Native Worker
                       |
                 Rust Runtime
                       |
                Wasmer Engine
                       |
                Wasmer Instance
                       |
                 Unkernel.wasm
                       |
                 Linux Kernel
                       |
             aarch64 User Programs
```

The native runtime must preserve the existing Linux kernel and its guest execution model.

It must not introduce a new Linux syscall emulator, replace the kernel scheduler, or change the guest architecture.

## 1.3 Non-negotiable principles

1. The existing browser and JavaScript implementations must continue working.
2. Native execution must not require Node.js or browser APIs.
3. The Linux kernel must remain the same WebAssembly guest.
4. Linux task switching must preserve independent guest execution stacks.
5. Async host operations must not block the runtime's executor thread.
6. Task termination must release suspended execution resources safely.
7. The implementation must be backed by reproducible tests and benchmarks.
8. Unsupported features must be reported explicitly rather than silently approximated.
9. The initial implementation must prioritize correctness over performance.
10. No claim of production readiness is permitted until the acceptance criteria in this document are satisfied.

---

# 2. Existing Architecture and Technical Background

## 2.1 Existing Unkernel architecture

Unkernel compiles a real Linux kernel into WebAssembly.

The kernel handles its own:

- Process management.
- Task scheduling.
- Memory management.
- Page tables.
- Filesystems.
- Syscalls.
- Networking stack.
- Signals.
- Virtual devices.

User-space Linux applications are executed through kwemu, an aarch64 CPU implementation linked into the kernel.

The JavaScript runtime supplies host functionality and devices.

The native backend must preserve this architecture.

It must not replace Linux task scheduling with an independent application-level process scheduler.

## 2.2 Existing JSPI implementation

The primary implementation is in:

- `js/core/kernel.ts`
- `js/core/cpu.ts`
- `js/core/wasi.ts`
- `js/core/instance.ts`
- `js/core/jit.ts`

The agent must inspect the current versions of these files before implementing anything.

### A. `kernel.ts`

This is the most important reference implementation.

It creates the main WebAssembly instance and provides the kernel's host imports.

Two particularly important imports are:

`wasm_snapshot_point`

This allows the host to coordinate snapshot operations with the kernel.

`wasm_switch_to`

This implements the host-side component of Linux task switching.

The existing implementation uses a suspending JavaScript import and a map of task identifiers to Promise resolvers.

The basic lifecycle is:

1. Linux selects another task.
2. Linux calls `wasm_switch_to`.
3. The current WebAssembly execution stack is suspended.
4. The host either starts a new task or resumes an existing task.
5. The selected task continues executing.
6. The previous task remains suspended until Linux schedules it again.

The native implementation must reproduce the observable behaviour of this mechanism.

### B. `wasi.ts`

The WASI implementation contains additional suspending operations.

Important examples include:

- `poll_oneoff`
- `sched_yield`
- `proc_exit`

These operations must be implemented using asynchronous Rust host functions where suspension is required.

Synchronous WASI operations should remain synchronous.

Do not convert every host import into an asynchronous function unnecessarily.

### C. `cpu.ts`

This implements secondary CPU execution for SMP kernels.

It has its own task-switching mechanism and separate WebAssembly instance.

The initial native implementation must not attempt to implement SMP prematurely.

However, the architecture must not prevent a future implementation from running multiple CPU instances against shared guest memory.

### D. `instance.ts`

The JavaScript implementation explicitly checks for JSPI support.

The native implementation must not inherit this capability check.

It must instead perform native Wasmer feature and runtime validation during initialization.

### E. `jit.ts`

The JIT host dynamically compiles WebAssembly modules and installs functions into the kernel's function table.

This is a separate subsystem and must not be assumed to work automatically under Wasmer.

The initial native implementation must disable the JIT capability and allow kwemu to use its interpreter.

A later phase may implement the native JIT.

---

# 3. Wasmer API Requirements

## 3.1 Runtime selection

Use Wasmer's native Rust execution backend.

Do not use:

- `@wasmer/sdk` as a replacement for the native Rust runtime.
- Wasmer's JavaScript backend as a way to eliminate JSPI.
- A JavaScript wrapper around the existing JSPI implementation.
- A second JavaScript engine embedded inside the Rust worker.

The target is a native Rust process.

## 3.2 Dependency selection

Use the Wasmer Rust API.

The initial dependency configuration should investigate and pin a specific Wasmer release, starting with the documented 7.5.0 API.

The implementation must explicitly enable the required native backend, compiler and async features.

The agent must verify the actual Cargo feature names from the selected crate version.

Wasmer's documentation describes the feature as `experimental_async`, while the Cargo feature name is hyphenated as `experimental-async`.

Do not blindly copy feature names from blog examples.

Expected dependencies:

- `wasmer`
- `wasmer-compiler`
- `wasmer-compiler-cranelift`
- `tokio`
- `futures`
- `thiserror`
- `tracing`
- `tracing-subscriber`
- `serde`
- `serde_json`
- `bytes`
- `anyhow`

Only include dependencies that are actually needed.

Do not introduce Tokio merely because it is commonly used. Wasmer's async API is executor-independent. Tokio is a proposed host runtime, not a Wasmer requirement.

Use exact dependency versions for the initial feasibility implementation.

Commit `Cargo.lock`.

## 3.3 Async API mapping

The following mapping is the starting point:

| Existing JavaScript API | Native Wasmer API |
|---|---|
| `WebAssembly.Suspending(fn)` | `Function::new_typed_async` |
| `WebAssembly.promising(fn)` | `Function::call_async` |
| JavaScript Promise | Rust Future |
| Promise resolver | oneshot channel / scheduler wake mechanism |
| Promise rejection | Rust error or controlled task cancellation |
| JS event-loop yield | asynchronous executor scheduling |
| JS timer | Tokio timer or equivalent async timer |
| JS task resolver map | native task-state registry |

The mapping describes equivalent responsibilities, not guaranteed one-to-one lifecycle behaviour.

The agent must validate each mapping through executable tests.

## 3.4 Wasmer API feasibility test

Before implementing the Linux runtime, create a standalone Rust test program.

The test must:

1. Create a native Wasmer Engine.
2. Create a Store.
3. Compile a small WebAssembly module.
4. Register an asynchronous host import.
5. Instantiate the module.
6. Call a guest export using `call_async`.
7. Suspend inside the host import.
8. Resume after an external event.
9. Verify the guest receives the correct result.

Use a small WAT module for this initial experiment.

The test must not depend on Unkernel.

This separates Wasmer API problems from Unkernel integration problems.

---

# 4. Critical Feasibility Gate: Multiple Suspended Guest Executions

This is the highest-risk part of the project.

The agent must not assume that a successful asynchronous Wasmer function call automatically proves that Unkernel's scheduler can work.

## 4.1 Required behaviour

Unkernel needs multiple Linux tasks to maintain independent suspended execution stacks.

For example:

```text
Task A starts
    |
    v
Task A calls wasm_switch_to(B)
    |
    v
Task A suspends
    |
    v
Task B starts
    |
    v
Task B calls wasm_switch_to(C)
    |
    v
Task B suspends
    |
    v
Task C executes
    |
    v
Task C switches back to A
    |
    v
Task A resumes at its original suspension point
```

The implementation must preserve the execution state of each task.

It is not sufficient to return from one guest function and invoke another from the beginning.

## 4.2 Required experiment

Build a minimal WAT module with a host import named `switch_to`.

Create three guest entrypoints representing tasks A, B and C.

Each task must:

1. Write a unique identifier to shared test state.
2. Call `switch_to`.
3. Suspend.
4. Resume later.
5. Write another identifier after resumption.
6. Return a final result.

The Rust host must schedule these tasks in a deterministic order.

Expected execution trace:

```text
A: start
A: suspend

B: start
B: suspend

C: start
C: suspend

A: resume
A: finish

B: resume
B: finish

C: resume
C: finish
```

The test must verify:

- No task starts twice.
- No task resumes twice.
- No task resumes before being scheduled.
- No task loses its local WebAssembly execution state.
- No task resumes at the wrong instruction.
- The expected execution trace is deterministic.
- The host does not deadlock.

Repeat the test with at least 100,000 scheduler transitions.

Record failures, if any.

## 4.3 Same-Store and same-instance validation

The agent must explicitly investigate whether multiple independently suspended `call_async` futures can be safely retained and polled against the same Store and instance.

Do not infer this from the existence of `call_async`.

The experiment must establish:

- Whether multiple pending executions are supported.
- Whether they can be polled sequentially.
- Whether the Store must be accessed through a particular async context.
- Whether the execution context is retained correctly between polls.
- Whether guest execution is safe when one task is suspended and another task begins.
- Whether calling another export while a previous export is suspended is supported.
- Whether host callbacks can safely interact with scheduler state.
- Whether the runtime imposes thread-affinity constraints.

Document the exact Wasmer version and configuration.

If the experiment fails, do not hide the failure behind unsafe code or an undocumented workaround.

Investigate the alternative context-switching facilities exposed by Wasmer/WASIX.

However, WASIX's context-switching APIs must not be assumed to be a drop-in Linux scheduler implementation. Their compatibility with the existing guest kernel must be demonstrated.

## 4.4 Mandatory decision record

Produce:

`docs/architecture/wasmer-async-feasibility.md`

It must contain:

- Experiment source code.
- Wasmer version.
- Cargo feature configuration.
- Host operating system and architecture.
- Test commands.
- Execution traces.
- Results.
- Known limitations.
- The selected scheduling architecture.
- Rejected alternatives and reasons.

**Implementation must not proceed to the full scheduler until this gate has a passing result or a documented alternative architecture.**

---

# 5. Native Runtime Architecture

## 5.1 Proposed project layout

Create a dedicated Rust workspace component.

Suggested layout:

```text
rust/
└── unkernel-wasmer/
    ├── Cargo.toml
    ├── Cargo.lock
    ├── README.md
    ├── src/
    │   ├── main.rs
    │   ├── lib.rs
    │   │
    │   ├── runtime/
    │   │   ├── mod.rs
    │   │   ├── engine.rs
    │   │   ├── module.rs
    │   │   ├── instance.rs
    │   │   ├── store.rs
    │   │   └── config.rs
    │   │
    │   ├── scheduler/
    │   │   ├── mod.rs
    │   │   ├── scheduler.rs
    │   │   ├── task.rs
    │   │   ├── task_state.rs
    │   │   ├── task_context.rs
    │   │   └── events.rs
    │   │
    │   ├── imports/
    │   │   ├── mod.rs
    │   │   ├── unkernel.rs
    │   │   ├── wasi.rs
    │   │   ├── clocks.rs
    │   │   ├── console.rs
    │   │   └── snapshot.rs
    │   │
    │   ├── memory/
    │   │   ├── mod.rs
    │   │   ├── guest_memory.rs
    │   │   └── memory_access.rs
    │   │
    │   ├── devices/
    │   │   ├── mod.rs
    │   │   ├── block.rs
    │   │   ├── network.rs
    │   │   ├── vsock.rs
    │   │   └── console.rs
    │   │
    │   ├── services/
    │   │   ├── mod.rs
    │   │   ├── filesystem.rs
    │   │   ├── timer.rs
    │   │   └── input.rs
    │   │
    │   ├── protocol/
    │   │   ├── mod.rs
    │   │   ├── request.rs
    │   │   └── response.rs
    │   │
    │   └── error.rs
    │
    ├── tests/
    │   ├── async_host.rs
    │   ├── task_switching.rs
    │   ├── task_cancellation.rs
    │   ├── wasi.rs
    │   ├── kernel_boot.rs
    │   └── integration.rs
    │
    └── benches/
        ├── function_calls.rs
        ├── task_switching.rs
        └── kernel_boot.rs
```

The agent may adjust the structure if there is a clear architectural reason.

Do not create empty abstraction layers merely to match this directory tree.

## 5.2 Runtime responsibilities

The runtime module must own:

- Engine creation.
- Compiler configuration.
- Module loading.
- Module compilation.
- Store creation.
- Import registration.
- Instance creation.
- Export lookup.
- Guest memory access.
- Guest function invocation.
- Runtime lifecycle.
- Error propagation.

Keep Wasmer-specific types inside the runtime layer where practical.

The scheduler should not need to know the details of Wasmer's compiler configuration.

## 5.3 Scheduler responsibilities

The scheduler must own:

- Linux task identifiers.
- Task lifecycle.
- Active task tracking.
- Suspended task tracking.
- Task execution futures.
- Task wake-up events.
- Task cancellation.
- Task completion.
- Exit handling.
- Scheduler diagnostics.

Suggested task states:

```rust
enum TaskState {
    Created,
    Runnable,
    Running,
    Suspended,
    Completed,
    Cancelled,
    Failed,
}
```

Invalid state transitions must be rejected.

The scheduler must maintain a clear distinction between:

- A task waiting for a Linux scheduling decision.
- A task waiting for an asynchronous host operation.
- A task that has exited.
- A task that has been destroyed.
- A task whose execution future has failed.

Do not treat all pending futures as interchangeable.

---

# 6. Linux Task-Switching Implementation

## 6.1 Scheduler model

Use a single-threaded Store owner for the initial implementation.

The initial design should use a cooperative asynchronous scheduler.

A task's retained Wasmer execution future represents its suspended guest execution.

The host scheduler is responsible for polling runnable task futures and handling scheduler events.

The implementation must not move a Store between threads unless Wasmer explicitly documents and supports the required behaviour.

## 6.2 Scheduler event model

Introduce an internal event type.

Suggested structure:

```rust
enum SchedulerEvent {
    Switch {
        previous: TaskId,
        next: TaskId,
        is_new: bool,
        previous_dead: bool,
    },

    Yield {
        task: TaskId,
    },

    Exit {
        task: TaskId,
        code: i32,
    },

    SnapshotPoint {
        task: TaskId,
    },

    Fatal {
        task: TaskId,
        error: RuntimeError,
    },
}
```

The exact type can change during implementation.

The event model must preserve the arguments and semantics of the existing Unkernel host imports.

## 6.3 `wasm_switch_to`

Implement a native asynchronous host function corresponding to the existing JavaScript import.

Conceptually:

```rust
async fn wasm_switch_to(
    previous: i64,
    next: i64,
    is_new: i32,
    previous_dead: i32,
) -> Result<(), RuntimeError> {
    // Notify the scheduler.
    // Suspend the current task.
    // Resume only when Linux schedules this task again.
}
```

This is illustrative pseudocode, not a mandatory exact signature.

The actual Wasm signature must be derived from the current kernel module and import declarations.

The host import must:

1. Validate task identifiers.
2. Validate the current scheduler state.
3. Publish a switch event.
4. Suspend the current guest execution.
5. Allow the scheduler to run the selected task.
6. Resume when the current task becomes runnable again.
7. Propagate cancellation or fatal errors correctly.

## 6.4 New tasks

When `is_new` is true:

- Validate that the target task does not already have an execution context.
- Start the appropriate new guest entrypoint.
- Preserve the previous task's suspended execution.
- Associate the new execution with its Linux task identifier.
- Ensure the new task starts exactly once.

Use the existing JavaScript implementation as the source of truth for how `retFromFork` is called.

Do not invent a new guest entrypoint.

## 6.5 Existing tasks

When `is_new` is false:

- Find the target task's suspended execution.
- Verify that it is eligible for resumption.
- Wake its retained future.
- Resume it at the correct suspension point.

A missing task must be treated as a scheduler invariant violation, not silently recreated.

## 6.6 Dead tasks

When `previous_dead` is true:

- Remove the previous task from the runnable and suspended registries.
- Cancel or dispose of its retained execution.
- Release scheduler-owned resources.
- Ensure no later wake-up can resume it.
- Ensure cancellation does not accidentally cancel another task.

This is particularly important because the JavaScript implementation uses `stackDropped()` to resolve a suspended stack with a special cancellation sentinel.

The native implementation must establish whether dropping a Wasmer execution future safely releases its suspended coroutine stack.

This behaviour must be proven with tests.

Do not assume Rust Future cancellation automatically guarantees all desired Wasmer resource-cleanup semantics.

## 6.7 Scheduler invariants

The following must always hold:

1. A Linux task has at most one active guest execution.
2. A task cannot be both running and suspended.
3. A completed task cannot be resumed.
4. A cancelled task cannot be resumed.
5. A task identifier cannot accidentally refer to another task's future.
6. A task switch cannot lose the previous task's execution context.
7. Every scheduler wake-up must correspond to a valid state transition.
8. Scheduler state must remain consistent after a guest trap.
9. No task may be permanently stranded because its wake-up signal was lost.
10. All task resources must eventually be released.

---

# 7. WASI Host Imports

Implement the WASI imports used by the current kernel.

The agent must first produce a complete import inventory from the actual compiled kernel artifact.

Do not rely solely on the JavaScript source comments.

For every import, record:

- Module name.
- Function name.
- Wasm parameter types.
- Wasm return types.
- Whether the function is synchronous or asynchronous.
- Whether it accesses guest memory.
- Whether it may block.
- Its error semantics.
- Its implementation status.

## 7.1 Priority imports

### `clock_time_get`

Implement the clock sources required by Unkernel.

Preserve the expected clock semantics.

Use a monotonic host clock for monotonic guest time.

Use wall-clock time for realtime.

Avoid precision or integer-overflow mistakes.

### `random_get`

Use a cryptographically secure operating-system random source.

Do not use a predictable pseudo-random generator.

### `fd_write`

Implement guest-to-host console output.

Support the iovec structure used by WASI.

Validate guest memory bounds.

Do not retain guest-memory pointers across asynchronous suspension.

### `fd_read`

Implement console input.

It must support an asynchronous input source without blocking the executor.

### `poll_oneoff`

Implement the event polling semantics needed by the kernel.

Support the clock and file-descriptor event types actually used by the current kernel.

Use asynchronous timers and channels.

The implementation must correctly handle:

- Multiple subscriptions.
- Timeout expiration.
- Readable input.
- Immediate completion.
- Zero-timeout polling.
- Cancellation.
- Guest memory bounds.
- Correct event counts and error codes.

### `sched_yield`

Provide a cooperative scheduling point.

It must yield to the host executor without unnecessarily blocking the runtime.

### `proc_exit`

Implement the exit behaviour used by the current kernel.

Preserve the exit codes and distinctions between normal halt, panic, and fatal failure.

Once the kernel exits, pending guest tasks must not continue executing.

### `args_sizes_get` and `args_get`

Implement command-line argument handling.

### Initrd and filesystem imports

Implement the subset used by the current Unkernel build.

The first implementation may use a read-only initrd.

Do not claim full host filesystem support until the corresponding path and file operations are implemented and tested.

## 7.2 Import compatibility policy

Every import must be in one of three categories:

- Implemented and tested.
- Explicitly unsupported.
- Not required by the selected initial boot configuration.

Unknown imports must cause a descriptive initialization error.

Never silently register dummy imports that return success without performing the requested operation.

---

# 8. Guest Memory Safety

This section is mandatory.

The native backend will access guest-controlled memory through Wasmer.

Incorrect memory handling can cause corruption, crashes, or security vulnerabilities.

## 8.1 Memory access abstraction

Create a dedicated guest-memory abstraction.

It should provide checked operations such as:

```rust
read_bytes(ptr, len)
write_bytes(ptr, data)
read_u32(ptr)
read_u64(ptr)
write_u32(ptr, value)
write_u64(ptr, value)
```

These are illustrative methods.

All pointer arithmetic must be checked.

All ranges must be validated against the current guest memory size.

The implementation must account for the actual memory model of the selected kernel artifact.

## 8.2 No borrowed guest-memory references across await

Do not hold borrowed slices, raw pointers, or references into Wasmer guest memory across an `.await` boundary unless the Wasmer API explicitly guarantees their validity and the code can prove the required aliasing and lifetime conditions.

Preferred pattern:

1. Read guest data into owned Rust memory.
2. Release the Wasmer memory borrow.
3. Perform asynchronous operations.
4. Reacquire guest memory.
5. Validate the destination range again.
6. Write the result.

This applies especially to `poll_oneoff`, input operations, and filesystem operations.

## 8.3 Memory growth

The implementation must establish whether the current kernel memory can grow.

If it can, cached memory views must not be assumed valid after growth.

The runtime must either:

- Reacquire memory views after operations that may grow memory; or
- Enforce and document a memory configuration that prevents growth.

Do not use stale memory views.

## 8.4 Integer correctness

The Wasm module may use 32-bit pointers, 64-bit pointers, or different memory configurations.

Do not assume JavaScript `number` semantics when porting integer values to Rust.

Use the correct Wasm types.

Handle unsigned and signed conversions deliberately.

Test high-bit values and boundary conditions.

---

# 9. JIT Integration

## 9.1 Initial policy

Disable the JIT capability in the first native implementation.

The native import corresponding to:

`kw_host_jit_caps`

must report that JIT support is unavailable.

The guest should therefore use the interpreter.

This must be verified against the actual kwemu JIT capability contract.

Do not simply omit the import if the kernel expects it.

## 9.2 Future JIT implementation

A subsequent implementation may use Wasmer's native APIs to:

1. Compile generated WebAssembly modules.
2. Instantiate them.
3. Import the kernel's memory.
4. Import the required function table.
5. Resolve the generated function.
6. Install the function reference into the appropriate table slot.
7. Restore the original stub when a slot is freed.

Before enabling the JIT, prove:

- Correct memory sharing.
- Correct table compatibility.
- Correct function signatures.
- Correct reference lifetime.
- Correct slot replacement.
- Correct slot restoration.
- Correct behaviour when compilation fails.

Do not claim JIT support based solely on successfully compiling a standalone module.

---

# 10. Initial Kernel Boot

The first meaningful end-to-end milestone is booting the existing Unkernel Linux kernel under Wasmer.

## 10.1 Artifact selection

Inspect the actual build output.

Determine whether the initial runtime will use:

- `vmlinux.wasm`
- `vmlinux32.wasm`
- `unkernel.wasm`
- Another generated module or bundle.

Do not assume the packaged JavaScript artifact and the native Wasmer artifact have identical module structure.

Inspect:

- Imports.
- Exports.
- Memory declarations.
- Table declarations.
- Shared-memory requirements.
- Memory64 requirements.
- Start functions.
- Required host features.

Document the selected artifact.

## 10.2 First boot configuration

Start with:

- One CPU.
- JIT disabled.
- A small memory allocation.
- Existing bundled or known-good initrd.
- A serial console.
- No optional display or audio devices.
- No SMP.
- No snapshot restore.

The first boot must reach a recognizable Linux userspace shell.

A successful WebAssembly instantiation is not a successful Unkernel boot.

## 10.3 Boot acceptance criteria

The following must be demonstrated:

1. Wasmer loads the actual kernel module.
2. All required imports are resolved.
3. The module instantiates successfully.
4. The kernel start function executes.
5. Linux initializes its memory management.
6. Linux initializes its scheduler.
7. The kernel reaches userspace.
8. The init process starts.
9. The console produces expected output.
10. A user can execute at least one command.
11. The system can shut down without leaving orphaned tasks.

Record a complete boot log.

---

# 11. Host Services and Device Support

The native backend must eventually support the same host-facing capabilities as the JavaScript implementation.

Do not attempt to port everything in the first scheduler milestone.

Create a compatibility matrix.

| Subsystem | Initial priority | Requirement |
|---|---:|---|
| Console output | P0 | Required for boot and diagnostics |
| Console input | P0 | Required for interactive shell |
| Clock and timers | P0 | Required for scheduling and WASI |
| Randomness | P0 | Required for guest operation |
| Initrd | P0 | Required for userspace boot |
| Block devices | P1 | Persistent guest storage |
| Filesystem mounts | P1 | Host filesystem integration |
| Networking | P1 | Guest internet access |
| DNS | P1 | Name resolution |
| Vsock | P1 | Host/guest communication |
| Snapshot and restore | P2 | Persistent execution state |
| Display | P2 | Optional graphical output |
| Input devices | P2 | Keyboard and mouse |
| Sound | P3 | Optional |
| Virtio GPU | P3 | Optional |
| JIT | P2 | Performance optimization |
| SMP | P2 | Multi-CPU guest execution |

Priority is relative to the first native backend, not a claim about the importance of the feature overall.

## 11.1 Device implementation strategy

Use the JavaScript device implementations as behavioural references.

Port each device behind a Rust interface.

Keep the Linux guest ABI unchanged.

The device layer should not become tightly coupled to the scheduler implementation.

## 11.2 Networking

The first networking implementation should provide a clearly defined guest-to-host network path.

The implementation must document:

- Guest interface configuration.
- MAC address handling.
- DHCP behaviour.
- DNS behaviour.
- TCP connection handling.
- UDP support.
- Outbound connection restrictions.
- Inbound connection behaviour.
- Resource cleanup.

Do not expose arbitrary host networking privileges to guest code.

The native runtime must enforce host-side networking policy.

## 11.3 Storage

Support a block-device abstraction.

At minimum:

- Read operations.
- Write operations.
- Flush operations.
- Device size reporting.
- Correct error handling.
- Resource cleanup.

Persistent storage must not be silently treated as ephemeral storage.

---

# 12. Runtime Interface

The Rust runtime should initially support both:

1. A command-line interface for local development.
2. A programmatic Rust API for integration with a control plane.

## 12.1 CLI

Proposed interface:

```bash
unkernel-wasmer run \
  --kernel ./unkernel.wasm \
  --initrd ./initrd.cpio.gz \
  --memory 512 \
  --cpus 1 \
  --console stdio \
  --jit false
```

The exact flags can change.

The CLI must:

- Validate input paths.
- Validate configuration.
- Report boot progress.
- Display guest console output.
- Return a meaningful exit status.
- Handle Ctrl+C.
- Shut down the guest cleanly where possible.

## 12.2 Programmatic API

Expose a Rust API conceptually similar to:

```rust
pub struct UnkernelConfig {
    pub kernel: PathBuf,
    pub initrd: Option<PathBuf>,
    pub memory_mib: usize,
    pub cpus: usize,
    pub jit: bool,
}

pub struct UnkernelRuntime {
    // Runtime-owned state.
}

impl UnkernelRuntime {
    pub async fn create(
        config: UnkernelConfig,
    ) -> Result<Self>;

    pub async fn boot(&mut self) -> Result<()>;

    pub async fn shutdown(&mut self) -> Result<()>;
}
```

This is a proposed interface, not a requirement to use these exact signatures.

Avoid exposing internal Wasmer types to all callers unless necessary.

---

# 13. Control Plane Integration

The native runtime must be usable by an external control plane.

The first implementation should not embed Lauren or any specific application framework inside the Wasmer runtime.

Keep the runtime independent.

A later service can expose an HTTP or RPC interface.

Suggested architecture:

```text
                Lauren Control Plane
                         |
                    HTTP / RPC
                         |
                  Runtime Manager
                         |
               Worker Process Manager
                         |
              +----------+----------+
              |          |          |
           Worker 1   Worker 2   Worker 3
              |          |          |
           Wasmer     Wasmer     Wasmer
           Instance   Instance   Instance
              |          |          |
           Linux VM   Linux VM   Linux VM
```

Each worker must have a clear lifecycle:

- Created.
- Starting.
- Running.
- Stopping.
- Stopped.
- Failed.

The control plane must not be responsible for managing individual Linux task switches.

That responsibility belongs entirely inside the native runtime.

## 13.1 Process isolation

For cloud deployment, prefer a separate operating-system process per tenant or VM initially.

Use appropriate OS-level isolation:

- Dedicated unprivileged user.
- Filesystem restrictions.
- CPU limits.
- Memory limits.
- Process-count limits.
- File-descriptor limits.
- Network restrictions.
- Execution timeouts.
- Resource cleanup.

WebAssembly isolation is useful, but it must not be treated as a complete substitute for host process isolation.

The cloud worker must not have unrestricted access to the host filesystem or network.

## 13.2 Protocol

The initial control-plane protocol should support:

- Create instance.
- Boot instance.
- Send console input.
- Receive console output.
- Read status.
- Stop instance.
- Retrieve exit information.

Do not implement a complex distributed scheduler in this project.

---

# 14. Testing Strategy

Testing is a primary deliverable.

The implementation is not complete when the code compiles.

## 14.1 Unit tests

Required unit-test categories:

### Runtime

- Engine creation.
- Compiler configuration.
- Module loading.
- Invalid module rejection.
- Missing import rejection.
- Export lookup.
- Store initialization.

### Async host functions

- Immediate completion.
- Pending future.
- Future wake-up.
- Error propagation.
- Cancellation.
- Multiple independent async operations.

### Scheduler

- New task creation.
- Existing task resumption.
- Multiple suspended tasks.
- Task completion.
- Task destruction.
- Invalid task identifiers.
- Invalid state transitions.
- Guest traps.
- Wake-up ordering.
- Scheduler shutdown.

### Guest memory

- Valid reads.
- Valid writes.
- Out-of-bounds reads.
- Out-of-bounds writes.
- Integer overflow.
- Invalid alignment where relevant.
- Memory growth.
- Pointer conversion boundaries.

### WASI

- Clock.
- Randomness.
- Console output.
- Console input.
- Polling.
- Timer expiration.
- Yield.
- Exit.
- Argument handling.

## 14.2 Integration tests

The following must be tested against the actual Unkernel kernel artifact:

1. Module instantiation.
2. Kernel boot.
3. Initrd loading.
4. Console output.
5. Interactive shell.
6. Basic commands.
7. Multiple Linux processes.
8. Fork and exit.
9. Wait.
10. Signals.
11. Timers.
12. Sleep.
13. Repeated task switching.
14. Graceful shutdown.

Use deterministic test scripts where possible.

## 14.3 Task-switch stress test

Build a guest-side workload that creates multiple Linux processes.

Each process should:

- Perform CPU work.
- Yield or sleep.
- Perform I/O.
- Exit.
- Report a unique result.

Run the workload repeatedly.

Check that:

- All expected processes complete.
- Exit codes are correct.
- No process hangs.
- No task is resumed after destruction.
- No scheduler invariant is violated.
- No guest trap occurs.

Run at least 10,000 guest task lifecycle operations in the stress configuration.

## 14.4 Cancellation tests

Explicitly test:

- Cancelling a suspended task.
- Cancelling a task waiting on a timer.
- Cancelling a task waiting on input.
- Cancelling a task during shutdown.
- Cancelling a task while another task is running.
- Repeated task destruction.
- Late wake-up after task destruction.

The runtime must not leak execution futures or resume destroyed tasks.

## 14.5 Regression tests

The existing JavaScript implementation must continue passing its relevant tests.

The native implementation must not modify existing JavaScript behaviour merely to simplify Rust integration.

---

# 15. Benchmarking and Evidence Requirements

The project must produce measurable evidence.

Do not make performance claims without benchmark results.

## 15.1 Baseline

Record the existing JavaScript implementation's performance before implementing the native backend.

Use the same:

- Kernel artifact.
- Initrd.
- Guest memory size.
- Guest workload.
- Host machine.
- CPU configuration.
- Compiler optimization settings where applicable.

Record the Node.js version and host WebAssembly engine.

## 15.2 Required benchmarks

### A. Boot time

Measure:

- Runtime process startup.
- Wasmer engine initialization.
- Module compilation or loading.
- Module instantiation.
- Kernel start.
- Userspace shell readiness.

Report each stage separately.

### B. Task switching

Measure:

- Guest task switches per second.
- Average switch latency.
- Median latency.
- p95 latency.
- p99 latency.
- Maximum latency.

Use a workload that produces real Linux task switches.

### C. Process lifecycle

Measure:

- Fork.
- Exit.
- Wait.
- Fork plus exit plus wait.

Use repeated trials.

### D. Syscalls

Measure representative operations:

- `getppid`.
- `read`.
- `write`.
- `clock_gettime`.
- `nanosleep`.

### E. CPU workload

Measure a CPU-bound guest workload.

This helps distinguish scheduler overhead from kwemu execution performance.

### F. Memory

Measure:

- Runtime resident memory.
- Guest memory allocation.
- Suspended task overhead.
- Memory growth under sustained task creation.
- Memory after task destruction.

### G. Concurrency

Measure throughput and resource consumption as the number of Linux processes increases.

Do not confuse Linux processes with Wasmer worker threads.

## 15.3 Benchmark methodology

Every benchmark must:

- Include warm-up runs.
- Use repeated measurements.
- Report sample count.
- Report median and tail latency.
- Identify the machine and OS.
- Identify the compiler and runtime versions.
- Record relevant configuration.
- Preserve raw measurements.
- Be runnable by another developer.

Store machine-readable output in JSON or CSV.

Do not cherry-pick the best run.

## 15.4 Performance acceptance

The first release does not need to outperform the JavaScript implementation.

Correctness comes first.

However:

- There must be no unexplained performance regressions.
- Scheduler overhead must be measured.
- Memory growth must be understood.
- The benchmark results must identify major bottlenecks.
- Performance claims must be supported by raw data.

The implementation report must clearly distinguish measured results from estimates.

---

# 16. Observability

Add structured tracing.

The runtime should support diagnostic events for:

- Engine initialization.
- Module compilation.
- Instance creation.
- Kernel boot.
- Task creation.
- Task switching.
- Task suspension.
- Task resumption.
- Task cancellation.
- Task completion.
- WASI operations.
- Guest traps.
- Runtime shutdown.

Avoid logging every scheduler event at normal production log levels.

Provide configurable trace levels.

## 16.1 Runtime metrics

Expose at least:

```text
runtime_boot_duration_seconds
runtime_instance_count
runtime_guest_memory_bytes
runtime_task_count
runtime_task_switches_total
runtime_task_suspensions_total
runtime_task_resumptions_total
runtime_task_cancellations_total
runtime_guest_traps_total
runtime_host_errors_total
runtime_jit_enabled
```

Metric names may be adjusted to match the chosen telemetry library.

The runtime must expose enough information to diagnose a stuck guest without requiring a debugger.

---

# 17. Security and Reliability

The cloud deployment use case makes this section essential.

## 17.1 Guest isolation

Treat guest input as untrusted.

Validate:

- Guest pointers.
- Guest memory lengths.
- Device requests.
- Filesystem paths.
- Network destinations.
- Console input.
- Runtime configuration.

## 17.2 Host resource limits

Each guest must have configurable limits for:

- Guest memory.
- CPU usage.
- Wall-clock runtime.
- Open files.
- Network connections.
- Disk usage.
- Number of guest tasks where appropriate.

A guest must not be able to consume unlimited host resources.

## 17.3 Runtime failures

The runtime must distinguish:

- Normal shutdown.
- Guest panic.
- Guest trap.
- Host import failure.
- Wasmer runtime failure.
- Scheduler invariant violation.
- Host resource exhaustion.
- Administrative termination.

Do not convert every failure into a successful exit code.

## 17.4 Cleanup

When a guest exits:

- Cancel outstanding asynchronous operations.
- Drop suspended guest executions.
- Close devices.
- Flush persistent storage where appropriate.
- Release memory.
- Close network connections.
- Remove temporary files.
- Report the final exit state.

Cleanup must be idempotent.

---

# 18. SMP Strategy

SMP is explicitly out of scope for the first working implementation.

However, the architecture must be designed so it can be added later.

The existing JavaScript implementation runs secondary CPUs using additional instances and shared memory.

A native implementation must investigate:

- Wasmer Store ownership.
- Shared WebAssembly memory.
- Cross-instance memory access.
- Thread safety.
- Atomic operations.
- CPU affinity.
- Interrupt delivery.
- Per-CPU task execution.
- Shared device state.

Do not assume a Wasmer Store can be shared freely between threads.

Do not use unsafe cross-thread access to force SMP support.

Before implementing SMP, produce:

`docs/architecture/native-smp.md`

It must document the proposed model, constraints, and a working shared-memory proof of concept.

---

# 19. Snapshot and Restore Strategy

Snapshot support is not required for the first boot milestone.

However, the native backend should not make snapshot support impossible.

The agent must investigate:

- Whether guest linear memory can be copied safely.
- How suspended execution contexts are represented.
- Whether task stacks can be serialized.
- Whether Wasmer supports restoring a suspended execution.
- Whether device state can be captured independently.
- Whether snapshots require all Linux tasks to reach a consistent point.

Do not claim that copying WebAssembly linear memory is sufficient to snapshot a running Unkernel instance.

A snapshot must account for host-side execution state as well as guest memory.

---

# 20. Implementation Phases

The implementation must be delivered in separate, reviewable phases.

Do not attempt a giant one-shot port.

## Phase 0 — Repository and API reconnaissance

Deliverables:

- Inspect the current repository.
- Enumerate kernel imports and exports.
- Inspect the existing JSPI implementation.
- Verify Wasmer version and API features.
- Identify the required kernel artifacts.
- Produce the import compatibility matrix.
- Produce the initial architecture document.

Acceptance:

- All relevant source files inspected.
- All kernel imports enumerated.
- All high-risk assumptions documented.
- No production code changes required.

## Phase 1 — Wasmer async feasibility spike

Deliverables:

- Minimal Rust Wasmer project.
- Native Engine and Store.
- Async host function.
- Async guest function invocation.
- Suspend/resume experiment.
- Three-task switching experiment.
- Cancellation experiment.
- Feasibility report.

Acceptance:

- Async host import works.
- Guest execution suspends.
- Guest execution resumes correctly.
- Multiple task executions behave as required, or a proven alternative is documented.
- Cancellation behaviour is understood.
- No unsafe assumption is left undocumented.

This phase is a hard gate.

## Phase 2 — Native runtime bootstrap

Deliverables:

- Rust runtime crate.
- Wasmer engine initialization.
- Kernel module loading.
- Import registry.
- Store and instance initialization.
- Export lookup.
- Basic CLI.

Acceptance:

- Actual Unkernel module loads.
- All required imports are resolved.
- Instance creation succeeds.
- Runtime errors are descriptive.
- Browser implementation remains unchanged.

## Phase 3 — Single-CPU scheduler

Deliverables:

- Task registry.
- Task state machine.
- Scheduler event model.
- `wasm_switch_to`.
- New task support.
- Existing task resumption.
- Dead task cleanup.
- `sched_yield`.

Acceptance:

- Three-task switching test passes.
- Stress test passes.
- No task resumes twice.
- No task is resumed after destruction.
- Scheduler does not deadlock under the test workload.

## Phase 4 — WASI and kernel boot

Deliverables:

- Required WASI imports.
- Clock and timer implementation.
- Console input and output.
- Initrd support.
- `poll_oneoff`.
- `proc_exit`.
- JIT capability disabled.
- Actual kernel boot.

Acceptance:

- Linux boots.
- Userspace starts.
- Interactive shell works.
- Basic commands work.
- Multiple Linux processes execute.
- Graceful shutdown works.

## Phase 5 — Host devices

Deliverables:

- Block device.
- Persistent disk.
- Filesystem integration.
- Networking.
- DNS.
- Vsock.

Acceptance:

- Each supported device has integration tests.
- Device failures propagate correctly.
- Resources are released on shutdown.
- Unsupported features are explicitly documented.

## Phase 6 — Performance and hardening

Deliverables:

- Benchmark suite.
- Raw benchmark output.
- Runtime metrics.
- Structured tracing.
- Resource limits.
- Security review.
- Operational documentation.

Acceptance:

- Benchmarks are reproducible.
- Memory behaviour is understood.
- No known scheduler leaks.
- Host resource limits are enforced.
- Failure handling is tested.

## Phase 7 — SMP, JIT and advanced features

Deliverables:

- Native SMP feasibility report.
- Shared-memory proof of concept.
- Native JIT investigation.
- Snapshot/restore investigation.
- Implementation plans for approved features.

These features must not be enabled without separate evidence and acceptance tests.

---

# 21. Engineering Standards

## 21.1 Code quality

Follow the existing repository conventions.

For Rust:

- Use stable Rust unless a specific Wasmer requirement dictates otherwise.
- Use `cargo fmt`.
- Use `cargo clippy`.
- Use `cargo test`.
- Avoid unnecessary `unsafe`.
- Document every unsafe block.
- Keep public APIs documented.
- Use structured errors.
- Avoid excessive trait abstraction.
- Avoid global mutable state.
- Keep runtime ownership explicit.

## 21.2 Error handling

Do not use `unwrap()` or `expect()` in runtime paths unless the invariant is genuinely impossible to violate and the reason is documented.

All host errors must be distinguishable from guest traps.

Do not swallow errors in async tasks.

Every spawned task must have a defined error-reporting path.

## 21.3 Documentation

Required documentation:

```text
docs/
├── architecture/
│   ├── native-runtime.md
│   ├── wasmer-async-feasibility.md
│   ├── scheduler.md
│   ├── import-compatibility.md
│   ├── native-smp.md
│   └── security.md
│
├── development/
│   ├── building-native-runtime.md
│   ├── running-tests.md
│   └── benchmarking.md
│
└── operations/
    ├── deployment.md
    └── resource-limits.md
```

Only create documents when the corresponding content is ready.

## 21.4 Git workflow

Use separate feature branches.

Suggested branches:

```text
feat/wasmer-async-spike
feat/native-runtime-bootstrap
feat/native-task-scheduler
feat/native-wasi
feat/native-kernel-boot
feat/native-devices
feat/native-benchmarks
```

Keep commits logically grouped.

Do not mix unrelated refactoring into the native runtime implementation.

Do not modify upstream-owned files unnecessarily.

---

# 22. Definition of Done

The native backend is considered to have achieved its first meaningful release only when all of the following are true:

### Runtime

- [ ] Rust runtime builds.
- [ ] Wasmer native backend is configured.
- [ ] Actual Unkernel module loads.
- [ ] Required imports are registered.
- [ ] Kernel instance is created.

### Async execution

- [ ] Async host functions work.
- [ ] Async guest calls work.
- [ ] Suspended guest executions resume correctly.
- [ ] Multiple independently suspended tasks work.
- [ ] Task cancellation is correct.
- [ ] No scheduler deadlock occurs in stress tests.

### Linux

- [ ] Linux kernel boots.
- [ ] Userspace starts.
- [ ] Console output works.
- [ ] Console input works.
- [ ] Basic commands execute.
- [ ] Multiple processes execute.
- [ ] Fork and wait work.
- [ ] Graceful shutdown works.

### Quality

- [ ] Unit tests pass.
- [ ] Integration tests pass.
- [ ] Stress tests pass.
- [ ] Existing JavaScript tests remain unaffected.
- [ ] No unexplained resource leaks.
- [ ] No undocumented unsafe code.
- [ ] Benchmark suite exists.
- [ ] Raw benchmark results are committed or attached to the implementation report.

### Documentation

- [ ] Architecture is documented.
- [ ] Import compatibility is documented.
- [ ] Known limitations are documented.
- [ ] Build instructions are documented.
- [ ] Runtime usage is documented.

---

# 23. Mandatory Agent Instructions

The coding agent must follow these instructions.

## 23.1 Research before implementation

Do not start by writing the scheduler.

First inspect:

- The current Unkernel source.
- The current kernel artifact.
- The Wasmer Rust API.
- The Wasmer async implementation.
- The existing JSPI lifecycle.

Verify the actual APIs against the selected Wasmer version.

Do not rely on old blog snippets if the current crate documentation differs.

## 23.2 Prove difficult assumptions

The following must be experimentally verified:

1. Wasmer supports the required async host imports.
2. Guest functions can suspend and resume.
3. Multiple suspended executions can coexist in the required Store and instance configuration.
4. Task switching can be driven deterministically.
5. Destroying a suspended task releases its execution resources.
6. Async host operations do not retain invalid guest-memory references.
7. The actual Unkernel module can be instantiated with the native backend.

For each experiment, provide source code, test output, and a written conclusion.

## 23.3 Do not fake functionality

Do not:

- Return success for unimplemented device imports.
- Pretend that a module instantiation is a successful Linux boot.
- Claim SMP support without an SMP test.
- Claim JIT support when the interpreter is being used.
- Claim snapshot support when only guest memory is copied.
- Claim cancellation works without testing task destruction.
- Claim production isolation based solely on WebAssembly sandboxing.

## 23.4 Stop when the architecture is disproven

If the Wasmer API cannot safely support the proposed scheduler model:

1. Stop the implementation at the feasibility gate.
2. Record the exact failing experiment.
3. Explain the underlying limitation.
4. Investigate Wasmer's context-switching facilities.
5. Propose an alternative architecture.
6. Do not introduce undocumented unsafe code to force the original design to work.

A technically honest negative result is more valuable than an unreliable implementation.

## 23.5 Report evidence, not confidence

At the end of each phase, provide:

- What was implemented.
- What was tested.
- Exact commands used.
- Test results.
- Benchmark results where applicable.
- Known limitations.
- Remaining risks.
- Relevant commit hashes.

Distinguish clearly between:

- Implemented.
- Tested.
- Experimentally demonstrated.
- Planned.
- Unsupported.

---

# 24. Expected Final Deliverables

The implementation agent must ultimately provide:

1. A native Rust/Wasmer runtime.
2. A working CLI.
3. A programmatic Rust API.
4. A native Linux task scheduler implementation.
5. WASI host imports.
6. A working Unkernel Linux boot.
7. Interactive console support.
8. Initial host-device support.
9. Unit and integration tests.
10. Task-switching stress tests.
11. Reproducible benchmarks.
12. Architecture documentation.
13. A compatibility matrix.
14. A security and isolation report.
15. A list of remaining limitations.

The first release should be described accurately as a native single-CPU Unkernel runtime.

Do not market it as full parity with the JavaScript runtime until the relevant devices, SMP, JIT, snapshots and other capabilities have been implemented and verified.

---

# 25. Final Architectural Recommendation

The recommended implementation path is:

```text
Existing Unkernel Linux WebAssembly module
                  |
                  |
          Native Wasmer Engine
                  |
                  |
          Async Host Functions
                  |
                  |
          Native Rust Scheduler
                  |
                  |
       Retained Guest Execution Futures
                  |
                  |
          Linux Task Scheduling
```

The central design idea is to let Wasmer own WebAssembly execution and suspension while Rust owns the host-side scheduling and lifecycle coordination.

The Linux kernel remains responsible for deciding which Linux task should run.

The native runtime is responsible for making the corresponding guest execution context runnable.

This separation is essential.

The project should first prove that the Wasmer execution model can preserve the task-stack semantics Unkernel currently obtains through JSPI.

Once that is demonstrated, the rest of the implementation becomes a structured port of the existing host runtime.

**The immediate implementation target is Phase 0 and Phase 1. Do not begin the full runtime port until the feasibility report demonstrates that the async execution and task-lifecycle requirements can be met.**
