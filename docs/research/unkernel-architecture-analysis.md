# Unkernel — Architecture Analysis

Status: research note derived from the working tree at this commit. The
companion document `docs/architecture/import-compatibility.md` covers the
kernel ⇄ host ABI in detail and lists the compatibility risks; this one covers
how the system is put together.

## 1. What the project is

Unkernel runs a **Linux kernel as a WebAssembly module** and gives it a host
environment made of JavaScript (browser workers or Node) instead of real
hardware. The kernel is not a stub or a unikernel rewrite: it is an upstream
Linux tree with a new architecture, `arch/wasm`, carried as `kernel/patches/linux/*.patch`
(56 patches at this commit). The `wasm` architecture supplies the things an
architecture normally supplies — boot, traps, context switch, mm, time, IRQ and
a handful of paravirtual drivers — while every device is implemented *outside*
the module, in `js/core/`.

Repository map (top level):

| Path | Role |
| --- | --- |
| `kernel/patches/linux/` | the port: `0016-wasm-add-the-Wasm-WebAssembly-architecture.patch` is the substrate (arch/wasm, ~5.7k lines of that patch alone); `0027` parks every task and resumes it on a fresh stack; `0037` adds SMP; the rest are drivers and follow-ups (`kwblk`, `kwshm`, `kwfb`, `kwinput`, `kwsnd`, `kwvirtio`, 9p, sysrq, and SMP variants of each) |
| `kernel/patches/llvm/` | toolchain patches so the kernel can be built with stock LLVM for wasm32/wasm64 |
| `include/kw_emu.h` | the in-kernel ABI of the *emulated CPU* (JIT tier): `struct kw_cpu`, `struct kw_regs`, decoded-code cache, `jit_busy`, TLB-flush coordination (`include/kw_emu.h:6-7`, `:63-64`) |
| `src/` (Zig) | `libkwemu.zig`, `src/emu` (JIT core), `src/cpu`, `src/a64`, `a64_classify.zig` — the emulator/JIT that translates foreign-ISA code into wasm |
| `js/` | the host: `js/core/` (kernel façade, imports, devices, JIT host, snapshots), `js/node.ts`, `js/web*.ts` (platform entries), `js/cli.ts`, `js/worker-*.ts` |
| `test/` | behavioural suites (`api.test.ts`, `block.test.ts`, `distro.test.ts`, `audio.test.ts`, `gl-gpu.test.ts`, a64 fuzz/coverage runners) |
| `docs/`, `.agents/` | design docs; `.agents/kernel.md`, `.agents/kwemu.md`, `.agents/js.md` are the subsystem-level references |

## 2. Layering

```
            ┌────────────────────────────── js/cli.ts, js/node.ts, js/web*.ts ─────────┐
            │  platform entry points: fetch/compile the .wasm, pick worker or main    │
            └───────────────────────────────┬──────────────────────────────────────────┘
                                            │  createKernel()  (js/core/instance.ts)
                    ┌───────────────────────┴─────────────────────┐
                    │  Kernel  (js/core/kernel.ts)                 │  façade: config, boot,
                    │   imports() → env / unkernel / wasi_snapshot │  IRQs, console, snapshot,
                    └───┬─────────┬──────────┬──────────┬──────────┘  traps
                        │         │          │          │
                 wasi.ts   drivers (block,  jit.ts    cpu.ts  ── secondary CPUs, same
                 (WASI     net, display,    (kwemu    (SMP)      module + shared memory
                 subset)   evdev, sound,     host)
                           vsock, gl, va…)
```

* **`js/core/instance.ts`** — the public seam. It exports `CreateKernelOptions`,
  `BootProgress`, `InstanceStats`, `VsockOption`, `WorkerOption`, and
  `createKernel()` / `createKernelInWorker()` (the worker path lives in
  `js/core/worker.ts`, imported at `js/core/instance.ts:34`). Its header states
  the division of labour: `createKernel()` loads, compiles and boots a kernel and
  attaches to its console, and the entries (`node.ts`, `web.ts`) bind it to their
  platform (`js/core/instance.ts:3-5`). Driver options are a flat set of keys on
  the options object (`block`, `jit`, …).
