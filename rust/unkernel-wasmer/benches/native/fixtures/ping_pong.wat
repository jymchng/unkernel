;; Two-task ping-pong fixture for `switch.*` benchmarks.
;;
;; Extracted verbatim from `tests/stress.rs::ping_pong_wat` (the module the
;; scheduler stress test runs 100,000 switches on), so the benchmark exercises
;; exactly the same guest shape as the test suite.  `{n}` is the iteration
;; count, substituted by `fixtures.rs`.
;;
;; Each iteration: bump the shared guest counter, then call
;; `unkernel.wasm_switch_to(1, 0, 0, 0)` — park the caller, resume the other
;; task — and continue.  When the counter reaches `{n}` the running task calls
;; `proc_exit(0)`.

(module
  (import "env" "memory" (memory 1))
  (import "unkernel" "wasm_switch_to"
          (func $switch (param i64 i64 i32 i32) (result i64)))
  (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
  (global $n (mut i32) (i32.const 0))

  (func $task_a (export "task_a") (result i32)
    i64.const 0 i64.const 1 i32.const 1 i32.const 0 call $switch drop
    (block $done
      (loop $l
        global.get $n i32.const {n} i32.ge_u
        if
          br $done
        end
        global.get $n i32.const 1 i32.add
        global.set $n
        i64.const 0 i64.const 1 i32.const 0 i32.const 0 call $switch drop
        br $l))
    i32.const 0 call $exit
    unreachable)

  (func $task_b (export "task_b") (result i32)
    (block $done
      (loop $l
        global.get $n i32.const {n} i32.ge_u
        if
          br $done
        end
        global.get $n i32.const 1 i32.add
        global.set $n
        i64.const 1 i64.const 0 i32.const 0 i32.const 0 call $switch drop
        br $l))
    i32.const 0 call $exit
    unreachable)

  (func (export "ret_from_fork") (param i64 i64)
    call $task_b drop)
)
