//! Bench plan §2.1 — boot stages, against the real kernel artifact.
//!
//! What can be measured through the public runtime API:
//!
//! | record | starts | stops |
//! | --- | --- | --- |
//! | `boot.compile_ns` | before `build_engine()` | after `module::load()` returns |
//! | `boot.setup_ns` | before `Kernel::boot()` | `Kernel::boot()` returned |
//! | `boot.first_console_byte_ns` | before `Kernel::boot()` | first byte appeared in the buffered console |
//! | `boot.prompt_ns` | before `Kernel::boot()` | `~ #` (ANSI-stripped) appeared in the console |
//!
//! `boot.first_console_byte_ns` / `boot.prompt_ns` are lower bounds on the true
//! stage timings: the console is polled every `poll_resolution_ms` milliseconds,
//! so each observation is up to one poll interval late.  The interval is
//! recorded in `params`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use unkernel_wasmer::runtime::config::UnkernelConfig;
use unkernel_wasmer::runtime::kernel::Kernel;

use crate::report::Record;

pub struct BootCfg {
    pub kernel: PathBuf,
    pub memory_mib: usize,
    pub warmup: usize,
    pub samples: usize,
    pub timeout: Duration,
    pub prompt: String,
}

const POLL: Duration = Duration::from_millis(1);

struct Observation {
    setup_ns: f64,
    first_byte_ns: Option<f64>,
    prompt_ns: f64,
    rss_kib: Option<u64>,
    peak_kib: Option<u64>,
}

/// Remove ANSI SGR sequences (`ESC [ ... m`) so the prompt can be matched.
fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() {
                        break;
                    }
                }
                continue;
            }
        }
        out.push(c);
    }
    out
}

fn proc_kib(field: &str) -> Option<u64> {
    let text = std::fs::read_to_string("/proc/self/status").ok()?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix(field) {
            return rest.split_whitespace().next()?.parse().ok();
        }
    }
    None
}

async fn wait_for_prompt(
    console: Arc<Mutex<Vec<u8>>>,
    prompt: String,
    budget: Duration,
    started: Instant,
) -> Result<Observation, String> {
    loop {
        {
            let buf = console.lock().unwrap_or_else(|e| e.into_inner());
            if !buf.is_empty() {
                let text = strip_ansi(&String::from_utf8_lossy(&buf));
                let first = if text.is_empty() {
                    None
                } else {
                    Some(started.elapsed().as_nanos() as f64)
                };
                if text.contains(&prompt) {
                    return Ok(Observation {
                        setup_ns: 0.0,
                        first_byte_ns: first,
                        prompt_ns: started.elapsed().as_nanos() as f64,
                        rss_kib: proc_kib("VmRSS:"),
                        peak_kib: proc_kib("VmHWM:"),
                    });
                }
            }
        }
        if started.elapsed() > budget {
            return Err(format!(
                "no '{}' in the console within {:?} ({} bytes seen)",
                prompt,
                budget,
                console.lock().map(|b| b.len()).unwrap_or(0)
            ));
        }
        tokio::time::sleep(POLL).await;
    }
}

/// One full boot: returns (setup, first byte, prompt, rss, peak, console bytes).
async fn one_boot(cfg: &BootCfg) -> Result<Observation, String> {
    let started = Instant::now();
    let setup_start = Instant::now();
    let kernel = Kernel::boot(UnkernelConfig {
        kernel: cfg.kernel.clone(),
        memory_mib: cfg.memory_mib,
        console_stdout: false,
        batch: true,
        console_stdin: false,
        ..Default::default()
    })
    .map_err(|e| format!("Kernel::boot failed: {e}"))?;
    let setup_ns = setup_start.elapsed().as_nanos() as f64;

    let console = kernel.console_output().ok_or_else(|| {
        "kernel console is not buffered (console_output() returned None)".to_string()
    })?;

    let guest = kernel;
    let poll = wait_for_prompt(console, cfg.prompt.clone(), cfg.timeout, started);
    tokio::select! {
        exit = guest.run() => {
            match exit {
                Ok(info) => Err(format!("guest exited (code {}) before the prompt appeared", info.code)),
                Err(e) => Err(format!("scheduler error before the prompt: {e}")),
            }
        }
        observed = poll => {
            let mut obs = observed?;
            obs.setup_ns = setup_ns;
            obs.prompt_ns = obs.prompt_ns.max(setup_ns);
            Ok(obs)
        }
    }
}

