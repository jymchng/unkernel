# Wasmer 7.5.0 async API: empirical research

Status: research note. Everything below was checked against the actual crate sources on disk and,
for behaviour, against a compiled probe program. Items that I could not confirm are marked
**UNVERIFIED**.

## 0. Environment and method

| Item | Value |
| --- | --- |
| Crate | `wasmer` 7.5.0 (published crate, `edition = "2024"`, `rust-version = "1.96"` — `wasmer-7.5.0/Cargo.toml:13-16`) |
| Sources used | `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/wasmer-7.5.0` (pre-unpacked, never re-downloaded) and `.../corosensei-0.3.4` |
| Toolchain | `cargo 1.96.0 (30a34c682 2026-05-25)`, `rustc 1.96.0 (ac68faa20 2026-05-25)` |
| Probe workspace | `/tmp/wprobe` (nothing but this document was written into the repo) |
| Probe deps | `wasmer = { version = "=7.5.0", features = ["cranelift", "experimental-async"] }`, `tokio` (rt, rt-multi-thread, macros, time, sync), `futures`, `wat` |
| Feature gate for everything below | `experimental-async = ["dep:futures", "dep:corosensei"]` — `wasmer-7.5.0/Cargo.toml:87` |

Commands actually run (abridged; the full set is repeated per experiment):

```bash
mkdir -p /tmp/wprobe/src/bin && cd /tmp/wprobe && cargo build --bin t01_e2e
cat > Cargo.toml <<'EOF'
[dependencies]
wasmer = { version = "=7.5.0", features = ["cranelift", "experimental-async"] }
tokio = { version = "1", features = ["rt", "rt-multi-thread", "macros", "time", "sync"] }
futures = "0.3"
wat = "1"
EOF
cargo build --bin t01_e2e        # finished in 5m06s on the first build
./target/debug/t01_e2e
timeout 6 ./target/debug/t02_locks combo_w_r   # deliberate hang probe, exit=124
```

Note on disk: `/tmp` is a 12 GiB tmpfs that was already ~90 % full from unrelated work, so I
rebuilt with `[profile.dev] debug = 0, incremental = false` after the first link failure
(`rustc-LLVM ERROR: IO failure on output stream: No space left on device`). This does not affect
any result below; it only changes binary size, and it also means the timings quoted here are for an
**unoptimised** build.

## 1. Verified API surface

### 1.1 The call path

```rust
// wasmer-7.5.0/src/entities/function/mod.rs:342
pub fn call_async(
    &self,
    store: &impl AsStoreAsync,
    params: Vec<Value>,
) -> impl Future<Output = Result<Box<[Value]>, RuntimeError>> + 'static
```

* Confirmed verbatim, including `+ 'static` (`mod.rs:346`). The concrete type is
  `AsyncCallFuture` (`src/backend/sys/async_runtime.rs:48`) via
  `call_function_async(function, store: StoreAsync, params) -> AsyncCallFuture`
  (`async_runtime.rs:25-30`); the sys-backend inner call is
  `src/backend/sys/entities/function/mod.rs:615-619`
  (`pub(crate) fn call_async(&self, store: &impl AsStoreAsync, params: Vec<Value>) -> Pin<Box<dyn Future<Output = Result<Box<[Value]>, RuntimeError>> + 'static>>`).
* Return value: `Box<[Value]>`, i.e. a boxed slice whose order is the wasm result order.
  Verified empirically (see E6).
* The synchronous sibling is `Function::call(&self, store: &mut impl AsStoreMut, params: &[Value])`
  (`mod.rs:326-331`) — note `&mut`, `&[Value]` (not `Vec`), and `&impl AsStoreMut` (not async).

### 1.2 Constructors for async host functions

All are `#[cfg(feature = "experimental-async")]` and all take a `&mut impl AsStoreMut` as first
argument (i.e. they still need the *synchronous* store):

| Function | Line | Shape |
| --- | --- | --- |
| `Function::new_async<FT, F, Fut>(store, ty: FT, func: F)` | `src/entities/function/mod.rs:170` | dynamic `FunctionType` |
| `Function::new_with_env_async<FT, F, Fut, T: 'static>(store, env, ty, func)` | `mod.rs:188` | dynamic + env |
| `Function::new_typed_async<F, Args, Rets>(store, func)` | `mod.rs:207` | typed, no env |
| `Function::new_typed_with_env_async<T: 'static, F, Args, Rets>(store, env, func)` | `mod.rs:218` | typed + env |