* **`js/core/kernel.ts`** (1293 lines) — the `Kernel` class (`js/core/kernel.ts:328`).
  It owns the memory, the instance, the console ring, the input queue, IRQ state
  and the snapshot hooks; `imports()` (`:1060-1146`) is where the whole host ABI
  is materialised.
* **`js/core/wasi.ts`** (537 lines) — the WASI preview 1 subset and the idle
  mechanism (see §5).
* **`js/core/cpu.ts`** (338 lines) — a secondary CPU: another instance of the
  same module on the same shared memory, with its own imports
  (`js/core/cpu.ts:1-6`); it shares the console by writing into a shared ring
  and keeps panic text on CPU 0 (`js/core/cpu.ts:230-233`).
* **`js/core/jit.ts`** — host half of the JIT tier (`js/core/jit.ts:3-5`), a
  `JitHost` attached to the instance (`js/core/cpu.ts:333`), with per-CPU
  mirrors of the counters because another CPU has its own host object
  (`js/core/kernel.ts:455-457`).
* **`js/core/snapshot.ts`** — the shape of `Kernel.snapshot()` and
  `KernelConfig.restore`, plus the `commit`/`hold` options
  (`js/core/kernel.ts:81-83`).

## 3. Boot path

1. Entry point (`js/node.ts` / `js/web*.ts`) resolves the artifact and calls
   `createKernel()`.
2. `createKernel()` compiles the module and constructs a `Kernel`, which builds
   the import object (`js/core/kernel.ts:1060-1146`) and instantiates. The
   import object is exactly three modules: `env` (only `memory`,
   `js/core/kernel.ts:1126`), `unkernel`, and `wasi_snapshot_preview1`
   (`js/core/kernel.ts:1127-1128`); any other module is treated as a kernel bug
   (`js/core/kernel.ts:1131`).
3. The kernel consumes its command line and initrd through `wasm_setup_cmdline`
   / `wasm_load_initrd` (declared in `arch/wasm/include/asm/wasm.h`, patch
   `0016`), brings up consoles, mounts root, and starts `/sbin/init`.
4. Boot progress is reported through `BootProgress` (`js/core/instance.ts`), and
   the console is attached immediately so early text is never lost.
5. Memory may be 32-bit (`wasm32`, the default) or 64-bit (`wasm64`): the host
   reads the memory and its type *at call time* because `boot()` may retry with
   the other kind (`js/core/kernel.ts:455-457`), and `js/core/support.ts` probes
   the engine with two tiny hand-written modules (`(module (memory i64 0))` and
   its 32-bit twin, `js/core/support.ts:20-30`).

## 4. Execution model: tasks, JSPI, SMP

The hard part of running Linux in wasm is that Linux assumes it can switch
stacks at any point, while a wasm module has one linear stack per instance and
cannot yield from the middle of a call without JSPI.

Unkernel's answer is a **host-assisted context switch**:

* The kernel calls `wasm_switch_to(prev, next, is_new, prev_dead)`, declared in
  raw wasm assembly as `.functype wasm_switch_to(iLONG, iLONG, i32, i32) -> (iLONG)`
  (`0016-...patch:3308`) so the 64-bit task pointers survive unlowered.
* On the host this function is `new WebAssembly.Suspending(...)`
  (`js/core/kernel.ts:1087`): the running task's stack is suspended, and the
  host resolves with the task that later switches *back*. Nothing is copied —
  each task keeps its own wasm stack, and the `iLONG` return value tells the
  kernel which task it is now running.
* A task that has never run has no stack yet; the kernel starts it on a fresh
  wasm stack through an **export**, `ret_from_fork`, which the host wraps in
  `WebAssembly.promising` (`js/core/cpu.ts:329-334`). A missing export is fatal
  with an explicit message (`js/core/cpu.ts:330`).
* Patch `0027` ("park every task and resume it on a fresh stack") is what makes
  this uniform: there is no privileged "first" stack shape.
* Trap handling is shared: a trap that arrives while a CPU is already exiting is
  dropped, otherwise it is posted to CPU 0 (`js/core/cpu.ts:201-206`), and the
  `STACK_DROPPED` sentinel covers a task whose stack is gone.