/// `boot.compile_ns` — engine construction plus Wasm compilation, no instance.
pub fn compile_ns(cfg: &BootCfg, samples: usize) -> Record {
    let name = "boot.compile_ns";
    let mut values = Vec::with_capacity(samples);
    for _ in 0..samples {
        let started = Instant::now();
        let engine = unkernel_wasmer::runtime::build_engine();
        match unkernel_wasmer::runtime::module::load(&engine, Path::new(&cfg.kernel)) {
            Ok(_) => values.push(started.elapsed().as_nanos() as f64),
            Err(e) => return Record::failed(name, "ns", format!("module::load failed: {e}")),
        }
    }
    Record::new(name, "ns")
        .inner(1)
        .param(
            "kernel_bytes",
            std::fs::metadata(&cfg.kernel).map(|m| m.len()).unwrap_or(0),
        )
        .samples(values)
}

/// `boot.setup_ns`, `boot.first_console_byte_ns`, `boot.prompt_ns`.
pub async fn boot_stages(cfg: &BootCfg) -> Vec<Record> {
    for _ in 0..cfg.warmup {
        if let Err(e) = one_boot(cfg).await {
            return vec![Record::failed(
                "boot.prompt_ns",
                "ns",
                format!("warmup boot failed: {e}"),
            )];
        }
    }
    let mut setup = Vec::new();
    let mut first = Vec::new();
    let mut prompt = Vec::new();
    for i in 0..cfg.samples {
        match one_boot(cfg).await {
            Ok(obs) => {
                setup.push(obs.setup_ns);
                prompt.push(obs.prompt_ns);
                if let Some(f) = obs.first_byte_ns {
                    first.push(f);
                }
            }
            Err(e) => {
                let msg = format!("boot sample {i} failed: {e}");
                return vec![Record::failed("boot.prompt_ns", "ns", msg)];
            }
        }
    }
    let common = |name: &str| {
        Record::new(name, "ns")
            .warmup(cfg.warmup as u64)
            .inner(1)
            .param("memory_mib", cfg.memory_mib as u64)
            .param("poll_resolution_ms", POLL.as_millis() as u64)
            .param("prompt_pattern", cfg.prompt.clone())
            .param(
                "kernel_bytes",
                std::fs::metadata(&cfg.kernel).map(|m| m.len()).unwrap_or(0),
            )
    };
    let mut out = vec![common("boot.setup_ns").samples(setup)];
    if first.is_empty() {
        out.push(Record::failed(
            "boot.first_console_byte_ns",
            "ns",
            "no console byte was observed before the prompt in any sample",
        ));
    } else {
        out.push(common("boot.first_console_byte_ns").samples(first));
    }
    out.push(common("boot.prompt_ns").samples(prompt));
    out
}

/// `mem.steady_kib` / `mem.peak_kib`: process RSS while the guest sits at the
/// prompt.  Both come from `/proc/self/status` (`VmRSS`, `VmHWM`) and therefore
/// include the harness's own footprint.
pub async fn memory(cfg: &BootCfg) -> Vec<Record> {
    let mut rss = Vec::new();
    let mut peak = Vec::new();
    // Each memory sample is a full boot; cap it so the RSS series stays cheap.
    for i in 0..cfg.samples.min(5) {
        match one_boot(cfg).await {
            Ok(obs) => {
                if let Some(v) = obs.rss_kib {
                    rss.push(v as f64);
                }
                if let Some(v) = obs.peak_kib {
                    peak.push(v as f64);
                }
            }
            Err(e) => {
                return vec![Record::failed(
                    "mem.steady_kib",
                    "KiB",
                    format!("boot sample {i} failed: {e}"),
                )];
            }
        }
    }
    let base = || {
        Record::new("mem.steady_kib", "KiB")
            .param("source", "/proc/self/status")
            .param(
                "note",
                "process-wide RSS of the whole harness, guest included",
            )
    };
    let mut out = vec![base().samples(rss)];
    out.push(
        Record::new("mem.peak_kib", "KiB")
            .param("source", "/proc/self/status VmHWM")
            .param("note", "process-wide high-water mark of the whole harness")
            .samples(peak),
    );
    out
}
