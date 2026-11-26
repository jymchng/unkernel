//! Sample statistics: the `stats` block of `unkernel-bench/v1`.
//!
//! Everything is computed on the **untrimmed** sample vector; the raw vector is
//! always written next to the summary so a reader can re-derive any number.
//! Percentiles use the nearest-rank method (`docs/benchmarks/benchmark-plan.md`
//! §4.1: `"percentile_method": "nearest-rank"`), i.e. for `k` in {95, 99} the
//! reported value is `sorted[ceil(k/100 * n) - 1]`.

use serde_json::{json, Value};

/// `sorted[ceil(p/100 * n) - 1]` — no interpolation.
pub fn nearest_rank(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    let n = sorted.len() as f64;
    let rank = (p / 100.0 * n).ceil() as usize;
    let idx = rank.saturating_sub(1).min(sorted.len() - 1);
    sorted[idx]
}

/// The `stats` object of the schema.
pub fn stats(samples: &[f64]) -> Value {
    let n = samples.len();
    if n == 0 {
        return json!({
            "n": 0, "min": null, "median": null, "p95": null, "p99": null,
            "max": null, "mean": null, "stddev": null,
        });
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mean = sorted.iter().sum::<f64>() / n as f64;
    // Sample standard deviation (n-1); 0 for a single sample.
    let stddev = if n < 2 {
        0.0
    } else {
        let var = sorted
            .iter()
            .map(|v| {
                let d = v - mean;
                d * d
            })
            .sum::<f64>()
            / (n as f64 - 1.0);
        var.sqrt()
    };
    json!({
        "n": n,
        "min": sorted[0],
        "median": nearest_rank(&sorted, 50.0),
        "p95": nearest_rank(&sorted, 95.0),
        "p99": nearest_rank(&sorted, 99.0),
        "max": sorted[n - 1],
        "mean": mean,
        "stddev": stddev,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_rank_is_not_interpolated() {
        let v: Vec<f64> = (1..=100).map(|x| x as f64).collect();
        assert_eq!(nearest_rank(&v, 50.0), 50.0);
        assert_eq!(nearest_rank(&v, 95.0), 95.0);
        assert_eq!(nearest_rank(&v, 99.0), 99.0);
    }

    #[test]
    fn empty_is_nan() {
        assert!(nearest_rank(&[], 95.0).is_nan());
    }
}