The env-aware trait plumbing is `AsyncFunctionEnv<T, WithEnv/WithoutEnv>` in
`src/entities/function/async_host.rs` (impl at `async_host.rs:39-58`, with `Args: WasmTypeList + 'static`).
Host functions may be `async fn` or closures returning a future; both were used successfully in the
probes (`async fn host(env: AsyncFunctionEnvMut<State>, addr: i32) -> i32` and a
`move |env, x| async move { .. }` closure).

### 1.3 Store side

| Item | Line | Notes |
| --- | --- | --- |
| `Store::into_async(self) -> StoreAsync` | `src/entities/store/mod.rs:201` | **consumes** the `Store` |
| `StoreAsync::into_store(self) -> Result<Store, Self>` | `src/entities/store/async_.rs:35` | round-trip back; returned `Ok(Store)` in E6 |
| `StoreAsync::read(&self) -> StoreAsyncReadLock` | `async_.rs:47` | **synchronous**, and panics if a store context is installed |
| `StoreAsync::write(self) -> StoreAsyncWriteLock` | `async_.rs:61` | **synchronous**, same panic guard |
| `pub trait AsStoreAsync` | `async_.rs:79` | `store_id()` (`:93`), `read_lock() -> impl Future<Output = StoreAsyncReadLock>` (`:98`), `write_lock() -> impl Future<Output = StoreAsyncWriteLock>` (`:103`) |
| `impl AsStoreAsync for StoreAsync` | `async_.rs:108` | the **only** implementation |
| `StoreAsyncReadLock` / `StoreAsyncWriteLock` | `async_.rs:115` / `:133` | implement `AsStoreRef` (`:126`) / `AsStoreMut` (`:150`) |

Consequences I verified by compiling:

* You cannot pass a `&Store` to `call_async`: only `StoreAsync` implements `AsStoreAsync`
  (`async_.rs:108`), so the idiomatic call is
  `let store_async = store.into_async(); fn.call_async(&store_async, vec![])`.
* `StoreAsync` is **not `Clone`** — `store_async.clone()` is a compile error (`E0599: no method
  named 'clone' found for struct 'StoreAsync'`). Keep one handle and borrow it.
* The panic guards in the *synchronous* `read()`/`write()` say
  `"This method cannot be called from inside imported functions"` (`async_.rs:49`, `:63`).
  They are not reachable from an async host function anyway: `env.as_store_async()` yields an
  opaque `impl AsStoreAsync`, and `st.read()` on that is a compile error
  (`E0599: no method named 'read' found for opaque type 'impl AsStoreAsync + 'static'`); only
  `read_lock()`/`write_lock()` exist on the trait.

### 1.4 Environment side (`AsyncFunctionEnvMut`)

`pub struct AsyncFunctionEnvMut<T>` — `src/entities/function/env/mod.rs:125`. Note: **no lifetime
parameter** (`AsyncFunctionEnvMut<State>`, not `AsyncFunctionEnvMut<'_, State>`).

| Method | Line (backend) | Signature |
| --- | --- | --- |
| `read()` | `src/backend/sys/entities/function/env.rs:272` | `pub async fn read(&self) -> AsyncFunctionEnvHandle<T>` |
| `write()` | `env.rs:288` | `pub async fn write(&self) -> AsyncFunctionEnvHandleMut<T>` |
| `as_store_async()` | `env.rs:313` | `pub fn as_store_async(&self) -> impl AsStoreAsync + 'static` |
| `as_ref()` / `as_mut()` / `clone()` | `env.rs:303` / `:308` / `:327` | as named |
| `AsyncFunctionEnvHandle::data()` | `env.rs:352` | `&T` (only on the *awaited* handle) |

So an async host function body looks like:

```rust
let mut h = env.write().await;      // AsyncFunctionEnvHandleMut<T>
h.data_mut().events.push("x".into());
drop(h);
tokio::time::sleep(d).await;        // real suspension point
let store = env.as_store_async();   // impl AsStoreAsync + 'static
let lock  = store.write_lock().await;
let mem   = /* Memory handle from outside Arc<Mutex<..>> or from data() */;
mem.view(&lock).write(4, &7i32.to_le_bytes()).unwrap();
```

This is the shape that worked in E1/E2/E4. The upstream integration test
`wasmer-7.5.0/tests/simple_greenthread.rs` uses the same idioms
(`env.as_store_async()` at `:121`, `env.write().await` at `:122`, `call_async(&async_store, vec![...])`
at `:150`, and on the caller side `let store_async = store.into_async(); main_fn.call_async(&store_async, vec![]).await`
at `:274-276`).

### 1.5 Typed functions

