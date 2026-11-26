# Native scheduler & host imports — adversarial review

Scope: `rust/unkernel-wasmer/src/scheduler/*.rs`, `src/imports/*.rs`,
`src/host/mod.rs`, `src/runtime/kernel.rs`, `src/memory/guest_memory.rs`.

Method: line-level reading of the driver loop, the switch protocol, the event
dispatch and the one import that carries the whole task-switching contract
(`wasm_switch_to`), plus targeted probes of the other imports. Every claim below
is tagged:

* **[verified]** — read directly in the source at the cited lines.
* **[conditional]** — a code path that is only reachable if the guest kernel
  drives the import a particular way (the kernel is a vendored wasm blob, so the
  reachability claim rests on how Linux's `schedule()` behaves, not on code I
  can read here).
* **[unverified]** — explicitly flagged as not fully checked in this pass.

All tests pass (`cargo test --release`), so nothing below is currently exercised
by the suite; that is part of the point.

---

## 0. The protocol as implemented (baseline for the findings)

`Scheduler::run` (mod.rs 144–201) **[verified]**:

```
loop {
    if shared.exit.is_some() { shutdown(); return Ok(exit); }
    match self.current {
        Some(id) => match self.poll_task(id) {
            Poll::Pending => {
                self.dispatch_events()?;          // 164
                if shared.exit.is_some() { continue; }
                if self.current == Some(id) {     // 168
                    self.notify.notified().await; // 171
                }
            }
            Poll::Ready(o) => self.handle_outcome(id, o)?,
        },
        None => {
            self.dispatch_events()?;              // 179
            if shared.exit.is_some() { continue; }
            if self.current.is_none() {
                if self.live_tasks() == 0 { /* Halt, code 0 */ }
                else { return Err(invariant("no runnable task, no pending event, ...")); }
            }
        }
    }
}
```

`wasm_switch_to` (imports/unkernel.rs 27–60) **[verified]**:

```
let (tx, rx) = oneshot::channel();
{ let mut state = shared.lock();
  if state.exit.is_some() || state.shutting_down { return Box::pin(pending()); }
  state.push(Switch { previous: prev, next, is_new: is_new != 0,
                      previous_dead: prev_dead != 0, wake: Some(tx) });
  state.wake_driver(); }
Box::pin(async move { rx.await.map_err(|_| RuntimeError::new("task {prev} was destroyed ...")) })
```

`dispatch_events` / `Switch` arm (mod.rs 330–407) **[verified]**, in order:

1. `stats.switches += 1`
2. **ROOT_TASK adoption**: if `!tasks.contains_key(&previous) && current == Some(ROOT_TASK)`
   → remove `ROOT_TASK`, rewrite `task.id = previous`, reinsert, `set_current(previous)`.
   (341–347)
3. if `previous_dead` → `destroy_task(previous, Cancelled, "previous_dead")`
   else → look up `previous`; require `state == Running`; transition to
   `Suspended`; **`task.wake = wake;`** (`wake` is `Option<WakeSlot>`). (348–368)
4. if `is_new` → optionally `destroy_task(next, Cancelled, "parked stack replaced
   by ret_from_fork")`, create `ret_from_fork(previous, next)` coroutine,
   `insert(next, ...)`, `stats.forks += 1` (369–386)
   else → look up `next`, require `Suspended`, transition to `Running`,
   `if let Some(wake) = task.wake.take() { let _ = wake.send(previous); }` (387–404)
5. `set_current(Some(next)); bump_live_tasks();` (405–407)

`Shared::wake_driver` = `driver_waker.wake_by_ref()` (events.rs 114–118), and the
driver's waker is `self.waker`, whose `Wake` impl calls `Notify::notify_one`
(mod.rs 63) **[verified]**.

---

## 1. Deadlocks around `notify.notified()`

### 1.1 The classic "wake between poll and await" is **not** a bug — and why

I looked specifically for the textbook lost-wakeup and it is handled correctly
on all three axes **[verified]**:

* **Drain-before-wait.** `dispatch_events()` (164) runs *before* the `await`, so
  any `Switch` queued by an import during the poll is consumed first.
* **Guarded wait.** The `await` is conditional on `self.current == Some(id)`
  (168). If the drain installed a new current task, the loop `continue`s and
  polls it instead of sleeping.
* **Permit semantics.** Every external wake goes through
  `Wake::wake → Notify::notify_one`, and `tokio::sync::Notify` stores a permit
  when there is no waiter, so a wake that lands while the driver is busy polling
  is not lost — the next `notified().await` returns immediately.

I also checked the reentrancy hazard of calling `wake_by_ref()` **while holding
the `Shared` mutex** (imports/unkernel.rs 31–45): `notify_one` never polls the
driver inline, and the whole runtime is single-threaded, so no deadlock on the
guard **[verified]**.

So the answer to "a wake arriving between polling and `notified()`" is: safe.

### 1.2 `wake_driver()` is not tied to an event push

`Shared::wake_driver()` is a **public** method that only pokes the waker
(events.rs 114–118) **[verified]**. Nothing in the type system or in a debug
assert ties "wake the driver" to "there is something in `events`". `Notify`
keeps exactly **one** permit, so two `wake_driver()` calls without a
corresponding queue entry collapse into one.

Concrete failure scenario: any future host source that signals through
`wake_driver()` alone (a socket-ready notification, a signal handler, a
`Console` reader that stores data in a side channel and only pokes the waker)
is safe for the first poke and silently lost for the second one issued in the
same driver turn. The driver sleeps with data pending, forever.

Today every caller I found pushes an event first, so this is a **latent
contract bug, not an active one** — but it is undocumented, untested, and the
only thing standing between it and a hang is convention.

### 1.3 `switch_to` parks forever when `exit`/`shutting_down` is set

imports/unkernel.rs 31–34 **[verified]**: `if state.exit.is_some() ||
state.shutting_down { return Box::pin(pending::<...>()); }`.

The guest call then never returns. Recovery depends *entirely* on the
top-of-loop `exit` check (mod.rs 156–159). Two ways that can go wrong:

* **`shutting_down` without `exit`.** `shutting_down` is a separate flag on
  `Shared` (events.rs 101) **[verified]**. If any path ever sets
  `shutting_down = true` while the loop is still running and `exit` is `None`
  (e.g. a future re-entrant `shutdown()`, or `Drop` racing the driver), the
  polled task returns `Pending`, `dispatch_events` finds nothing, `current` is
  unchanged, and the driver parks on `notified()` with **no reachable wake
  source**. That is a silent, diagnostic-free hang.
* **`pending()` inside a dropped coroutine.** When `run()` does unwind, the
  never-completing future is dropped mid-`wasm_switch_to`; benign today
  (shutdown drops every stack anyway), but it means the import cannot be
  reasoned about independently of the shutdown path.

Fix shape: return an error `Result` (`RuntimeError::new("switching during
shutdown")`) instead of `pending()`, or set `exit` at the same time as
`shutting_down` and assert the invariant.

### 1.4 The `None` branch has an invariant, the `Some` branch has only silence

The `None` branch **errors** when there is no current task, no pending event and
`live_tasks() != 0` (mod.rs 195–198) **[verified]** — good. But the *only*
other place the driver can block, `notified().await` with `current ==
Some(id)`, has **no** equivalent check. Two guests produce an infinite hang
instead of that nice diagnostic:

* every live task is `Suspended` with `wake: Some(_)` because the task that was
  supposed to switch back to them has itself finished, been cancelled by
  `previous_dead`, or been replaced by `ret_from_fork` (which consumes the old
  stack and its wake slot without ever sending it — see 2.1);
* a task parks waiting for an external source that never fires (see 1.2).

The asymmetry looks accidental: the "cannot run" invariant was implemented for
the `current == None` case only. This is the single most valuable robustness fix
in the scheduler.

