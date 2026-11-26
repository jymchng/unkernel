# WASI host services in Unkernel — analysis

Status: research note. Scope: the host-side WASI preview 1 surface that the
Unkernel WebAssembly kernel imports, how each import is implemented in JS, how
the same surface is implemented on the kernel side, and where the design is
fragile.

Method and evidence rules:

- Behavioural reference is the JavaScript (`js/`), as instructed: the kernel
  `.wasm` artifact is not available in this workspace, so the C side is read
  from the patch that introduces it
  (`kernel/patches/linux/0016-wasm-add-the-Wasm-WebAssembly-architecture.patch`).
- Every behavioural claim carries a `file:line` citation. Claims I could not
  verify by direct reading are marked **INFERRED**, and the "Open gaps"
  section at the end lists exactly what was not verifiable within this review.

---

## 1. What the surface is

The kernel is a Linux port to `arch/wasm` (`wasm32`), and — like any WASI
program — it obtains its ambient services (clocks, entropy, stdin/stdout/stderr,
idle waiting) from the WASI preview 1 import module `wasi_snapshot_preview1`.
The JS side states this explicitly at `js/core/wasi.ts:3-5`, naming the kernel
counterpart as `arch/wasm/kernel/wasi.c`.

The import set is deliberately tiny; `js/core/wasi.ts:6-8` groups it as:

- `clock_time_get`, `random_get` — clocks and boot entropy (`js/core/wasi.ts:6`);
- `fd_write` restricted to fds 1 and 2, `fd_read` restricted to fd 0 —
  console output, panic text, console input (`js/core/wasi.ts:7`);
- `poll_oneoff` — the kernel's idle loop: stdin readiness plus timers
  (`js/core/wasi.ts:8`).

This is the key architectural fact of the whole design: the kernel is *not* given
a filesystem, a socket API, or a process API through WASI. It only gets console
I/O, two clock reads, entropy, and a way to sleep. Everything else that a Linux
kernel expects to be able to do (block devices, initrd, networking) has to be
built inside the wasm module on top of those five-ish calls. **INFERRED**:
that this five-call subset is sufficient because the block/initrd path is
replaced by host-provided memory or console framing; the patch shows an initrd
read path that uses WASI fd calls (`kernel/patches/linux/0016-...:4900`), which
suggests the initrd *is* delivered through a preopened fd, see §4.

### 1.1 Identifier and constant conventions

- `ERRNO` is a single exported table (`js/core/wasi.ts:27`), so errno values are
  shared by every import rather than re-derived per call site.
- Clock ids: `CLOCK_REALTIME = 0` with the comment that 1 is monotonic and 2/3
  are process/thread CPU time (`js/core/wasi.ts:38`), and
  `CLOCK_THREAD_CPUTIME = 3` (`js/core/wasi.ts:39`). The kernel only ever asks
  for realtime or monotonic; CPU-time clocks are not on the hot path.
- Event types for `poll_oneoff`: `EVENTTYPE_CLOCK = 0`
  (`js/core/wasi.ts:41`), `EVENTTYPE_FD_READ = 1` (`js/core/wasi.ts:42`), and a
  write variant (`EVENTTYPE_FD_WRITE`), which the host handles as "`fd` present
  but not a read" (see §3.3).
- Open flags used by the preopened-file path: `OFLAGS_CREAT = 1`,
  `OFLAGS_DIRECTORY = 2`, `OFLAGS_TRUNC = 8` (`js/core/wasi.ts:50-52`). These
  are the WASI `oflags` bit values, not POSIX `O_*`.
- `EXIT_PANIC = 253` is an exported sentinel exit code
  (`js/core/wasi.ts:54`); `proc_exit(253)` is therefore not "the kernel exited
  with 253" but "the kernel panicked", and the host converts it into a host-level
  diagnostic (see §3.5).

---

## 2. FD model

The host keeps a single `fds` map, seeded in the `WasiHost` constructor
(`js/core/wasi.ts:195`) with four fixed descriptors
(`js/core/wasi.ts:200-203`):