**SMP** (`0037`, plus the per-driver SMP patches) is the same trick applied
again: `wasm_cpu_count()` and `wasm_cpu_start(cpu, idle)` are imported
(`0037-wasm-SMP.patch:796`) and answered by `k.cpus` / `startCpu()` on the host
(`js/core/kernel.ts:1075-1076`). Each additional CPU is a *second instance of
the same module over the same shared memory* (`js/core/cpu.ts:1-6`) — which is
why shared memory is not an optimisation here but the mechanism.

**Interrupts** are a shared bitmask, not a wasm feature. The host raises bits
(`raiseIrq()`, `setIrqBits()`, `clearIrqBits()`, `js/core/kernel.ts:492-511`)
using the fixed numbering `IRQ_CONSOLE 1`, `IRQ_NET 2`, `IRQ_SYNC 4` (exported
for other modules), `IRQ_INPUT 5`, `IRQ_VSOCK 6`, `IRQ_SHM 7`, `IRQ_SNAPSHOT 8`
(`js/core/kernel.ts:51-66`), and the kernel drains them in `wasm_poll_irqs()`.

## 5. Waiting, time and the WASI subset

An idle kernel must block somewhere, and inside wasm that somewhere is the host.
`js/core/wasi.ts` provides the 14 WASI imports the kernel actually uses
(`imports()` at `js/core/wasi.ts:346`), all returning wasm `i32` errno values
from a hand-written `ERRNO` table:

* clocks (`clock_time_get`, realtime written as a BigInt at
  `js/core/cpu.ts:209-213`; monotonic = `performance.now() + monoOffset`,
  `js/core/wasi.ts:210-213`), `random_get`, args/environ (`args_sizes_get`,
  `args_get`, …), and `proc_exit` for power-off/halt/restart.
* a **bespoke fd table** (`js/core/wasi.ts:436-441`, `:410`) rather than POSIX
  fds: fd 1 is the console ring and fd 2 is CPU 0's host (panic text)
  (`js/core/cpu.ts:230-233`). Unknown fds are `ERRNO.BADF`.
* `poll_oneoff` as the idle primitive (`js/core/wasi.ts:495-497`), which doubles
  as the transport pump in worker mode (`js/core/wasi.ts:378-380`) and writes
  32-byte event records by hand (`js/core/wasi.ts:322-326`).
* the timing model is browser-shaped: nested `setTimeout` is clamped to ~4 ms in
  Chrome and Safari workers, measured 2026-11-24 and documented at
  `js/core/wasi.ts:100-104`, so the host schedules around that floor instead of
  assuming sub-millisecond sleeps.

## 6. Devices are host objects

Every device follows the same pattern: a class in `js/core/*.ts` that exposes an
`imports()` record, merged into the `unkernel` module by
`Kernel.imports()` (`js/core/kernel.ts:1115-1128`), and driven by an IRQ bit
from §4. Observed members of that set: `block`, `net`, `display`,
`evdev`, `sound`, `vsock` (with Vulkan-over-vsock on port 1021 and
`kw_drv_video.so` for libva, `js/core/instance.ts:250-261`), plus `gl`/`gl-gpu`,
`gl-stream`, `va`, `vk`. A name a driver module forgot is replaced with a
throwing stub and recorded in `missing` (`js/core/kernel.ts:1135-1139`) — the
seam where drift shows up.

Driver/kernel pairs on the kernel side: `kwblk` (block), `kwshm` (shared
memory), `kwfb` (lazy framebuffer read by the JS side), `kwinput`
(keyboard/mouse/tablet), `kwsnd` (ALSA playback), `kwvirtio`, 9p, and `sysrq`
(passive keyboard observation) — see the patch subjects in
`kernel/patches/linux/`.

## 7. The JIT tier (kwemu)

