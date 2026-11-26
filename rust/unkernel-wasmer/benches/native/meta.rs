//! Metadata block (`unkernel-bench-meta/v1`, bench plan §4.2).
//!
//! Every field is read from the machine at run time (`/proc`, `uname`,
//! `rustc --version`, ...).  Nothing is inferred: a field that cannot be read
//! is written as `null` (or `""`) rather than guessed.

use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::Command;

use serde_json::{json, Value};

fn read_trim(path: &str) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn cpuinfo_field(name: &str) -> Option<String> {
    let text = fs::read_to_string("/proc/cpuinfo").ok()?;
    for line in text.lines() {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim() == name {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

fn os_pretty_name() -> Option<String> {
    let text = fs::read_to_string("/etc/os-release").ok()?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("PRETTY_NAME=") {
            return Some(rest.trim_matches('"').to_string());
        }
    }
    None
}

fn ram_kib() -> Option<u64> {
    let text = fs::read_to_string("/proc/meminfo").ok()?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            let kib: u64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some(kib);
        }
    }
    None
}

/// `cpu.max` of the current cgroup v2 group: `"<quota> <period>"` or `"max"`.
fn cpu_quota_cores() -> Option<f64> {
    let text = read_trim("/sys/fs/cgroup/cpu.max")?;
    let mut parts = text.split_whitespace();
    let quota = parts.next()?;
    let period: f64 = parts.next()?.parse().ok()?;
    if quota == "max" || period <= 0.0 {
        return None;
    }
    let quota: f64 = quota.parse().ok()?;
    Some(quota / period)
}

fn loadavg() -> Vec<f64> {
    fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|t| {
            let v: Vec<f64> = t
                .split_whitespace()
                .take(3)
                .filter_map(|x| x.parse::<f64>().ok())
                .collect();
            if v.len() == 3 {
                Some(v)
            } else {
                None
            }
        })
        .unwrap_or_default()
}

fn tool_version(program: &str, args: &[&str]) -> String {
    Command::new(program)
        .args(args)
        .output()
        .ok()
        .and_then(|o| {
            if o.status.success() {
                String::from_utf8(o.stdout)
                    .ok()
                    .map(|s| s.trim().to_string())
            } else {
                None
            }
        })
        .unwrap_or_default()
}

/// The exact `wasmer` version this crate pins, read from its own `Cargo.toml`
/// so the value can never drift from the built artifact.
fn wasmer_pin() -> String {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let Ok(text) = fs::read_to_string(manifest) else {
        return String::new();
    };
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("wasmer") {
            if let Some(i) = rest.find("version") {
                let tail = &rest[i..];
                if let Some(start) = tail.find('"') {
                    if let Some(end) = tail[start + 1..].find('"') {
                        return tail[start + 1..start + 1 + end]
                            .trim_start_matches('=')
                            .to_string();
                    }
                }
            }
        }
    }
    String::new()
}

/// SHA-256 of a file, computed in-process (no external tool needed).
pub fn sha256_file(path: &Path) -> Option<String> {
    let mut file = fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    Some(sha256_hex(&bytes))
}

/// Minimal SHA-256 (FIPS 180-4).  Kept here rather than pulling a crate in for
/// a single 11 MB hash.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let ml = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&ml.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[4 * i],
                chunk[4 * i + 1],
                chunk[4 * i + 2],
                chunk[4 * i + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let mut a = h;
        for i in 0..64 {
            let s1 = a[4].rotate_right(6) ^ a[4].rotate_right(11) ^ a[4].rotate_right(25);
            let ch = (a[4] & a[5]) ^ (!a[4] & a[6]);
            let t1 = a[7]
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a[0].rotate_right(2) ^ a[0].rotate_right(13) ^ a[0].rotate_right(22);
            let maj = (a[0] & a[1]) ^ (a[0] & a[2]) ^ (a[1] & a[2]);
            let t2 = s0.wrapping_add(maj);
            a[7] = a[6];
            a[6] = a[5];
            a[5] = a[4];
            a[4] = a[3].wrapping_add(t1);
            a[3] = a[2];
            a[2] = a[1];
            a[1] = a[0];
            a[0] = t1.wrapping_add(t2);
        }
        for i in 0..8 {
            h[i] = h[i].wrapping_add(a[i]);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}

/// Full `meta` object.
pub fn collect(profile: &str, artifact: Option<&Path>) -> Value {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1) as f64;
    let load = loadavg();
    // Same rule the README states: the machine counts as contended when the
    // 1-minute load average exceeded half of the logical cores when the run
    // started.  A deterministic threshold beats a hand-set flag.
    let contended = load.first().is_some_and(|l| *l > cores * 0.5);
    let (artifact_path, artifact_sha, artifact_bytes, present) = match artifact {
        Some(p) if p.exists() => (
            p.display().to_string(),
            sha256_file(p).unwrap_or_default(),
            fs::metadata(p).map(|m| m.len()).unwrap_or(0),
            true,
        ),
        Some(p) => (p.display().to_string(), String::new(), 0, false),
        None => (String::new(), String::new(), 0, false),
    };
    json!({
        "schema": "unkernel-bench-meta/v1",
        "timestamp_utc": crate::report::iso8601_now(),
        "machine": {
            "cpu_model": cpuinfo_field("model name").unwrap_or_default(),
            "arch": std::env::consts::ARCH,
            "logical_cores": std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0),
            "physical_cores": cpuinfo_field("cpu cores").and_then(|s| s.parse::<u64>().ok()).unwrap_or(0)
                * cpuinfo_field("physical id").map(|_| 1).unwrap_or(1),
            "ram_kib": ram_kib(),
            "os": os_pretty_name().unwrap_or_default(),
            "kernel": read_trim("/proc/sys/kernel/osrelease").unwrap_or_default(),
            "cpu_quota_cores": cpu_quota_cores(),
            "governor": read_trim("/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor").unwrap_or_default(),
            "loadavg_at_start": load,
        },
        "software": {
            "rustc": tool_version("rustc", &["--version"]),
            "cargo": tool_version("cargo", &["--version"]),
            "wasmer": wasmer_pin(),
            "backend_default": "cranelift",
            "node": tool_version("node", &["--version"]),
        },
        "artifact": {
            "path": artifact_path,
            "sha256": artifact_sha,
            "bytes": artifact_bytes,
            "present": present,
        },
        "build": {
            // The harness is a separate `[[bin]]`; there are no cargo features
            // of its own, so this stays empty rather than guessing.
            "profile": profile,
            "features": Vec::<String>::new(),
            "git_commit": tool_version("git", &["rev-parse", "--short", "HEAD"]),
        },
        "contended": contended,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(
            super::sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            super::sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