`TypedFunction::call_async(&self, store: &impl AsStoreAsync, args...) -> impl Future<Output = Result<Rets, RuntimeError>>`
exists too — `src/utils/native/typed_func.rs:82-87`, generated by the `typed_func!` macro. (Source
only; not exercised in the probes → the *signature* is verified, runtime behaviour **UNVERIFIED**
but it funnels into the same machinery.)

### 1.6 Implementation notes worth knowing (source)

* Each `call_async` creates a **new coroutine**: `Coroutine::new(move |yielder, resume| { assert!(matches!(resume, AsyncResume::Start)); ... })`
  (`src/backend/sys/async_runtime.rs:118-120`), driving `function.call(store, params)` on the
  coroutine stack.
* Yield/resume protocol: `struct AsyncYield(HostFuture)` (`async_runtime.rs:33`) and
  `enum AsyncResume { Start, HostFutureReady(Result<Vec<Value>, RuntimeError>) }`
  (`async_runtime.rs:35-38`); `type HostFuture = Pin<Box<dyn Future<Output = Result<Vec<Value>, RuntimeError>> + 'static>>`
  (`async_runtime.rs:23`). A host future that returns `Pending` suspends the wasm stack; the
  caller's future is woken through `ASYNC_CALL_FUTURE_WAKERS` (`async_runtime.rs:44-46`,
  `remove_from_wakers_list()` at `:143`).
* `AsyncCallFuture::poll` returns `Poll::Ready(self.result.take().expect("polled after completion"))`
  once the coroutine is gone (`async_runtime.rs:184-189`) — polling after completion is a panic.
* Dropped futures are cleaned up by `corosensei`: `Coroutine::drop` calls `force_unwind()`
  (`corosensei-0.3.4/src/coroutine.rs:543-570`, `force_unwind` at `:400`), which unwinds the wasm
  stack and runs destructors; if unwinding fails corosensei aborts. Verified behaviourally in E5.
* Stack: `Coroutine::new` uses `corosensei`'s default stack = **1 MiB**
  (`corosensei-0.3.4/src/stack/unix.rs:81`, `Self::new(1024 * 1024)`). Deep wasm recursion inside
  an async call therefore has a 1 MiB budget on the coroutine stack — **UNVERIFIED** by
  measurement (I did not push it to overflow).

## 2. Behavioural findings (all reproduced)

Each experiment is a `src/bin/*.rs` file in `/tmp/wprobe`. Panics/hangs are the interesting cases,
so several are separate processes.

### E1/E2 — end-to-end: awaits, env access, wasm memory r/w (`t01_e2e`)

wasm: `(i32.store 0 x) + call $host(0) + (i32.load 4)`; host fn registered with
`Function::new_typed_with_env_async`; caller uses `store.into_async()` + `call_async`.

```text
$ ./target/debug/t01_e2e
call_async() built future in 45.926µs
wasm returned [I32(49)]
shared events = ["host:entered", "host:saw=21", "host:slept=21.409944ms"]
env events    = ["host:entered"]
total elapsed 38.933963ms
```

Interpretation: the host function read `21` out of wasm linear memory *before* its 20 ms
`tokio::time::sleep`, wrote `7` back *after* the sleep, and wasm resumed, read it and returned
`21*2 + 7 = 49`. Suspension/resumption really happens, wasm stack state survives it, and memory
writes made after an await are visible to wasm. `call_async()` itself just builds the future
(tens of µs), it does not run wasm.

### E3 — which store/env lock patterns work inside an async host fn (`t02_locks`)

```text
  sleep      RESULT: Ok([I32(41)])     # no lock at all
  read       RESULT: Ok([I32(41)])     # env.read().await
  write      RESULT: Ok([I32(41)])     # env.write().await
  readlock   RESULT: Ok([I32(41)])     # env.as_store_async().read_lock().await
  writelock  RESULT: Ok([I32(41)])     # env.as_store_async().write_lock().await
  combo_r_r  RESULT: Ok([I32(41)])     # read_lock held, then env.read()
$ timeout 6 ./target/debug/t02_locks combo_w_r
  [host] got write lock, now env.read()      <- then nothing
combo_w_r exit=124                          # 124 == killed by timeout => deadlock
```

**Rule: the store lock is not reentrant.** Holding a `write_lock()` and then awaiting `env.read()`
hangs forever — no panic, no error, no wakeup. A read lock plus `env.read()` is fine. My first E1
version deadlocked exactly this way (it took the store write lock and then `env.read().await`);
I fixed it by holding exactly one lock at a time. This is the single most important gotcha found: a
deadlock here is silent.

### E4 — reentrancy (`t03_reentry`)

