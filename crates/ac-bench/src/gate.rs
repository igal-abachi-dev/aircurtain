//! Gates (plan §11.5 `gates:`) and baseline comparison (plan §11.6).
//!
//! A gate fails on: suite pass^k below `min`, suite p95 above `latency_p95_ms`, more
//! `error` lint findings than `lint.max_errors`, a server's `tools/list` above
//! `lint.max_tool_tokens`, or a regression against the baseline. Any failure → exit 1.

use serde::{Deserialize, Serialize};

use crate::{lint::Severity, report::RunReport, suite::Gates};

/// A pass^k drop of at least this much is a regression.
pub const PASS_HAT_K_DROP: f64 = 0.1;
/// A p95 increase of at least this fraction is a regression…
pub const P95_INCREASE: f64 = 0.2;
/// …when it is also at least this many milliseconds, so sub-millisecond jitter of fast
/// tools doesn't count.
pub const P95_MIN_DELTA_MS: f64 = 5.0;

/// One failed gate.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Violation {
    /// `pass_hat_k`, `latency_p95_ms`, `lint.max_errors`, `lint.max_tool_tokens`,
    /// `baseline`.
    pub gate: String,
    /// What failed, with the numbers.
    pub message: String,
}

/// The gate verdict.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GateResult {
    /// No violations.
    pub passed: bool,
    /// Every failed gate.
    pub violations: Vec<Violation>,
}

/// One case against the baseline.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CaseDelta {
    /// The case id.
    pub case: String,
    /// The k compared.
    pub k: u32,
    /// pass^k in the baseline (`None`: the case is new).
    pub base_pass_hat_k: Option<f64>,
    /// pass^k now (`None`: the case was removed).
    pub new_pass_hat_k: Option<f64>,
    /// Baseline p95 in ms.
    pub base_p95_ms: Option<f64>,
    /// Current p95 in ms.
    pub new_p95_ms: Option<f64>,
    /// pass^k dropped by 0.1 or more, or p95 grew by 20 % and 5 ms or more.
    pub regressed: bool,
}

impl CaseDelta {
    /// `case: pass^5 1.00 → 0.80, p95 120.0 ms → 130.0 ms`.
    pub fn describe(&self) -> String {
        let ratio = |v: Option<f64>| v.map_or_else(|| "-".to_owned(), crate::report::ratio);
        format!(
            "{}: pass^{} {} → {}, p95 {} → {}",
            self.case,
            self.k,
            ratio(self.base_pass_hat_k),
            ratio(self.new_pass_hat_k),
            crate::report::millis(self.base_p95_ms),
            crate::report::millis(self.new_p95_ms),
        )
    }
}

/// Per-case deltas of `new` against `base` (cases in `new`'s order, then removed ones).
pub fn compare(base: &RunReport, new: &RunReport) -> Vec<CaseDelta> {
    let mut out = Vec::new();
    for case in &new.cases {
        let before = base.cases.iter().find(|c| c.id == case.id);
        let base_pass = before.map(|b| b.score.pass_hat(case.k));
        let new_pass = case.pass_hat_k();
        let base_p95 = before.and_then(|b| b.score.latency.p95);
        let new_p95 = case.score.latency.p95;
        let dropped = base_pass.is_some_and(|b| b - new_pass >= PASS_HAT_K_DROP - 1e-9);
        let slower = matches!((base_p95, new_p95), (Some(b), Some(n)) if b > 0.0 && n >= b * (1.0 + P95_INCREASE) && n - b >= P95_MIN_DELTA_MS);
        out.push(CaseDelta {
            case: case.id.clone(),
            k: case.k,
            base_pass_hat_k: base_pass,
            new_pass_hat_k: Some(new_pass),
            base_p95_ms: base_p95,
            new_p95_ms: new_p95,
            regressed: dropped || slower,
        });
    }
    for case in base
        .cases
        .iter()
        .filter(|b| !new.cases.iter().any(|c| c.id == b.id))
    {
        out.push(CaseDelta {
            case: case.id.clone(),
            k: case.k,
            base_pass_hat_k: Some(case.pass_hat_k()),
            new_pass_hat_k: None,
            base_p95_ms: case.score.latency.p95,
            new_p95_ms: None,
            regressed: false,
        });
    }
    out
}

/// Evaluates the suite's gates.
#[derive(Clone, Copy, Debug, Default)]
pub struct Gate;

impl Gate {
    /// The verdict for `report` (its `lint` and `baseline` included).
    pub fn evaluate(report: &RunReport, gates: &Gates) -> GateResult {
        let mut violations = Vec::new();
        if let Some(gate) = &gates.pass_hat_k {
            let value = report.pass_hat_k(gate.k);
            if value + 1e-12 < gate.min {
                violations.push(Violation {
                    gate: "pass_hat_k".into(),
                    message: format!(
                        "suite pass^{} is {:.3}, below the minimum {}",
                        gate.k, value, gate.min
                    ),
                });
            }
        }
        if let (Some(max), Some(p95)) = (gates.latency_p95_ms, report.summary.latency.p95)
            && p95 > max as f64
        {
            violations.push(Violation {
                gate: "latency_p95_ms".into(),
                message: format!("suite p95 is {p95:.1} ms, above {max} ms"),
            });
        }
        if let (Some(limits), Some(lint)) = (&gates.lint, &report.lint) {
            let errors = lint.count(Severity::Error) as u64;
            if let Some(max) = limits.max_errors
                && errors > max
            {
                violations.push(Violation {
                    gate: "lint.max_errors".into(),
                    message: format!("lint found {errors} errors (at most {max})"),
                });
            }
            if let Some(max) = limits.max_tool_tokens {
                for (server, tokens) in &lint.tool_tokens {
                    if *tokens > max {
                        violations.push(Violation {
                            gate: "lint.max_tool_tokens".into(),
                            message: format!(
                                "{server}: tools/list is about {tokens} tokens (at most {max})"
                            ),
                        });
                    }
                }
            }
        }
        for delta in report.baseline.iter().filter(|d| d.regressed) {
            violations.push(Violation {
                gate: "baseline".into(),
                message: format!("regression against the baseline: {}", delta.describe()),
            });
        }
        GateResult {
            passed: violations.is_empty(),
            violations,
        }
    }
}