### 1.5 Self-switch (`next == previous`) aborts the VM **[conditional, high impact]**

There is **no** `previous == next` fast path anywhere in the `Switch` arm
**[verified by reading the whole arm, 330–407]**. Trace
`Switch { previous: A, next: A, is_new: false }`:

3. `A.state == Running` → `transition(Suspended)`, `A.wake = Some(tx)` ✔
4. `else` branch: `A.state != Suspended` → **`Err(invariant("wasm_switch_to to
   task A which is Suspended, not suspended"))`**

`dispatch_events` propagates that with `?`, so `run()` returns an error and the
VM tears down. `sched_yield()`/`schedule()` in Linux *do* re-elect the current
task when it is the only runnable one, so unless the JS/kernel glue filters
self-switches before calling the import, an ordinary `sched_yield()` on an
idle-otherwise system kills the runtime. The failure is also misleading: the
message compares the state against the state it was just set to.

Fix: at the top of the `Switch` arm, `if previous == next { if let Some(wake) =
wake { let _ = wake.send(previous); } continue; }` (keep the task `Running`).

---

## 2. Wake-slot races

### 2.1 `task.wake = wake;` silently drops a previous slot

mod.rs 363 **[verified]**. The assignment overwrites an `Option<WakeSlot>`
without checking. If the task already had a stored slot, its `Sender` is
dropped, and the corresponding parked `wasm_switch_to` receiver — if any frame
still holds it — resolves to `Err` and surfaces
`"task {prev} was destroyed while parked"` (imports/unkernel.rs 48–50) in a
task that was *not* destroyed.

By construction a `Running` task should never carry a live slot, so today this
is an assertion-shaped hole rather than a live bug: the overwrite converts a
scheduler invariant violation into silent memory reclamation and a bogus guest
error. Make it `debug_assert!(task.wake.is_none())` or return an invariant
error.

### 2.2 Wake sends are fire-and-forget, with no counter

mod.rs 401–403 **[verified]**: `if let Some(wake) = task.wake.take() { let _ =
wake.send(previous); }`. The result is discarded. `send` fails when the
receiver was already dropped (task cancelled, stack replaced by
`ret_from_fork`, coroutine dropped by `finish_task`). Whenever that happens a
resumption is silently lost, and a silently lost resumption is exactly the
state that produces the hang in 1.4. Add
`stats.wakes_dropped += 1` on `Err` so the counter is at least observable, and
assert the invariant instead of ignoring it.

### 2.3 Dead wake slot on the `is_new` path

mod.rs 371–376 **[verified]**: when `is_new` destroys an existing entry
("parked stack replaced by `ret_from_fork`"), the dropped `Task` takes its
`wake: Some(tx)` with it. The `Sender` drop makes the parked receiver error.
That is correct *for the discarded stack*, but combined with 2.2 it means the
guest can observe a spurious "destroyed while parked" error from a task that
the kernel believes it merely re-forked. Worth a targeted comment and a unit
test (the current suite has three-task suspend/resume tests, but nothing that
exercises `is_new` over an already-suspended id).

### 2.4 Wake ordering vs. `set_current`

Order is: `wake.send(previous)` (402) → `set_current(Some(next))` (405). The
receiver is only polled later by the driver, so a oneshot's stored value makes
the ordering irrelevant **[verified]** — no race here.

### 2.5 Events queued while the driver sleeps are dispatched *after* the next poll

Mod.rs 161–171 **[verified]**: on wake the loop restarts at `poll_task(id)` and
only reaches `dispatch_events()` after that poll returns `Pending`. So a
`Switch` pushed by an external thread while the driver slept results in the
already-switched-away task being polled **once more**, in state `Running`, with
its switch already recorded. Today the extra poll just re-parks on the oneshot,
but it is a real ordering inversion: the scheduler polls a coroutine that has
already yielded. Moving `dispatch_events()` to the top of the loop (before the
poll) removes the whole class.