```text
$ ./target/debug/t03_reentry sync_call
  [host] got write lock, calling sync
  [host] sync call returned Ok([I32(42)])
RESULT: Ok([I32(7)])

$ ./target/debug/t03_reentry nested_async
  [host] nested call_async ...
  [host] nested call_async returned Ok([I32(42)])
RESULT: Ok([I32(42)])
```

Both work: from inside an async host function you can (a) call another wasm export
**synchronously** by taking `env.as_store_async().write_lock().await` and passing
`&mut lock.as_store_mut()` to `Function::call`, and (b) **nest `call_async`** on the same store
(`inner.call_async(&env.as_store_async(), vec![]).await`), which spins up a second coroutine. No
panic, no "recursive poll" guard. The caveat is the usual `&mut` aliasing one: the sync path needs
the write lock, so you cannot hold any other env/store lock at the same time (see E3).

### E5 — cancelling an in-flight call by dropping the future (`t04_cancel`)

Host fn sleeps 300 ms; caller wraps the call in `tokio::time::timeout(50ms, ...)`:

```text
  [host] x=1 sleeping 300ms
first call result: outer=false elapsed=51.967591ms   # Err(Elapsed), future dropped
  [host] x=2 sleeping 300ms
  [host] woke up
SECOND CALL: [I32(3)]
got write lock after cancel: ok
done
```

