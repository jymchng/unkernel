//! Records and the on-disk output format (`unkernel-bench/v1`, bench plan §4).
//!
//! One run writes four sibling files into `benches/results/`:
//!
//! ```text
//! <utc-timestamp>__<profile>__<subject>.json       raw + stats, one file per run
//! <utc-timestamp>__<profile>__<subject>.csv        same data, flat
//! <utc-timestamp>__<profile>__<subject>.meta.json  machine + version metadata
//! latest.json -> <most recent>.json                convenience symlink
//! ```

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};

use crate::stats;

/// One benchmark: either a set of raw samples or an explicit failure.
#[derive(Debug, Clone)]
pub struct Record {
    pub name: String,
    pub unit: String,
    pub warmup_iters: u64,
    pub inner_iters_per_sample: u64,
    pub params: Map<String, Value>,
    pub outcome: Outcome,
    /// `correctness_check` (schema field, sibling of `stats`).
    pub correctness: Option<Value>,
}

#[derive(Debug, Clone)]
pub enum Outcome {
    Samples(Vec<f64>),
    /// The workload could not be measured.  `error` is never a placeholder:
    /// it states exactly which capability is missing.
    Failed(String),
}

impl Record {
    pub fn new(name: &str, unit: &str) -> Self {
        Record {
            name: name.to_string(),
            unit: unit.to_string(),
            warmup_iters: 0,
            inner_iters_per_sample: 1,
            params: Map::new(),
            outcome: Outcome::Samples(Vec::new()),
            correctness: None,
        }
    }

    pub fn warmup(mut self, n: u64) -> Self {
        self.warmup_iters = n;
        self
    }

    pub fn inner(mut self, n: u64) -> Self {
        self.inner_iters_per_sample = n;
        self
    }

    pub fn param(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.params.insert(key.to_string(), value.into());
        self
    }

    pub fn samples(mut self, samples: Vec<f64>) -> Self {
        self.outcome = Outcome::Samples(samples);
        self
    }

    pub fn failed(name: &str, unit: &str, reason: impl Into<String>) -> Self {
        let mut rec = Record::new(name, unit);
        rec.outcome = Outcome::Failed(reason.into());
        rec
    }

    /// Derive a second record from this one's samples with a linear transform
    /// (e.g. round-trip = 2 x one-way).  Fails if the source failed.
    pub fn derive(&self, name: &str, unit: &str, scale: f64) -> Record {
        match &self.outcome {
            Outcome::Samples(s) => Record {
                name: name.to_string(),
                unit: unit.to_string(),
                warmup_iters: self.warmup_iters,
                inner_iters_per_sample: self.inner_iters_per_sample,
                params: self.params.clone(),
                outcome: Outcome::Samples(s.iter().map(|v| v * scale).collect()),
                correctness: self.correctness.clone(),
            },
            Outcome::Failed(e) => Record::failed(name, unit, e.clone()),
        }
    }

    pub fn correctness(&self, expected: u64, observed: u64) -> Self {
        let mut rec = self.clone();
        rec.correctness = Some(json!({
            "expected": expected,
            "observed": observed,
            "passed": expected == observed
        }));
        rec
    }

    pub fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("name".into(), json!(self.name));
        obj.insert("unit".into(), json!(self.unit));
        match &self.outcome {
            Outcome::Failed(reason) => {
                obj.insert("error".into(), json!(reason));
            }
            Outcome::Samples(samples) => {
                obj.insert("warmup_iters".into(), json!(self.warmup_iters));
                obj.insert(
                    "inner_iters_per_sample".into(),
                    json!(self.inner_iters_per_sample),
                );
                obj.insert("params".into(), Value::Object(self.params.clone()));
                obj.insert("samples".into(), json!(samples));
                obj.insert("stats".into(), stats::stats(samples));
                obj.insert("percentile_method".into(), json!("nearest-rank"));
                if let Some(cc) = &self.correctness {
                    obj.insert("correctness_check".into(), cc.clone());
                }
            }
        }
        Value::Object(obj)
    }
}

