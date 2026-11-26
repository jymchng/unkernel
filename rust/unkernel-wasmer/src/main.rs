//! `unkernel-wasmer` — run the Unkernel Linux WebAssembly kernel on Wasmer's
//! native engine.

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use unkernel_wasmer::runtime::{config::DEFAULT_MEMORY_MIB, UnkernelConfig};

#[derive(Debug, Parser)]
#[command(
    name = "unkernel-wasmer",
    version,
    about = "Boot the Unkernel Linux WebAssembly kernel on Wasmer's native engine"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Boot a kernel module.
    Run {
        /// Kernel module (unkernel.wasm, vmlinux32.wasm, ...).
        #[arg(default_value = "unkernel.wasm")]
        kernel: PathBuf,
        /// Initrd override (default: the module's bundled initrd).
        #[arg(long)]
        initrd: Option<PathBuf>,
        /// Guest RAM in MiB.
        #[arg(long, default_value_t = DEFAULT_MEMORY_MIB)]
        memory: usize,
        /// Number of CPUs (only 1 is supported).
        #[arg(long, default_value_t = 1)]
        cpus: usize,
        /// Kernel command line override.
        #[arg(long)]
        append: Option<String>,
        /// Attach the host's stdin to the guest console.
        #[arg(long, default_value_t = false)]
        interactive: bool,
        /// Do not write guest output to stdout.
        #[arg(long, default_value_t = false)]
        quiet: bool,
        /// Console window size, COLSxROWS.
        #[arg(long)]
        size: Option<String>,
        /// Stop the guest after this many seconds.
        #[arg(long)]
        timeout: Option<u64>,
        /// Text to type into the guest console (after a short delay).
        #[arg(long)]
        input: Option<String>,
    },
    /// Validate a kernel module and print its import/export surface.
    Inspect {
        /// Kernel module to inspect.
        kernel: PathBuf,
    },
}

fn main() -> std::process::ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build the current-thread tokio runtime");
    let local = tokio::task::LocalSet::new();

    let code = local.block_on(&runtime, async move {
        match cli.command {
            Command::Run {
                kernel,
                initrd,
                memory,
                cpus,
                append,
                interactive,
                quiet,
                size,
                timeout,
                input,
            } => {
                let (cols, rows) = parse_size(size.as_deref());
                let config = UnkernelConfig {
                    kernel,
                    initrd,
                    memory_mib: memory,
                    cpus,
                    jit: false,
                    cmdline: append,
                    console_stdout: !quiet,
                    batch: !interactive,
                    console_stdin: interactive,
                    console_cols: cols,
                    console_rows: rows,
                    scripted_input: input,
                    ..UnkernelConfig::default()
                };
                match unkernel_wasmer::runtime::run(config, timeout).await {
                    Ok(code) => Ok(code),
                    Err(e) => Err(e.to_string()),
                }
            }
            Command::Inspect { kernel } => {
                unkernel_wasmer::runtime::inspect(&kernel).map_err(|e| e.to_string())
            }
        }
    });

    match code {
        Ok(code) => std::process::ExitCode::from(code),
        Err(err) => {
            eprintln!("unkernel-wasmer: {err}");
            std::process::ExitCode::from(1)
        }
    }
}

fn parse_size(size: Option<&str>) -> (Option<u16>, Option<u16>) {
    let Some(size) = size else {
        return (None, None);
    };
    let mut parts = size.split(['x', 'X']);
    let cols = parts.next().and_then(|c| c.parse().ok());
    let rows = parts.next().and_then(|r| r.parse().ok());
    (cols, rows)
}