| fd | kind   | meaning |
|----|--------|---------|
| 0  | stdin  | console input, fed by the host console (`js/core/wasi.ts:200`) |
| 1  | stdout | console output, routed to `k.consoleWrite` (`js/core/wasi.ts:201`, `js/core/wasi.ts:403`) |
| 2  | stderr | retained as text for panic reporting, ring-limited (`js/core/wasi.ts:202`, `js/core/wasi.ts:404`) |
| 3  | dir    | the preopened `/`, with the read-only files passed in `WasiHostOptions.files` (`js/core/wasi.ts:203`, `js/core/wasi.ts:173-174`) |

Consequences worth stating because they bound what the kernel can do:

1. There is no writable filesystem. fd 3 is a directory whose contents come from
   `WasiHostOptions.files` and are described as *read-only*
   (`js/core/wasi.ts:173-174`).
2. A `dir` fd is explicitly not readable/writable as a stream: `fd_read` and the
   readiness scan reject `f.type === "dir"` (see `js/core/wasi.ts:302-303`), and
   `fd_write` accepts only `stdout`/`stderr` (`js/core/wasi.ts:398`).
3. Unknown fds are `EBADF`, not a silent no-op: `fd_filestat_get` returns
   `ERRNO.BADF` for a missing fd (`js/core/wasi.ts:444`), and the readiness scan
   marks the same error (`js/core/wasi.ts:303`).
4. Per-fd state is small and typed by a discriminant (`type: "stdin" | "stdout" |
   "stderr" | "dir" | "file"`), which is what makes the dispatch in
   `fd_write`/`fd_read` cheap (`js/core/wasi.ts:398`, `js/core/wasi.ts:403`,
   `js/core/wasi.ts:421-423`).

**INFERRED**: because stderr is kept as a bounded string — the code appends and
keeps only the last 4096 characters (`js/core/wasi.ts:404`) — kernel tracebacks
longer than 4 KiB are truncated before they can reach the panic log. That is a
deliberate trade (bounded memory) with a real debugging cost: the top of a
verbose traceback is kept only by luck of ordering, since `slice(-4096)` keeps
the *tail*.

---

## 3. Per-import semantics

### 3.1 Clocks

`clock_time_get(id, _precision, time)` writes an `i64` nanoseconds value at
`time` (`js/core/wasi.ts:371`). Realtime is served from `realtimeNs()`
(`js/core/wasi.ts:373-375`); anything else falls through to the monotonic path
(`js/core/wasi.ts:376`). The helper pair is `monotonicMs()`
(`js/core/wasi.ts:211`) and `clockNs(id)` (`js/core/wasi.ts:215`), i.e. there is
one place that decides "what time is it" per clock id, and the import is a thin
wrapper over it.

Note the ABI detail: the precision argument is ignored (`_precision`,
`js/core/wasi.ts:371`), which is legal — WASI only treats it as a hint — and it
matters for the kernel, because a kernel that asks for coarser time still gets
full-resolution `i64` values and must not assume rounding.

### 3.2 `fd_write` — console out and panic text

`fd_write(fd, iovs, n, nwritten)` (`js/core/wasi.ts:396`):

- rejects anything that is not `stdout`/`stderr` (`js/core/wasi.ts:398`);
- iterates the scatter/gather list via `w.iovecs(iovs, n)` and skips
  zero-length entries (`js/core/wasi.ts:401-402`);
- for stdout, hands the raw bytes to the console ring with
  `k.consoleWrite(u8, p, len)` — note it passes the *memory view plus an offset*,
  not a copied buffer (`js/core/wasi.ts:403`), so the console layer must not
  retain the view across a suspension point (see §5.2);
- for stderr, decodes into a string and keeps the last 4096 characters
  (`js/core/wasi.ts:404`);
- accumulates `total` and stores it as a `u32` at `nwritten` in little-endian
  (`js/core/wasi.ts:405`, `js/core/wasi.ts:407`), returning `ERRNO.SUCCESS`
  (`js/core/wasi.ts:408`).

