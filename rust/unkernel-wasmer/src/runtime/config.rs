//! Runtime configuration.

use std::path::PathBuf;

/// Default guest RAM, matching the JavaScript runtime's default
/// (`js/core/kernel.ts:1200`, `memoryMiB ?? 2048`).
pub const DEFAULT_MEMORY_MIB: usize = 512;

/// Everything the runtime needs to boot a kernel.
#[derive(Debug, Clone)]
pub struct UnkernelConfig {
    /// Path to the kernel module (`unkernel.wasm`, `vmlinux32.wasm`, ...).
    pub kernel: PathBuf,
    /// Optional initrd override.  `None` uses the module's bundled initrd
    /// (custom section `unkernel.initrd`).
    pub initrd: Option<PathBuf>,
    /// Guest RAM in MiB.  Must be at least the module's declared minimum.
    pub memory_mib: usize,
    /// Number of CPUs.  Only 1 is supported by this runtime.
    pub cpus: usize,
    /// Whether the kwemu JIT tier may be used.  Always `false` in this
    /// runtime: `kw_host_jit_caps` reports no capability.
    pub jit: bool,
    /// Kernel command line.  `None` uses the module's bundled one.
    pub cmdline: Option<String>,
    /// Emit guest console output to the host's stdout.
    pub console_stdout: bool,
    /// Run the guest without waiting for console input (for tests).
    pub batch: bool,
    /// Attach the host's stdin to the guest's console.
    pub console_stdin: bool,
    /// Console columns, if known (0/absent means "unknown").
    pub console_cols: Option<u16>,
    /// Console rows, if known.
    pub console_rows: Option<u16>,
    /// Text typed into the guest console after `input_delay_ms` (CLI `--input`).
    pub scripted_input: Option<String>,
    /// Delay before `scripted_input` is delivered.
    pub input_delay_ms: u64,
}

impl Default for UnkernelConfig {
    fn default() -> Self {
        Self {
            kernel: PathBuf::from("unkernel.wasm"),
            initrd: None,
            memory_mib: DEFAULT_MEMORY_MIB,
            cpus: 1,
            jit: false,
            cmdline: None,
            console_stdout: true,
            batch: false,
            console_stdin: false,
            console_cols: None,
            console_rows: None,
            scripted_input: None,
            input_delay_ms: 5000,
        }
    }
}

impl UnkernelConfig {
    /// Reject configurations the runtime cannot honour, before any guest code
    /// runs.  Returns the reason for each rejected field.
    pub fn validate(&self) -> crate::error::Result<()> {
        use crate::error::RuntimeError;
        if self.cpus != 1 {
            return Err(RuntimeError::Config(format!(
                "cpus={} requested: this runtime implements single-CPU execution only \
                 (SMP is deferred, see docs/architecture/native-smp.md)",
                self.cpus
            )));
        }
        if self.jit {
            return Err(RuntimeError::Config(
                "jit=true requested: the native JIT tier is not implemented; \
                 kw_host_jit_caps reports no capability and kwemu uses its interpreter"
                    .to_string(),
            ));
        }
        if self.memory_mib < 64 {
            return Err(RuntimeError::Config(format!(
                "memory_mib={} is below the 64 MiB minimum",
                self.memory_mib
            )));
        }
        if self.memory_mib > 4096 {
            return Err(RuntimeError::Config(format!(
                "memory_mib={} exceeds the 4 GiB limit of a 32-bit guest memory",
                self.memory_mib
            )));
        }
        if !self.kernel.as_os_str().is_empty() && !self.kernel.exists() {
            return Err(RuntimeError::Config(format!(
                "kernel module not found: {}",
                self.kernel.display()
            )));
        }
        Ok(())
    }
}