---

## 3. `ROOT_TASK` adoption

### 3.1 The heuristic is unvalidated

mod.rs 341–347 **[verified]**: any `Switch` whose `previous` is unknown, while
`current == Some(ROOT_TASK)`, renames the boot coroutine to that id:

```
if !self.tasks.contains_key(&previous) && self.current == Some(ROOT_TASK) {
    if let Some(mut task) = self.tasks.remove(&ROOT_TASK) {
        task.id = previous;
        self.tasks.insert(previous, task);
        self.set_current(Some(previous));
    }
}
```

Nothing checks that `previous` *is* the boot task. If the kernel ever reports a
switch away from an id the scheduler has never seen (id reuse after a cancelled
entry, an out-of-band task, or a future preemption event), the boot coroutine is
grafted onto the wrong id: the boot's Wasmer stack will later be resumed by a
switch to a foreign task, and the real boot task is orphaned inside the kernel.
The corruption is silent; the failure only surfaces much later as
`"wasm_switch_to from unknown task {previous}"` (354–356) or as a hang.

### 3.2 Adoption depends on `current == Some(ROOT_TASK)` at exactly the right moment

**Concrete leak scenario [verified path, conditional trigger]:** the boot id is
only learned from a `Switch`. `wasm_stack_drop(boot_real_id)` (imports/unkernel.rs
62–75) pushes `StackDrop { task }` and *does not* participate in adoption.
`destroy_task` on an unknown id logs "destroy: task already gone" and returns
`Ok(false)` (291–300) **[verified]**. So a `stack_drop` for the boot task issued
before the first `wasm_switch_to` is a no-op, and the boot coroutine (with its
whole Wasmer stack) survives until `shutdown()`.

Likewise `Exit { task }` carries the raw guest id and never triggers adoption;
it only matters for bookkeeping, but it means **three of the four event kinds
carry a task id that the scheduler may not be able to resolve**.

### 3.3 Adoption ordering vs. `previous_dead`

Adoption (341) runs before the `previous_dead` branch (348). For the first event
`Switch { previous: boot, previous_dead: true }` the boot coroutine is renamed
and then immediately destroyed as `Cancelled`, and `stats.suspensions` was
already incremented for it (364). Cosmetic, but it makes the counters lie about a
task that never ran.

### 3.4 Recommendation

Stop inferring the boot id. Either (a) have the glue call a cheap
`wasm_task_id(boot_id)` import (or pass the id to `_start`) and register it
before the first switch, or (b) apply adoption in `StackDrop`/`Exit` as well so
*any* first event teaches the scheduler the boot id, and (c) require
`task.state == Running` plus a `boot_adopted: bool` flag on the scheduler so
adoption can happen at most once.

---

## 4. Task lifecycle, stacks and table growth

### 4.1 Terminal tasks are never reclaimed

`finish_task` (283–290) **[verified]** clears `exec` and `wake` and transitions
to a terminal state, but leaves the entry in `tasks`. `destroy_task` (291–300)
returns `Ok(false)` and leaves the entry for already-terminal ids **[verified]**.
An entry is only removed by the `is_new` `destroy_task` path or by the
`insert(next, ...)` overwrite in the same arm (382–384).

Two consequences:

* **Unbounded growth.** A guest that churns short-lived tasks (every
  `fork`/`exec`/`exit` cycle) grows `self.tasks` monotonically for the life of
  the VM. Memory per entry is small but the map is never pruned.
* **O(n) per switch.** `bump_live_tasks()` (209–213) is called on **every**
  switch (407) and computes
  `self.tasks.values().filter(|t| !t.state.is_terminal()).count()`
  **[verified]**. With unpruned terminal entries this is O(total tasks ever
  created) per context switch, i.e. quadratic over a run. Fix both by removing
  the entry in `finish_task` and by maintaining a running live-task counter.

### 4.2 Id reuse of a finished task depends on `is_new`