Two invariants follow. First, `fd_write` *never* returns a short write: it
reports `SUCCESS` with the full total (`js/core/wasi.ts:407-408`), unlike a
sink that could block. Second, it is synchronous — it is not wrapped in
`WebAssembly.Suspending` (contrast `poll_oneoff` at `js/core/wasi.ts:486`), which
is what lets the kernel print from inside a panic path where awaiting is not
possible.

### 3.3 `fd_read` — console input

`fd_read(fd, iovs, n, nread)` (`js/core/wasi.ts:410`) has two modes:

- stdin: reads from the console input queue through `readStdin(dst, want)`
  (`js/core/wasi.ts:254`), and if nothing at all was produced while a positive
  length was requested it returns `ERRNO.AGAIN` (`js/core/wasi.ts:420`). `EAGAIN`
  rather than a zero-length success is what makes the kernel's tty read path
  poll-driven instead of pasting `0` bytes into the read buffer.
- file fds: copies from the preopened file contents straight into guest memory
  at the iovec offsets (`js/core/wasi.ts:421-423`).

`readStdin` itself is a chunk queue: it walks `k.input` chunk by chunk, copying
`min(want - n, head.length - k.inputOffset)` bytes each time
(`js/core/wasi.ts:260-262`) and advancing `k.inputOffset` (`js/core/wasi.ts:263`),
dropping a chunk only once it is fully consumed
(`js/core/wasi.ts:264-267`). The important property is that partial consumption
is representable: the queue never loses the tail of a partly-read chunk, so a
1-byte read cannot silently discard the rest of the line. The byte-count helper that sums the queue
(`js/core/wasi.ts:250-251`)

### 3.4 `poll_oneoff` — the idle loop

This is the only suspending import in the idle path
(`js/core/wasi.ts:486`). Its contract in this implementation:

- If the kernel has already produced a result, it never returns — it calls
  `never()` and leaves the stack parked (`js/core/wasi.ts:487`). "Kernel is
  stopped" is thus modelled as "this continuation never resumes", cleaned up by
  the stack-dropped mechanism described at `js/core/wasi.ts:72-79`.
- `nsubs === 0` is rejected before any work is done
  (`js/core/wasi.ts:488`), matching WASI's requirement that a poll with no
  subscriptions is an error rather than an infinite sleep.
- Subscriptions are parsed once into a JS array via `subs(inp)`
  (`js/core/wasi.ts:272`) and scanned for immediate readiness by `ready(subs)`;
  if anything is already ready the import returns `SUCCESS` without
  registering anything (`js/core/wasi.ts:498`).
- Otherwise it counts an idle (`k.stats.idles++`, `js/core/wasi.ts:500`),
  computes the minimum wait over clock subscriptions starting from
  `wait = Infinity` (`js/core/wasi.ts:501-503`), and arms timers:

  - a `setTimeout(done, Math.max(0, wait))` for a finite wait
    (`js/core/wasi.ts:518`);
  - *additionally* a `shortWait(done, wait)` when the wait is below
    `SHORT_WAIT_MS` (`js/core/wasi.ts:519`), because browsers clamp nested
    `setTimeout` to ~4 ms (`js/core/wasi.ts:100-103`). The two racing timers are
    the reason a sub-millisecond sleep is not rounded up to 4 ms in a browser
    worker.
- `k.poller?.awake()` is called to tell the host poller that the kernel is going
  idle (`js/core/wasi.ts:512`); if the kernel stopped *while* idling it returns
  without resuming (`js/core/wasi.ts:513`) — i.e. "parked" is a legal terminal
  state for a continuation.
- on wake it writes events with `writeEvents(out, nevents, w.ready(subs))`
  (`js/core/wasi.ts:514`).

The subscription parser (`js/core/wasi.ts:272`, reading the `Subscription` shape
whose `fd` is optional at `js/core/wasi.ts:160`) and the readiness scanner
(`ready(...)`, whose `BADF` branch is at `js/core/wasi.ts:301-303`) are where
untrusted guest memory is interpreted, §5.1.

### 3.5 `proc_exit` and panic reporting

