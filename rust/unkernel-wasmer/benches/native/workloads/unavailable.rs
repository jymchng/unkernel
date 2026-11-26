//! Workloads the harness **cannot** run in this tree.
//!
//! Each record carries an `error` string that states precisely what is missing;
//! nothing here is a placeholder value.  See `benches/README.md` for the full
//! list and `docs/benchmarks/benchmark-plan.md` for the original definitions.

use crate::report::Record;

/// All unavailable workloads, in plan order.
pub fn records() -> Vec<Record> {
    let mut out = Vec::new();

    // ---- §2.1 boot stages that the public API does not separate ------------
    out.push(Record::failed(
        "boot.memory_ns",
        "ns",
        "Kernel::boot() creates the store, the guest memory, the import object and the instance in one \
         call and returns only afterwards (src/runtime/kernel.rs:39); no timestamp is emitted at the memory \
         boundary, so the memory phase cannot be isolated from outside the runtime",
    ));
    out.push(Record::failed(
        "boot.instantiate_ns",
        "ns",
        "Kernel::boot() runs instantiation internally and returns only after it completes \
         (src/runtime/kernel.rs:39); there is no pre-instantiation hook. `boot.setup_ns` measures the whole \
         engine+memory+instantiate region and `boot.compile_ns` isolates compilation",
    ));
    out.push(Record::failed(
        "boot.start_ns",
        "ns",
        "the runtime does not timestamp the guest entry point: `Kernel::boot()` returns before the guest \
         entry is called and `Kernel::run()` (src/runtime/kernel.rs:181) is a single await. \
         `boot.prompt_ns` covers setup + guest execution up to the shell prompt",
    ));
    out.push(Record::failed(
        "boot.exit_ns",
        "ns",
        "`Kernel::run(self)` consumes the kernel handle (src/runtime/kernel.rs:181), so no stop request can \
         be issued while the guest is running; the only interruption path is dropping the run future, which \
         is not the stop->exit transition the plan defines",
    ));

    // ---- §2.2 switch ring sizes -------------------------------------------
    for ring in [4u64, 8, 16] {
        out.push(
            Record::failed(
                &format!("switch.ring_{ring}_ns"),
                "ns",
                format!(
                    "a {ring}-task ring needs a guest that creates tasks; the scheduler's fixture surface \
                     (Scheduler::new) accepts exactly two entry points (`start` and `ret_from_fork`) and the \
                     harness has no import that spawns an additional task, so only the two-task ring is \
                     measurable"
                ),
            )
            .param("ring", ring),
        );
    }
    out.push(Record::failed(
        "switch.scale_slope",
        "ns/task",
        "derived from switch.ring_{4,8,16}_ns, which cannot be measured (see those records); not computed \
         from a single ring size",
    ));

    // ---- §2.3 fork / exit / wait / churn ----------------------------------
    for (name, unit, what) in [
        (
            "fork.ns",
            "ns",
            "one ret_from_fork new-task creation through the child's first switch",
        ),
        (
            "exit.ns",
            "ns",
            "task exit through stack drop and parent wakeup",
        ),
        (
            "wait.ns",
            "ns",
            "a parent blocked in wait until the child is reaped",
        ),
        ("churn.per_sec", "per_sec", "fork->exit cycles per second"),
    ] {
        out.push(Record::failed(
            name,
            unit,
            format!(
                "{what}: no guest fixture exists that forks. The shipped kernel bundle does fork while \
                 booting, but the runtime exposes no per-fork timestamp, and there is no purpose-built \
                 fork fixture in this tree (tests/ covers task switching and cancellation only)"
            ),
        ));
    }

    // ---- §2.4 syscalls ----------------------------------------------------
    for call in [
        "path_open",
        "fd_read",
        "fd_write",
        "clock_time_get",
        "args_get",
    ] {
        out.push(Record::failed(
            &format!("syscall.{call}"),
            "ns",
            "the WASI imports are driven by the guest's own userspace inside the kernel bundle; the harness \
             cannot issue a single syscall in isolation, and no fixture that calls one syscall in a loop \
             exists in this tree",
        ));
    }

    // ---- §2.5 CPU-bound guest work ---------------------------------------
    for work in ["loop", "sha256", "memcpy"] {
        out.push(Record::failed(
            &format!("cpu.{work}_ns"),
            "ns",
            "requires a purpose-built guest program (hot loop / SHA-256 / memcpy) compiled into a fixture; \
             none exists in this tree",
        ));
    }

    // ---- §2.6 memory: guest page count ------------------------------------
    out.push(Record::failed(
        "mem.guest_pages",
        "pages",
        "the runtime wrapper returns the wasmer `Memory` but exposes no accessor for its declared size \
         going through the async store, so the guest linear-memory page count is not readable from the \
         harness",
    ));

    out
}