If the kernel reuses the id of a finished task and switches to it with
`is_new = 1`, the `contains_key` → `destroy_task` → `Ok(false)` → `insert`
overwrite sequence recovers it (371–384) **[verified]**. With `is_new = 0` the
same id reaches the `else` branch and fails `task.state != Suspended` →
`Err(invariant("wasm_switch_to to task ... which is Completed, not suspended"))`.
So correctness under task-id reuse rests entirely on the guest always setting
`is_new` when a `task_struct` address is recycled. That is a real assumption to
document (and to assert on: a terminal state in the `else` branch deserves a
distinct, self-explaining error).

### 4.3 `poll_task` removes the task from the table while polling

`poll_task` (216–243) **[verified]** does `self.tasks.remove(&id)`, polls, then
re-inserts. Two notes:

* It is currently safe (nothing re-enters the table during a poll), but any
  future code that inspects `self.tasks` *during* a poll — or any accounting
  helper such as `live_tasks()` called from an import — would under-count by
  one, silently.
* **A panic inside the guest poll skips the re-insert** (243), so the running
  task's entry and its whole coroutine leak, and the id becomes permanently
  unknown, which then trips the "unknown task" invariants in section 3. Use a
  drop guard / `catch_unwind` around the poll to re-insert unconditionally.

---

## 5. Guest memory bounds

What I checked **[verified]**:

* `GuestMemory::check_range` (memory/guest_memory.rs 47–60) is the single bounds
  primitive and it is correct: `let end = addr.checked_add(len).ok_or(...)?;`
  with `"pointer overflow at 0x{addr:x}+0x{len:x}"`, then `if end > size { Err }`.
  Half-open `[addr, addr+len)` against a `u64` byte size, so a range ending
  exactly at the 4 GiB wasm32 limit is accepted and nothing above is. `read`
  (61+) goes through it.
* The file contains exactly **one** `checked_add`, **zero** `checked_mul` and
  **zero** `try_into` conversions; `size()` is returned as `u64`, so no
  truncation happens in the primitive itself.
* `poll_oneoff`'s timeout conversion **is** unguarded
  (imports/wasi.rs 165–166) **[verified]**: `wait = deadline.saturating_sub(now)`
  then `tokio::time::sleep(Duration::from_nanos(wait))`. A guest-supplied
  `deadline_ns` far in the future yields a `Duration` up to `u64::MAX` ns
  (≈ 584 years); `tokio::time::sleep` derives `Instant::now() + duration` and
  panics on `Instant` overflow. A two-line clamp (e.g. `wait.min(3600 s)`,
  re-arming afterwards) removes the panic.

What I did **not** fully audit **[unverified]**: every other import that
computes its own guest buffer pointer/length pairs (`fd_read`, `fd_write`,
`args_get`, `environ_get`, `path_open` and the rest of `wasi.rs`,
`wasi_sync.rs`, `devices.rs`). The primitive they *should* be using is sound, so
residual risk is concentrated in imports that hand-roll `as usize`/`as u32`
arithmetic around it. A mechanical grep for `as usize` / `as u32` inside
`src/imports` and a fuzz pass over the wasi surface is the recommended follow-up
rather than a finding I can assert here.

---

## 6. Liveness: blocking host waits stall the whole guest

`poll_oneoff` (imports/wasi.rs 118–181) **[verified]** awaits, *inside the
guest call*, either `tokio::time::sleep(...)` or
`input_ready.notified()`, looping until one fires:

```
loop { tokio::select! { _ = &mut sleep => break, _ = input_ready.notified() => break } }
...
None => { input_ready.notified().await; }   // clock-less subscription: wait forever
```

Because guest tasks are cooperative and single-threaded, this parks **every**
guest task for the duration of the timeout, and forever for a clock-less
subscription. A multi-process guest where one process sleeps or blocks on
`poll` freezes all others. This is not a deadlock in the Rust sense (a wake will
eventually arrive), but it defeats the entire point of the cooperative scheduler
and is indistinguishable from a hang to the guest.