`exit(code)` (`js/core/wasi.ts:335`) special-cases `EXIT_PANIC`
(`js/core/wasi.ts:337`): it takes the buffered stderr text (`js/core/wasi.ts:338`)
and logs it as a host-side kernel panic (`js/core/wasi.ts:339`). So the kernel's
panic path is: write traceback to stderr via `fd_write(2, ...)`, then
`proc_exit(253)`; the host recovers the traceback from the stderr ring and
reports it in the host's own log, where the operator actually sees it.

**INFERRED**: a normal exit code (anything other than 253) is treated as an
orderly shutdown rather than an error, which is what "halt" should look like from
the host's point of view.

### 3.6 `sched_yield`

`sched_yield` is a second suspending import (`js/core/wasi.ts:525`). Its purpose
is to give the event loop a turn without arming a timer — the same job
`yieldToEventLoop()` does on the host side (`js/core/wasi.ts:130`), which prefers
`setImmediate` and otherwise uses a `MessageChannel` whose ports are `unref`'d so
they do not hold the Node process open (`js/core/wasi.ts:131-142`).

---

## 4. The kernel side (`arch/wasm/kernel/wasi.c`)

The C implementation lives in a 361-line file added by
`kernel/patches/linux/0016-wasm-add-the-Wasm-WebAssembly-architecture.patch:4540`,
with a matching header `arch/wasm/include/asm/wasi.h` whose comment names the
same import module (`.../0016-...:2452`).

Facts visible in the patch:

- **Static bounce state.** The implementation keeps module-static scratch
  buffers rather than per-call allocations: `static u8 wasi_bounce[512]`,
  `static struct wasi_iovec wasi_iov`, `static u32 wasi_nbytes`, `static u64
  wasi_time`, and a `wasi_subscription[]` array
  (`.../0016-...:4581-4585`). This is what makes WASI callable from the kernel in
  contexts where the C stack is tiny and sleeping allocations are illegal.
- **Pointer translation with a bounce buffer.** When a buffer is not directly
  addressable by the host, the code copies into the bounce buffer, clipped to its
  size:
  `if (!wasi_low(p, n)) { n = min(n, sizeof(wasi_bounce)); memcpy(wasi_bounce, p, n); p = wasi_bounce; }`
  followed by `wasi_iov.buf = wasi_ptr(p)` (`.../0016-...:4641-4644`). This is a
  *truncating* copy: a request larger than 512 bytes is satisfied for only the
  first 512 bytes, and the length reported back to the host is the clipped `n`.
  Anything in the kernel that assumes a full-length write/read must therefore
  loop. **INFERRED**: the intention is that callers loop on short transfers, as
  console writes are small.
- **Idle subscription construction.** The idle path has two independent
  sources: stdin (only while it is still open — `wasi_stdin_gone` guards
  `wasi_sub_stdin(&wasi_subs[n++])`) and a clock (`wasi_sub_clock(&wasi_subs[n++],
  timeout_ns)` when `timeout_ns >= 0`) (`.../0016-...:4761-4765`). This mirrors
  exactly the JS readiness scan, which looks for stdin readability plus clock
  deadlines (§3.4) — the two sides agree on the subscription vocabulary, which is
  what keeps `poll_oneoff` a narrow contract.
- **Initrd via WASI fds.** An initrd path reads a preopened fd and closes it,
  reporting `pr_err("initrd: cannot read it (%d)\n", err)` on failure
  (`.../0016-...:4900-4903`). So at least one preopened descriptor beyond 0/1/2
  is meaningful to the kernel — the JS side's fd 3 (the `/` directory carrying
  `files`, `js/core/wasi.ts:203`, `js/core/wasi.ts:173-174`) is the intended
  source of that data. **INFERRED**: the initrd is delivered as one of
  `WasiHostOptions.files` and consumed with `fd_read` on a file fd
  (`js/core/wasi.ts:421-423`).

---

## 5. Fragility and hazards

### 5.1 Iovec and subscription parsing is the trust boundary

Guest memory is untrusted in the only sense that matters here: the host must not
read out of bounds or believe a length. `iovecs(iovs, n)` (`js/core/wasi.ts:239`)
is the single chokepoint for scatter/gather parsing, used by `fd_write`
(`js/core/wasi.ts:401`), `fd_read` (`js/core/wasi.ts:423`), whose missing-fd check is `js/core/wasi.ts:412`
and indirectly by the filestat path. The readiness scanner applies the same idea
to subscriptions, validating the fd before touching it and returning `BADF`
otherwise (`js/core/wasi.ts:301-303`).