Unkernel can also execute foreign-ISA code inside the guest — that is what
`src/` and `include/kw_emu.h` are for. The contract (`include/kw_emu.h:6-7`)
puts *all* mutable state in kernel-owned structures (`struct kw_cpu`,
`struct kw_regs` normally inside the task), because the host has no per-CPU
storage of its own. Emitted code lives in a decoded-code cache, and
`jit_busy` / `flush_all` describe the window in which one CPU compiles while
another may skip waiting for a TLB flush (`include/kw_emu.h:63-64`).

The host half is `js/core/jit.ts`, whose header names the counterpart
`src/emu/jitcore.zig` (`js/core/jit.ts:3-5`); it is attached to the instance
with `jit.attach(ex)` (`js/core/cpu.ts:333`) and mirrors its counters per CPU
(`js/core/kernel.ts:455-457`). JIT callbacks are themselves `unkernel` imports
(`kw_host_jit_caps`, `kw_host_jit_free`, `0016-...patch:2620-2622`), and a host
with no JIT returns 0 from `kw_host_jit_caps`, which is how the kernel degrades.

## 8. Snapshots

`js/core/snapshot.ts` defines what `Kernel.snapshot()` returns and what
`KernelConfig.restore` accepts, plus `commit`/`hold` (`js/core/kernel.ts:81-83`).
The kernel side is `wasm_snapshot_point(result, blocker, free_map, free_bits)`,
a suspending import (`js/core/kernel.ts:1083`): the kernel hands the host the
blocker task and a bitmap of free pages, and the host is free to persist the
whole linear memory. Restoring re-creates the instance from the same module and
resumes CPUs rather than starting them (`js/core/cpu.ts:36-38`, `resume?`), and
`IRQ_SNAPSHOT` (`js/core/kernel.ts:66`) is the notification bit.

## 9. Notable design decisions (and their costs)

1. **No host-owned CPU state.** Everything lives in guest memory, so a snapshot
   is "the linear memory" and the host is stateless between calls
   (`include/kw_emu.h:6-7`). Cost: the host must re-derive everything from
   pointers, and every host callback is a potential stale-pointer bug.
2. **One module, many instances.** SMP and the JIT reuse the same module
   (`js/core/cpu.ts:1-6`), so memory must be shared (and therefore
   `SharedArrayBuffer` + cross-origin isolation in browsers).
3. **Boot-time flexibility over assumptions.** The host sniffs the memory type
   at call time instead of hard-coding wasm32 (`js/core/kernel.ts:455-457`), and
   `js/core/support.ts` probes the engine with real one-line modules rather than
   feature-testing by `typeof`.
4. **Fail loudly, but late.** Unknown import modules throw immediately
   (`js/core/kernel.ts:1131`); unknown *names* are stubbed and only throw when
   called (`js/core/kernel.ts:1135-1139`).
5. **The ABI is documented in the kernel, not the host.** The authoritative
   signatures are the `__wasi_import()` / `__unkernel_import()` prototypes and
   the `.functype` assembly lines in `kernel/patches/linux/0016-...patch`; the
   host is the follower. `tools/extract-imports.py` re-derives the whole import
   surface from those sources, and `docs/architecture/import-compatibility.md`
   publishes the result.

## 10. Where to look next

* ABI and risk register: `docs/architecture/import-compatibility.md`.
* Scheduler/switch details: `.agents/kernel.md` (SMP section),
  `kernel/patches/linux/0027-*`, `0037-*`, and `js/core/cpu.ts`.
* JIT: `.agents/kwemu.md`, `include/kw_emu.h`, `src/emu/`, `js/core/jit.ts`.
* Host conventions: `.agents/js.md`.
* Behavioural proof: `test/api.test.ts`, `test/block.test.ts`,
  `test/distro.test.ts`, `test/gl-gpu.test.ts`.

## 11. Open questions

* `js/unkernel.wasm` is a dangling symlink to `vendor/build/bundle/unkernel.wasm`
  and `vendor/` is absent in this checkout, so nothing in these two documents has
  been checked against an actual import section. See R1 in the companion doc.
* Patch `0002` is marked `NOMERGE` (kbuild `mk_elfconfig` wasm support) and
  `0003` exists only to build with stock LLVM; both indicate the port still
  expects to land upstream pieces separately, which is where future drift is
  most likely to originate.
