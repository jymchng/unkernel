//! Command line for the harness.  Hand-rolled: the surface is six flags, and a
//! derive-based parser would add nothing.

use std::path::PathBuf;
use std::time::Duration;

use crate::report;

pub const USAGE: &str = "\
unkernel native benchmark harness (unkernel-bench/v1)

USAGE:
    cargo run --release --bin unkernel-bench -- [OPTIONS] [COMMAND]

COMMANDS:
    run     run every workload and write benches/results/ (default)
    list    print the workload list and exit

OPTIONS:
    --kernel <path>     kernel bundle (default: $UNKERNEL_KERNEL or
                        vendor/build/bundle/unkernel.wasm)
    --out <dir>         results directory (default: benches/results)
    --samples <n>       override the sample count for every workload
    --warmup <n>        override the warmup iteration count
    --switch-iters <n>  switches per switch sample (default: 20000)
    --memory-mib <n>    guest RAM for boot workloads (default: 256)
    --timeout <secs>    per-boot budget (default: 180)
    --quick             one sample per workload, no warmup (smoke test)
    --only <substr>     only run workloads whose names contain <substr>
                        (may be repeated, or a comma-separated list)
    -h, --help          this text
";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Run,
    List,
}

#[derive(Debug, Clone)]
pub struct Args {
    pub command: Command,
    pub kernel: PathBuf,
    pub out: PathBuf,
    pub samples: Option<usize>,
    pub warmup: Option<u64>,
    pub switch_iters: u64,
    pub memory_mib: usize,
    pub timeout: Duration,
    pub only: Vec<String>,
    pub quick: bool,
}

impl Default for Args {
    fn default() -> Self {
        Args {
            command: Command::Run,
            kernel: default_kernel(),
            out: report::default_results_dir(),
            samples: None,
            warmup: None,
            switch_iters: 20_000,
            memory_mib: 256,
            timeout: Duration::from_secs(180),
            only: Vec::new(),
            quick: false,
        }
    }
}

/// `$UNKERNEL_KERNEL`, else the bundle in the repository root.
pub fn default_kernel() -> PathBuf {
    if let Ok(p) = std::env::var("UNKERNEL_KERNEL") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("vendor/build/bundle/unkernel.wasm")
}

pub fn parse<I: IntoIterator<Item = String>>(argv: I) -> Result<Args, String> {
    let mut args = Args::default();
    let mut it = argv.into_iter().peekable();
    while let Some(arg) = it.next() {
        let mut value = |flag: &str| -> Result<String, String> {
            it.next().ok_or_else(|| format!("{flag} needs a value"))
        };
        match arg.as_str() {
            "run" => args.command = Command::Run,
            "list" => args.command = Command::List,
            "-h" | "--help" => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            "--kernel" => args.kernel = PathBuf::from(value("--kernel")?),
            "--out" => args.out = PathBuf::from(value("--out")?),
            "--samples" => args.samples = Some(parse_num::<usize>(&value("--samples")?)?),
            "--warmup" => args.warmup = Some(parse_num::<u64>(&value("--warmup")?)?),
            "--switch-iters" => {
                args.switch_iters = parse_num::<u64>(&value("--switch-iters")?)?.max(2)
            }
            "--memory-mib" => args.memory_mib = parse_num::<usize>(&value("--memory-mib")?)?,
            "--timeout" => {
                args.timeout = Duration::from_secs(parse_num::<u64>(&value("--timeout")?)?)
            }
            "--only" => {
                for part in value("--only")?.split(',') {
                    if !part.trim().is_empty() {
                        args.only.push(part.trim().to_string());
                    }
                }
            }
            "--quick" => args.quick = true,
            other => return Err(format!("unknown argument '{other}' (try --help)")),
        }
    }
    Ok(args)
}

fn parse_num<T: std::str::FromStr>(text: &str) -> Result<T, String> {
    text.parse::<T>()
        .map_err(|_| format!("'{text}' is not a valid number"))
}

impl Args {
    /// Does any `--only` filter select this name?
    pub fn wants(&self, name: &str) -> bool {
        self.only.is_empty() || self.only.iter().any(|p| name.contains(p.as_str()))
    }

    pub fn samples_or(&self, default: usize) -> usize {
        if self.quick {
            1
        } else {
            self.samples.unwrap_or(default).max(1)
        }
    }

    pub fn warmup_or(&self, default: u64) -> u64 {
        if self.quick {
            0
        } else {
            self.warmup.unwrap_or(default)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_flags_and_filters() {
        let a = parse(["--samples", "3", "--only", "switch,boot", "--quick"].map(String::from))
            .unwrap();
        assert_eq!(a.samples, Some(3));
        assert_eq!(a.only, vec!["switch", "boot"]);
        assert!(a.wants("switch.one_way_ns"));
        assert!(!a.wants("cpu.loop_ns"));
        assert_eq!(a.samples_or(100), 1, "--quick forces one sample");
    }

    #[test]
    fn rejects_unknown_flags() {
        assert!(parse(["--nope".to_string()]).is_err());
    }
}
