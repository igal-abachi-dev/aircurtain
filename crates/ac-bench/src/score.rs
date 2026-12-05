//! Scoring (plan §11.3): pass@1, pass@k, pass^k per case, latency percentiles.
//!
//! The binomial ratios are running products in `f64`; there are no factorials.

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// `1 − C(n−c, k) / C(n, k)`: the chance that at least one of k trials, drawn without
/// replacement from the n run, passed. 1.0 when fewer than k trials failed.
pub fn pass_at_k(n: u32, c: u32, k: u32) -> f64 {
    if k == 0 || n == 0 || k > n {
        return 0.0;
    }
    let c = c.min(n);
    if n - c < k {
        return 1.0;
    }
    let mut product = 1.0_f64;
    for i in 0..k {
        product *= f64::from(n - c - i) / f64::from(n - i);
    }
    1.0 - product
}

/// `C(c, k) / C(n, k)`: the chance that all k trials drawn passed. 0.0 when fewer than
/// k passed.
pub fn pass_hat_k(n: u32, c: u32, k: u32) -> f64 {
    if k == 0 || n == 0 || k > n {
        return 0.0;
    }
    let c = c.min(n);
    if c < k {
        return 0.0;
    }
    let mut product = 1.0_f64;
    for i in 0..k {
        product *= f64::from(c - i) / f64::from(n - i);
    }
    product
}

/// p50 / p95 / p99 in milliseconds (`None` when timing is redacted or there were no
/// samples).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Latency {
    /// Median.
    pub p50: Option<f64>,
    /// 95th percentile.
    pub p95: Option<f64>,
    /// 99th percentile.
    pub p99: Option<f64>,
}

impl Latency {
    /// Percentiles of `samples` (microsecond resolution, up to one hour).
    pub fn of(samples: &[Duration]) -> Self {
        if samples.is_empty() {
            return Self::default();
        }
        let Ok(mut histogram) =
            hdrhistogram::Histogram::<u64>::new_with_bounds(1, 3_600_000_000, 3)
        else {
            return Self::default();
        };
        for sample in samples {
            let micros = u64::try_from(sample.as_micros()).unwrap_or(u64::MAX);
            histogram.saturating_record(micros.max(1));
        }
        let ms = |q: f64| Some(histogram.value_at_quantile(q) as f64 / 1000.0);
        Self {
            p50: ms(0.50),
            p95: ms(0.95),
            p99: ms(0.99),
        }
    }

    /// All `None` (`--redact-timing`).
    pub fn redacted() -> Self {
        Self::default()
    }
}

/// pass@k and pass^k at one k.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct AtK {
    /// k.
    pub k: u32,
    /// pass@k.
    pub pass_at_k: f64,
    /// pass^k.
    pub pass_hat_k: f64,
}

/// One case's score.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CaseScore {
    /// Trials run.
    pub n: u32,
    /// Trials passed.
    pub c: u32,
    /// c / n.
    pub pass_at_1: f64,
    /// Every k from 1 to n.
    pub by_k: Vec<AtK>,
    /// Latency percentiles.
    pub latency: Latency,
}

impl CaseScore {
    /// Scores n = `passed.len()` trials.
    pub fn new(passed: &[bool], latencies: &[Duration]) -> Self {
        let n = u32::try_from(passed.len()).unwrap_or(u32::MAX);
        let c = u32::try_from(passed.iter().filter(|p| **p).count()).unwrap_or(u32::MAX);
        Self {
            n,
            c,
            pass_at_1: if n == 0 {
                0.0
            } else {
                f64::from(c) / f64::from(n)
            },
            by_k: (1..=n)
                .map(|k| AtK {
                    k,
                    pass_at_k: pass_at_k(n, c, k),
                    pass_hat_k: pass_hat_k(n, c, k),
                })
                .collect(),
            latency: Latency::of(latencies),
        }
    }

    /// pass^k at `k` (0 when k > n).
    pub fn pass_hat(&self, k: u32) -> f64 {
        pass_hat_k(self.n, self.c, k)
    }

    /// pass@k at `k`.
    pub fn pass_at(&self, k: u32) -> f64 {
        pass_at_k(self.n, self.c, k)
    }
}

/// Suite pass^k: the mean over cases (0 with no cases).
pub fn suite_pass_hat_k<'a>(cases: impl IntoIterator<Item = &'a CaseScore>, k: u32) -> f64 {
    mean(cases.into_iter().map(|case| case.pass_hat(k)))
}

/// Suite pass@k: the mean over cases.
pub fn suite_pass_at_k<'a>(cases: impl IntoIterator<Item = &'a CaseScore>, k: u32) -> f64 {
    mean(cases.into_iter().map(|case| case.pass_at(k)))
}

fn mean(values: impl Iterator<Item = f64>) -> f64 {
    let (sum, count) = values.fold((0.0, 0_u32), |(s, n), v| (s + v, n + 1));
    if count == 0 {
        0.0
    } else {
        sum / f64::from(count)
    }
}