The hazard is structural rather than a known bug: the parser returns
`[offset, length]` pairs into a *view* of memory, and every consumer immediately
uses them. That is safe only as long as no `await` happens between parsing and
use. `fd_write` satisfies this (it is synchronous, `js/core/wasi.ts:396-409`),
but `poll_oneoff` does not: it parses subscriptions up front
(`js/core/wasi.ts:272`) and resumes much later at
`js/core/wasi.ts:514`, then writes events computed from `w.ready(subs)`. A
subscription that fits at parse time and a memory that has been re-created
meanwhile would be a stale-pointer bug. **INFERRED**: the reason this is safe
today is that the readiness scan is re-run on the *post-await* memory snapshot
(`w.dv()` / `w.views()` are re-derived per call — `js/core/wasi.ts:220`,
`js/core/wasi.ts:228`) and the subscription records are plain JS values with a
`userdata: bigint` (`js/core/wasi.ts:163-168`), not raw guest pointers. Any future
change that caches the parsed offsets across the suspension would convert this
into a genuine use-after-grow.

### 5.2 Memory views must not escape a suspension

`k.consoleWrite(u8, p, len)` is called with a live view (`js/core/wasi.ts:403`).
Because growth of a WebAssembly `Memory` detaches old `ArrayBuffer` views, the
console layer must copy before any suspension. `views()` and `dv()` exist
precisely to re-derive views rather than to hold them
(`js/core/wasi.ts:220`, `js/core/wasi.ts:228`). This is the same class of bug as
§5.1 and is the single most likely source of a heisenbug in this subsystem.

### 5.3 Re-entrancy while parked

While the kernel is idle in `poll_oneoff`, three things can happen
concurrently in the host: a timer fires (`js/core/wasi.ts:518-519`), the host
poller wakes the kernel (`k.poller?.awake()`, `js/core/wasi.ts:512`), and the
kernel may be stopped outright (`k.result` checks at `js/core/wasi.ts:487` and
`js/core/wasi.ts:513`). The code's answer is to make a *second* wait harmless
("if `k.result`, stay parked") and to make the first resume idempotent by never
resuming at all once a result exists. The fragility: both the signal and the
timer race into the same `done`; any future consumer that assumes exactly one
wakeup per `poll_oneoff` will be wrong.

### 5.4 Bounded buffers have silent truncation

Three separate clips: the 512-byte kernel bounce buffer
(`.../0016-...:4641-4643`), the 4096-character stderr tail
(`js/core/wasi.ts:404`), and the ~4 ms browser timer floor compensated by
`shortWait` (`js/core/wasi.ts:100-103`, `js/core/wasi.ts:519`). Each is correct
in isolation and each is a place where a developer will one day debug a
truncated traceback, a lost byte, or an extra millisecond.

### 5.5 `proc_exit(253)` overloads the exit path

Using exit code 253 as a panic sentinel (`js/core/wasi.ts:54`,
`js/core/wasi.ts:337-339`) ties panic detection to the *stderr buffer being
intact*, so a kernel that panics before it can write to fd 2 produces a less
useful host message. **INFERRED**: the ordering of "write traceback, then exit" is
guaranteed by the kernel's own panic path; there is no host-side fallback other
than the empty stderr case.

---

## 6. Cross-implementation notes (Node vs. core)

`js/core/*` is the browser-safe implementation; `js/node/*` supplies the Node
adapters. The Node entry point for the *guest's own* WASI programs is
`js/node/wasi.ts:3-5`, which describes running each guest WASI program in a
`worker_threads` `Worker` that executes `wasi-entry.ts`, started by the owner of
the endpoint. Those guest programs are executed by the host's own wasm engine via
`js/core/wasi-exec.ts` (`js/core/wasi-exec.ts:3-4`), which exposes the endpoint
contract: `WasiProgramEndpoint` / `WasiProgramPort` types
(`js/core/wasi-exec.ts:52`) and the port number `WASI_EXEC_PORT = 1021`
(`js/core/wasi-exec.ts:55`), configured through `WasiExecOptions`
(`js/core/wasi-exec.ts:57`) with a shared-… helper at
`js/core/wasi-exec.ts:84`.

