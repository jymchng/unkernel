//! Integration tests against the real Unkernel kernel module.
//!
//! The module is the bundle shipped with this repository
//! (`vendor/build/bundle/unkernel.wasm`, symlinked as `js/unkernel.wasm`).  The
//! tests are skipped when it is absent, because it is a build artefact: it can
//! be fetched with `npm pack unkernel@<version>` or built with `./setup.sh`.
//!
//! Every test runs the *real* Linux kernel: no fixture, no mock import.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use unkernel_wasmer::runtime::{Kernel, UnkernelConfig};

fn bundle() -> Option<PathBuf> {
    let candidates = [
        "../../vendor/build/bundle/unkernel.wasm",
        "../../js/unkernel.wasm",
    ];
    candidates
        .iter()
        .map(PathBuf::from)
        .find(|p| p.exists())
}

macro_rules! kernel_path {
    () => {
        match bundle() {
            Some(path) => path,
            None => {
                eprintln!("SKIP: kernel bundle not found (see the module docs)");
                return;
            }
        }
    };
}

/// Remove ANSI SGR sequences: the guest's prompt is coloured.
fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        // Skip CSI ... final byte.
        for c in chars.by_ref() {
            if ('@'..='~').contains(&c) {
                break;
            }
        }
    }
    out
}

fn config(path: &Path) -> UnkernelConfig {
    UnkernelConfig {
        kernel: path.to_path_buf(),
        memory_mib: 256,
        console_stdout: false,
        batch: true,
        console_stdin: false,
        ..UnkernelConfig::default()
    }
}

/// The captured console output, decoded.
struct Capture {
    buffer: Arc<Mutex<Vec<u8>>>,
    bytes: Arc<AtomicU32>,
}

impl Capture {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.buffer.lock().unwrap()).into_owned()
    }
    fn len(&self) -> u32 {
        self.bytes.load(Ordering::SeqCst)
    }
}

fn install_capture(kernel: &Kernel) -> Capture {
    let buffer = kernel
        .console_output()
        .expect("buffered consoles always expose their buffer");
    let bytes = Arc::new(AtomicU32::new(0));
    // Mirror the console through a tap: the host writes into the same buffer,
    // so its length is the progress counter.
    let tap = buffer.clone();
    let counter = bytes.clone();
    std::thread::spawn(move || loop {
        let len = tap.lock().unwrap().len() as u32;
        counter.store(len, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(5));
    });
    Capture { buffer, bytes }
}

/// Boot the kernel and stop it once `ready` matches the console output, or
/// after `budget`.
async fn boot_until(kernel: Kernel, capture: &Capture, ready: impl Fn(&str) -> bool, budget: Duration) -> (String, Duration) {
    let started = Instant::now();
    let mut handle: Option<Kernel> = Some(kernel);
    let poll = async {
        loop {
            if ready(&capture.text()) {
                return;
            }
            if started.elapsed() > budget {
                panic!(
                    "guest did not reach the expected state in {budget:?}; console so far:\n{}",
                    capture.text()
                );
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    // Run the guest and the readiness poll together; whichever finishes first.
    let guest = handle.take().unwrap();
    tokio::select! {
        exit = guest.run() => {
            exit.expect("the kernel must not fail");
            (capture.text(), started.elapsed())
        }
        _ = poll => {
            // Reaching the shell is the success condition; the driver loop is
            // still parked inside the guest, so returning here cancels it.
            (capture.text(), started.elapsed())
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn boots_to_an_interactive_shell() {
    let path = kernel_path!();
    let kernel = Kernel::boot(config(&path)).expect("the kernel must boot");
    assert!(
        kernel.banner().starts_with("Linux version"),
        "unexpected banner: {:?}",
        kernel.banner()
    );
    let capture = install_capture(&kernel);

    let (output, elapsed) = boot_until(
        kernel,
        &capture,
        |text| strip_ansi(text).contains("~ #"),
        Duration::from_secs(120),
    )
    .await;

    let plain = strip_ansi(&output);
    assert!(
        plain.contains("Linux version 7.3.4+"),
        "the kernel banner must appear on the console:\n{plain}"
    );
    assert!(
        plain.contains("Run /init as init process"),
        "init must run:\n{plain}"
    );
    assert!(
        plain.contains("unkernel base shell"),
        "the base shell must start:\n{plain}"
    );
    assert!(
        plain.contains("kwfb: no host display"),
        "the console build must report no display, not fake one:\n{plain}"
    );
    assert!(
        plain.contains("kwvsock: no host vsock"),
        "vsock must be reported absent:\n{plain}"
    );
    eprintln!("time to shell prompt: {elapsed:?}");
}

#[tokio::test(flavor = "current_thread")]
async fn boots_multiple_tasks_and_forks_processes() {
    let path = kernel_path!();
    let kernel = Kernel::boot(config(&path)).expect("the kernel must boot");
    let capture = install_capture(&kernel);
    let handle = kernel.shared();

    boot_until(
        kernel,
        &capture,
        |text| strip_ansi(text).contains("~ #"),
        Duration::from_secs(120),
    )
    .await;

    let stats = handle.lock().stats;
    assert!(
        stats.switches > 20,
        "the kernel must have switched tasks: {stats:?}"
    );
    assert!(
        stats.forks > 0,
        "the kernel must have forked at least one process: {stats:?}"
    );
    assert!(stats.max_live_tasks >= 2, "at least two live tasks: {stats:?}");
    assert_eq!(stats.failures, 0, "no guest task may trap: {stats:?}");
}

#[tokio::test(flavor = "current_thread")]
async fn rejects_a_non_kernel_module() {
    use unkernel_wasmer::RuntimeError;
    let dir = std::env::temp_dir().join("unkernel-wasmer-test");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("not-a-kernel.wasm");
    std::fs::write(&path, wat::parse_str("(module (func (export \"f\")))").unwrap()).unwrap();
    match Kernel::boot(config(&path)) {
        Ok(_) => panic!("a plain module must not be accepted as a kernel"),
        Err(err) => assert!(
            matches!(
                err,
                RuntimeError::Module(_) | RuntimeError::UnresolvedImports(_) | RuntimeError::Export(_)
            ),
            "unexpected error: {err}"
        ),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn rejects_an_impossible_memory_size() {
    let path = kernel_path!();
    let mut cfg = config(&path);
    cfg.memory_mib = 1; // below the module's declared minimum
    match Kernel::boot(cfg) {
        Ok(_) => panic!("1 MiB must be rejected"),
        Err(err) => assert!(
            err.to_string().contains("64 MiB minimum")
                || err.to_string().contains("below the module's declared minimum"),
            "{err}"
        ),
    }

    let mut cfg = config(&path);
    cfg.cpus = 2;
    match Kernel::boot(cfg) {
        Ok(_) => panic!("SMP must be rejected, not silently ignored"),
        Err(err) => assert!(err.to_string().contains("single-CPU"), "{err}"),
    }
}