Cancellation is clean: the coroutine is force-unwound (the dropped 300 ms sleep future never
resumes, no `woke up` for call #1), **no panic and no abort**, the store is immediately reusable and
no lock is leaked (`write_lock()` afterwards succeeded). This matches `Coroutine::drop ->
force_unwind` in corosensei.

### E6 — misc: `LocalSet`, multi-value returns, chain to `Store`, overhead (`t07_misc`)

```text
$ ./target/debug/t07_misc
spawn_local on multi-thread rt -> Ok([I32(15)])
multi -> Ok([I32(11), I64(22)])
1000 async nop calls: 87.924394ms (87.924µs/call)
1000 sync  nop calls: 4.211253ms (4.211µs/call)
into_store() -> Ok(Store)
```

* The call future is `!Send`, so `tokio::spawn` is impossible, but
  `tokio::task::LocalSet::spawn_local` works **on a multi-thread runtime** (2 worker threads).
* Multi-value results keep wasm order: `(result i32 i64)` → `[I32(11), I64(22)]`.
* Cost: a trivial (`i32.const`-only) export costs ~88 µs/async call vs ~4.2 µs/call synchronously in
  this unoptimised build — roughly 20× — because every call allocates a coroutine and a boxed
  future. (`O2`/release not measured → the ratio is directional, not a benchmark.)
* `store_async.into_store()` returns `Ok(Store)` once no lock is held, so the async/sync worlds can
  be round-tripped.

### E7 — threading (`t05_sched block`)

wasm `spin(400_000_000)` (no host calls at all) on the main thread while a second OS thread with its
own current-thread tokio runtime ticks every 5 ms:

```text
spin(400000000) -> [I32(400000000)] in 219.311714ms
other-thread ticks observed: 40 (expect ~8 during a 40ms call)
tick span 6.264384ms..248.918792ms
```

wasm runs on **the polling thread** and is not preempted: 219 ms of pure wasm blocked that thread,
while the other OS thread kept ticking normally (40/40 ticks, spanning the whole call). So
`call_async` gives you concurrency with I/O and other threads, but an individual wasm execution is
cooperative only at host-call boundaries.

### E8 — overlapping calls on one store (`t05_sched overlap`)

```text
two concurrent call_async() futures on the SAME store:
join -> (Ok([I32(10)]), Ok([I32(20)]))
```

Two `call_async` futures over the *same* `StoreAsync` interleaved via `futures::join!` both complete
correctly. There is no "store busy" error and no interference (each has its own coroutine; the store
lock is only taken for the resume window).

### E9 — `Send`/`Sync`/`'static` matrix (`t06_send`, a file that must fail to compile)

```text
error[E0277]: `Rc<LocalRwLockInner<Box<StoreInner>>>` cannot be sent between threads safely
error[E0277]: `(dyn Future<Output = Result<Box<[Value]>, RuntimeError>> + 'static)` cannot be sent between threads safely
error[E0277]: `Rc<LocalRwLockInner<Box<StoreInner>>>` cannot be sent between threads safely   # std::thread::spawn case
error: could not compile `wprobe` (bin "t06_send") due to 3 previous errors
```

(`need_static(run.call_async(..))` produced **no** error → the future really is `'static`, even
though the argument is a `&impl AsStoreAsync` reference; it clones the handle internally.)

A second file `t08_autotraits` checked the handles themselves; the only failure there was
`need_send::<Store>()`:

```text
error[E0277]: `dyn FnOnce(StoreMut<'a>) -> Result<OnCalledAction, Box<...>>` cannot be sent between threads safely
   --> src/bin/t08_autotraits.rs:12:17
    |     need_send::<Store>();
error[E0277]: `NonNull<wasmer_vm::instance::Instance>` cannot be sent between threads safely
error[E0277]: `NonNull<VMTableDefinition>` cannot be sent between threads safely
...
```

i.e. even the **synchronous** `Store` is `!Send` in 7.5.0 (it carries boxed `FnOnce` callbacks and
raw `NonNull` pointers), while `Function`, `Memory`, `Instance` and `Module` are `Send + Sync`.

| Type | `Send` | `Sync` | `'static` |
| --- | --- | --- | --- |
| `Store` | **no** (`dyn FnOnce(StoreMut)..`/`NonNull<..>` inside, `E0277` on `need_send::<Store>()`) | — | yes |
| `StoreAsync` | no (`Rc<LocalRwLockInner<Box<StoreInner>>>`) | not tested (blocked by `!Send`) | yes |
| `call_async` future | no | not applicable | yes |
| `Function`, `Memory`, `Instance`, `Module` | yes (`need_send::<T>()` compiled for all four, file `t08_autotraits`) | yes (`need_sync::<Function>()` / `<Memory>()` compiled) | yes |
| `AsyncFunctionEnvMut<T>` | **UNVERIFIED** (never needed to move one) | **UNVERIFIED** | as `T` |

Practical consequence: async wasmer is `LocalSet`/`current_thread` territory. Do not design a
`tokio::spawn`-based worker around it.

### E10 — panics in host functions (`t02_locks panic`)

```text
$ ./target/debug/t02_locks panic
  [host] after sleep
thread 'main' panicked at src/bin/t02_locks.rs:72:25:
host panicked on purpose
$ echo $?
101
```

A `panic!` inside an async host fn propagates as an ordinary Rust panic to the awaiting caller
(exit 101, unwinding through the coroutine). It is *not* converted into
`Err(RuntimeError)` and not turned into an abort in a plain `debug` build. (Whether it aborts under
`panic = "abort"`, or leaves the store in a usable state after `catch_unwind`, is **UNVERIFIED**.)

## 3. Summary of caller-facing rules

1. Gate the feature: `features = ["experimental-async"]` (`Cargo.toml:87`). It is explicitly
   *experimental* (the name says so, and the module docs call the green-thread test
   `simple_greenthread`).
2. `store.into_async()`; there is no way to keep using the `Store` while calling async, and
   `StoreAsync` is not `Clone`. Round-trip back with `write_lock().await` + `into_store()`.
3. Host functions are `async fn` / future-returning closures taking
   `AsyncFunctionEnvMut<T>` (**no lifetime argument**); register with `new_*_with_env_async`.
4. Inside a host function acquire **exactly one** lock at a time
   (`env.read()/env.write()/as_store_async().read_lock()/write_lock()`); mixing a held write lock
   with `env.read()` deadlocks silently (E3).
5. Never assume cancellation is unsafe: dropping the future is supported and cleans up (E5), but a
   `panic!` in a host fn reaches the caller as a panic (E10).
6. The future is `'static` but `!Send` (E9) — use `LocalSet`/`current_thread` (E6). `Store` itself is
   `!Send` too, so the whole store lives on one thread by construction.
7. wasm execution is not preempted; only host-call `await`s yield (E7). Budget ~20× the synchronous
   call cost per call in a debug build (E6).

## 4. UNVERIFIED / not investigated

* `TypedFunction::call_async` runtime behaviour (signature verified at
  `src/utils/native/typed_func.rs:82`; not exercised).
* `new_async` / `new_with_env_async` (dynamic-signature variants) — only `new_typed_with_env_async`
  was exercised.
* Coroutine stack overflow behaviour (1 MiB, `corosensei-0.3.4/src/stack/unix.rs:81`) — not
  measured.
* Interaction with `experimental-host-interrupt` / `Store::interrupt` while suspended.
* `catch_unwind` recovery of the store after a host-fn panic; behaviour with `panic = "abort"`.
* Whether `AsyncFunctionEnvMut` is `Send`/`Sync`, and `Function`'s `Sync`.
* Waker behaviour under a foreign executor (only tokio was used); no test of dropping the runtime
  while a call is suspended, nor of `LocalSet` shutdown with pending calls.
* Performance in a release build, and the alternative `jspi_async` path (the crate also ships
  `tests/jspi_async.rs`, which targets JS/JSPI rather than this native backend).