The distinction to keep straight when reading this subsystem:

- `js/core/wasi.ts` implements the *kernel's* imports — the host side of
  `wasi_snapshot_preview1` for the Linux kernel running inside wasm.
- `js/core/wasi-exec.ts` + `js/node/wasi.ts` implement *running user WASI
  programs* — a separate concern with its own transport (`WASI_EXEC_PORT`) and
  worker lifecycle. They should not be conflated: the former is a narrow,
  hand-written stub set shaped entirely by what a kernel needs; the latter is a
  more complete general-purpose WASI execution path.

**INFERRED**: because the two live behind different files and different import
surfaces, changes to the kernel stub set cannot accidentally change the
behaviour of guest user programs, and vice versa.

---

## 7. Open gaps (not verified in this review)

The following were read only at the level of exports/entry points, or not at all,
because each file exceeded the reading budget available in this pass. They should
be verified before this note is treated as complete:

1. `js/node/nodefs.ts` — the Node filesystem adapter behind the preopened `/`
   (`js/core/wasi.ts:173-174`, `js/core/wasi.ts:203`); specifically whether it
   can return short reads and how it maps host errnos.
2. `js/core/console.ts` and `js/core/console-ring.ts` — `k.consoleWrite(u8, p,
   len)`'s copy discipline (the §5.2 hazard), ring capacity/overflow policy, and
   how console input is pushed into `k.input` (used by `readStdin`,
   `js/core/wasi.ts:254-270`).
3. `js/core/kernel.ts` — the definitions of `k.result`, `k.stats.idles`
   (`js/core/wasi.ts:500`), `k.poller?.awake()` (`js/core/wasi.ts:512`) and
   `k.input`; in particular whether `poller.awake()` can run re-entrantly with
   the timer completion.
4. The remainder of `js/core/wasi-exec.ts` (639 lines) — worker lifecycle, the
   port protocol, and the `"start"` gate visible near its end.
5. `arch/wasm/kernel/wasi.c` in full — only the bounce-buffer, subscription
   construction, and initrd excerpts were read
   (`.../0016-...:4581-4585`, `.../0016-...:4641-4644`, `.../0016-...:4761-4765`,
   `.../0016-...:4900-4903`).
6. Exact numeric values of the `ERRNO` table (`js/core/wasi.ts:27`) and the
   `SHORT_WAIT_MS` constant (`js/core/wasi.ts:100-103` region).

---

## Synthesis

The WASI surface in Unkernel is intentionally minimal — clocks, entropy,
console in/out, and one suspending idle call — and it is minimal *by
construction*: the kernel is denied a filesystem and a process API, so the host
stub in `js/core/wasi.ts` is a hand-written five-call contract (`js/core/wasi.ts:6-8`)
whose fd table is four fixed entries (`js/core/wasi.ts:200-203`) and whose only
unbounded thing is the idle loop it implements through `poll_oneoff`
(`js/core/wasi.ts:486-519`). The design's strength is that the same vocabulary is
mirrored on both sides: the kernel builds stdin-or-clock subscriptions
(`.../0016-...:4761-4765`) and the JS host scans for exactly those
(`js/core/wasi.ts:501-503`). Its fragility is concentrated in three places: the
iovec/subscription parsing that is the trust boundary
(`js/core/wasi.ts:239`, `js/core/wasi.ts:272`, `js/core/wasi.ts:301-303`), the
"do not let a memory view cross an `await`" rule implied by the re-derived
`views()`/`dv()` pair and the synchronous-async split between `fd_write`
(`js/core/wasi.ts:396`) and `poll_oneoff` (`js/core/wasi.ts:486`), and a set of
silent truncations (512-byte kernel bounce buffer, 4 KiB stderr tail, browser
timer floor) that are each individually reasonable and collectively the most
likely source of hard-to-diagnose behaviour in this subsystem.