/// UTC timestamp, `YYYY-MM-DDTHH:MM:SSZ` (RFC 3339, second resolution).
pub fn iso8601_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    iso8601(secs)
}

/// Civil-from-days conversion (Howard Hinnant's algorithm), so the harness does
/// not need a date crate.
pub fn iso8601(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let rem = unix_secs % 86_400;
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// File-name-safe UTC stamp: `20260101T000000Z`.
fn file_stamp() -> String {
    iso8601_now().replace(['-', ':'], "").replace('T', "T")
}

pub struct Writer {
    pub dir: PathBuf,
    pub subject: String,
    pub profile: String,
}

impl Writer {
    pub fn new(dir: PathBuf, subject: &str, profile: &str) -> Self {
        Writer {
            dir,
            subject: subject.to_string(),
            profile: profile.to_string(),
        }
    }

    /// Write `.json`, `.csv`, `.meta.json` and refresh `latest.json`.
    /// Returns the path of the raw JSON file.
    pub fn write(&self, records: &[Record], meta: &Value) -> std::io::Result<PathBuf> {
        std::fs::create_dir_all(&self.dir)?;
        let base = format!("{}__{}__{}", file_stamp(), self.profile, self.subject);
        let doc = json!({
            "schema": "unkernel-bench/v1",
            "run_id": iso8601_now(),
            "subject": self.subject,
            "profile": self.profile,
            "benchmarks": records.iter().map(|r| r.to_json()).collect::<Vec<_>>(),
            "meta": meta,
        });

        let json_path = self.dir.join(format!("{base}.json"));
        std::fs::write(&json_path, serde_json::to_string_pretty(&doc)? + "\n")?;
        std::fs::write(
            self.dir.join(format!("{base}.meta.json")),
            serde_json::to_string_pretty(meta)? + "\n",
        )?;
        std::fs::write(self.dir.join(format!("{base}.csv")), self.csv(records))?;

        let latest = self.dir.join("latest.json");
        let _ = std::fs::remove_file(&latest);
        #[cfg(unix)]
        let _ = std::os::unix::fs::symlink(format!("{base}.json"), &latest);
        Ok(json_path)
    }

    fn csv(&self, records: &[Record]) -> String {
        let mut out = String::from("name,unit,n,min,median,p95,p99,max,mean,stddev,error\n");
        for r in records {
            match &r.outcome {
                Outcome::Failed(e) => {
                    let _ = writeln!(out, "{},{},,,,,,,,,{}", r.name, r.unit, csv_escape(e));
                }
                Outcome::Samples(s) => {
                    let st = stats::stats(s);
                    let f = |k: &str| match &st[k] {
                        Value::Null => String::new(),
                        v => v.to_string(),
                    };
                    let _ = writeln!(
                        out,
                        "{},{},{},{},{},{},{},{},{},{},",
                        r.name,
                        r.unit,
                        f("n"),
                        f("min"),
                        f("median"),
                        f("p95"),
                        f("p99"),
                        f("max"),
                        f("mean"),
                        f("stddev"),
                    );
                }
            }
        }
        out
    }
}

fn csv_escape(s: &str) -> String {
    if s.contains([',', '"', '\n']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

/// `benches/results` next to this crate, independent of the caller's CWD.
pub fn default_results_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("benches/results")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso8601_matches_known_dates() {
        assert_eq!(iso8601(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso8601(1_767_225_600), "2026-01-01T00:00:00Z");
        assert_eq!(iso8601(1_709_164_800), "2024-02-29T00:00:00Z");
    }

    #[test]
    fn failed_records_carry_an_error() {
        let r = Record::failed("boot.start_ns", "ns", "not exposed");
        let j = r.to_json();
        assert_eq!(j["error"], "not exposed");
        assert!(j.get("stats").is_none());
    }
}