`sched_yield` (imports/wasi.rs 79–90) **[verified]** has the same flavour from
the other direction: it pushes `SchedulerEvent::Yield { task }`, whose dispatch
arm only bumps `stats.yields` (mod.rs 411–414) **[verified]** — it does not make
the task runnable, does not change `current`, and does not wake anyone. The
actual "yield" is `tokio::task::yield_now().await`, i.e. a yield to the *tokio*
runtime, not to the guest scheduler. The net effect is one wasted event per call
plus a misleading event name in `events.rs` ("the guest voluntarily gave up the
CPU but stays runnable"). If anyone ever pairs the `Yield` event with parking,
section 1.4's hang becomes trivially reachable, because nothing sends that
task's wake slot.

---

## What I found nothing on

* **Lost wakeups between poll and `notified()`** — clean; see 1.1. I checked the
  drain-before-wait ordering, the `current == Some(id)` guard, `Notify` permit
  semantics, and the waker/mutex reentrancy of `wake_driver()` called under the
  `Shared` lock.
* **Guest memory bounds arithmetic in the central primitive** — clean; see §5.
* **Wake delivery ordering relative to `set_current`** — clean; the oneshot
  stores the value, ordering cannot lose it (2.4).
* **Double-destroy / destroying a live stack** — clean by construction:
  `wasm_stack_drop` only enqueues (imports/unkernel.rs 62–75), and
  `dispatch_events` runs only from the driver loop, after the polled task has
  been re-inserted, so a coroutine is never dropped from inside its own poll.
  `destroy_task` is idempotent (`Ok(false)` for unknown/terminal ids).

---

## Top five fixes, in priority order

1. **Handle self-switch before the state machine** (mod.rs 330–407, §1.5).
   `if previous == next` → send the wake straight back and keep the task
   `Running`. Without it, a legitimate `schedule()` that re-elects the current
   task aborts the VM with a self-contradictory invariant message.
2. **Give the `Some(id)` wait the same liveness check the `None` branch has**
   (mod.rs 168–171 vs 195–198, §1.4). Before awaiting, verify that some live
   task holds a wake slot or that an external source is registered; otherwise
   return the existing "cannot run" invariant instead of hanging forever. Make
   `switch_to` return an error rather than `pending()` during shutdown (§1.3).
3. **Learn the boot task id explicitly instead of guessing it** (§3). Add a
   registration import (or accept adoption from any event carrying a task id),
   validate the adoption more strongly, and cover `StackDrop`/`Exit` so a
   pre-first-switch `stack_drop` of the boot task stops leaking its stack.
4. **Reclaim terminal task entries and de-quadratic the switch path** (§4.1).
   Remove the entry in `finish_task`, keep a running live-task counter instead
   of the O(n) `bump_live_tasks()` on every switch, and guard `poll_task`'s
   re-insert with a drop guard so a guest panic cannot orphan the running task
   (§4.3).
5. **Stop blocking the whole VM inside host imports** (§6). `poll_oneoff` and
   the blocking `fd_read` paths should park the *guest task* (queue a
   `Switch`/timer wake through the normal event mechanism) and let other tasks
   run; clamp the timeout conversion with `.min(...)` so a hostile guest cannot
   panic `tokio::time::sleep`. Fold `Yield` into the same mechanism or delete
   the event, since it currently dispatches to a no-op.

Honourable mentions, cheap and worth doing while in the file:
`debug_assert!(task.wake.is_none())` before the overwrite (§2.1),
`stats.wakes_dropped` on a failed `send` (§2.2), `dispatch_events()` at the top
of the driver loop rather than after the poll (§2.5), and a distinct error for
"switched to a terminal task" so id reuse is diagnosable (§4.2).

---

## Suggested regression tests (written as descriptions — no test files added)

Per the task constraints I did not modify the tree. These are the tests that
would have caught the above, in the style of `tests/task_switching.rs`:

* `self_switch_is_a_noop`: harness drives `Switch { previous: 1, next: 1,
  is_new: false }` and asserts `run()` still succeeds and the task is polled
  again (currently: `Err(invariant)`).
* `switch_to_during_shutdown_does_not_park`: set `shutting_down` only, drive a
  switch, assert the driver returns an error rather than awaiting forever.
* `parked_wake_is_not_dropped_on_is_new`: suspend task 1, then deliver
  `Switch { previous: 1, next: 1, is_new: true }` and assert
  `stats.wakes_dropped` / no spurious "destroyed while parked" error from the
  resumed frame.
* `terminal_entries_are_reclaimed`: run N create/exit cycles, assert
  `scheduler.tasks.len()` stays bounded and `stats.switches` timing does not
  grow quadratically.
* `stack_drop_before_first_switch_drops_the_boot_stack`: `StackDrop { task:
  boot_real_id }` before any `Switch`, assert the boot coroutine is gone.


---

## Resolution (what was changed after this review)

Applied in the same change series, with the regression tests named:

1. **Self-switch handled before the state machine** (§1.5) — a `Switch` with
   `previous == next` now hands the wake straight back, keeps the task
   `Running`, and is counted as `stats.self_switches`; it never parks or
   destroys anything. Regression test:
   `tests/task_switching.rs::a_task_may_re_elect_itself`.
2. **Terminal entries reclaimed and the switch path de-quadraticed** (§4.1) —
   `finish_task`/`destroy_task` now remove the entry through `task_ended`, and a
   maintained `live_tasks` counter replaces the O(n) scan that ran on every
   switch; the high-water mark is updated from the counter.
3. **Polling cannot orphan the running task** (§4.3) — `poll_task` polls inside
   `catch_unwind` and re-inserts the task before resuming the panic.
4. **Wake-slot hygiene** (§2.1, §2.2) — `debug_assert!` before overwriting a
   wake slot, and `stats.wakes_dropped` when a send finds the receiver gone.
5. **Hostile timer values cannot panic the host** (§6) — the `poll_oneoff`
   sleep is clamped to one hour; waking early only costs a re-poll.
6. **Guest memory access from imports is now the documented Wasmer path** — all
   synchronous imports take a `FunctionEnvMut` instead of relying on
   `Store::with_current`, which does *not* work inside a guest call (it refuses
   to hand out a second borrow while the coroutine holds one). This was found by
   booting the real kernel, not by reading code; see §0's note on `HostState`.

Deliberately **not** changed, with reasons:

* **No liveness error in the `Some(id)` wait branch** (§1.4). The condition the
  reviewer proposes would also fire for a legitimately idle guest (kernel parked
  in `poll_oneoff` with no console input), which is the normal steady state of a
  console-only machine. The runtime documents that it executes **one runnable
  task at a time** (single-CPU kernel); under that invariant, a task that is
  `Pending` with no queued event can only be waiting for its own host future,
  which is exactly what the driver awaits.
* **`switch_to` still parks forever during shutdown** (§1.3) rather than
  returning an error. The driver checks `exit` at the top of every iteration and
  drops the future, so the park is never observed; returning an error would emit
  a spurious guest trap during a normal power-off.
* **`Yield` remains an event that the driver only counts** (§6). It exists so
  the guest's `sched_yield` genuinely yields control once; the event is the
  observability hook, and folding it into `Switch` would misreport the kernel's
  scheduling decisions.
* **Blocking waits inside imports** (§6) are accepted: with one runnable task
  there is nothing else to run while the console waits, and parking the guest
  task behind a synthetic switch would add a layer the kernel does not need.

The two `ROOT_TASK` concerns (§3) remain open as designed: adoption happens on
the boot task's first switch, which is the only place the kernel reveals its
`struct task_struct *`. A pre-first-switch `stack_drop` of the boot task would
not be recognised; no kernel build observed does this.
