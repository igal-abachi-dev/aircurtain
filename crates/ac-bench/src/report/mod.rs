//! Run reports and reporters (plan §11.6): text, JSON, JUnit, SARIF, Markdown and
//! GitHub annotations.
//!
//! A [`RunReport`] is deterministic for a fixed seed once [`RunReport::redact_timing`]
//! has nulled every latency and dropped the `meta` block (run id, timestamps).

pub mod github;
pub mod json;
pub mod junit;
pub mod markdown;
pub mod sarif;
pub mod text;

use std::io::{self, Write};

use serde::{Deserialize, Serialize};

use crate::{
    gate::{CaseDelta, GateResult},
    lint::LintReport,
    score::{AtK, CaseScore, Latency},
};

/// Which runner produced the report.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunKind {
    /// `bench chaos`.
    Chaos,
    /// `bench llm`.
    Llm,
}

impl RunKind {
    /// The name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chaos => "chaos",
            Self::Llm => "llm",
        }
    }
}

/// One trial.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TrialReport {
    /// 0-based attempt.
    pub attempt: u32,
    /// Whether every assertion held.
    pub passed: bool,
    /// `ok`, `error`, `tool_error`, `timeout`, `crash`, `tool_use`, `no_tool`,
    /// `refused`, `truncated`…
    pub outcome: String,
    /// Milliseconds (`null` with `--redact-timing`).
    pub latency_ms: Option<f64>,
    /// The faults injected, as `name` or `name:detail`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub faults: Vec<String>,
    /// Why it failed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<String>,
}

/// One case.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CaseReport {
    /// The case id.
    pub id: String,
    /// The tool it calls (chaos) or should pick (llm).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// The 1-based line of the case in the suite file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    /// The k of pass^k.
    pub k: u32,
    /// The score.
    pub score: CaseScore,
    /// Every trial, by attempt.
    pub trials: Vec<TrialReport>,
}

impl CaseReport {
    /// pass^k at the case's k.
    pub fn pass_hat_k(&self) -> f64 {
        self.score.pass_hat(self.k)
    }

    /// pass@k at the case's k.
    pub fn pass_at_k(&self) -> f64 {
        self.score.pass_at(self.k)
    }

    /// Whether every trial passed.
    pub fn passed(&self) -> bool {
        self.trials.iter().all(|t| t.passed)
    }
}

/// Suite-level numbers.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    /// Cases.
    pub cases: u32,
    /// Trials.
    pub trials: u32,
    /// Trials passed.
    pub passed: u32,
    /// Mean pass@1.
    pub pass_at_1: f64,
    /// Mean pass@k and pass^k for every k up to the smallest n.
    pub by_k: Vec<AtK>,
    /// Latency over all trials.
    pub latency: Latency,
}

/// What can't be deterministic: ids, times, provenance.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RunMeta {
    /// The run id (`run_<ulid>`).
    pub run_id: String,
    /// Start, microseconds since the epoch.
    pub started_at: i64,
    /// End, microseconds since the epoch.
    pub ended_at: i64,
    /// `GITHUB_SHA`, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_sha: Option<String>,
}

/// A whole run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunReport {
    /// The suite file, as given.
    pub suite: String,
    /// Chaos or LLM.
    pub kind: RunKind,
    /// The server name.
    pub server: String,
    /// The master seed.
    pub seed: u64,
    /// The default n.
    pub n: u32,
    /// The default k.
    pub k: u32,
    /// The model (LLM runs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// `output_config.effort` (LLM runs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Suite numbers.
    pub summary: Summary,
    /// Every case.
    pub cases: Vec<CaseReport>,
    /// Lint results, when lint ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lint: Option<LintReport>,
    /// The gate verdict.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gates: Option<GateResult>,
    /// Per-case deltas against `--baseline`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub baseline: Vec<CaseDelta>,
    /// Ids and times (omitted with `--redact-timing`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<RunMeta>,
}

impl RunReport {
    /// Fills `summary` from `cases`; `latencies` are all trial latencies.
    pub fn summarize(&mut self, latencies: &[std::time::Duration]) {
        let scores: Vec<&CaseScore> = self.cases.iter().map(|c| &c.score).collect();
        let min_n = scores.iter().map(|s| s.n).min().unwrap_or(0);
        let count = u32::try_from(self.cases.len()).unwrap_or(u32::MAX);
        let mean = |f: &dyn Fn(&CaseScore) -> f64| {
            if scores.is_empty() {
                0.0
            } else {
                scores.iter().map(|s| f(s)).sum::<f64>() / f64::from(count)
            }
        };
        self.summary = Summary {
            cases: count,
            trials: scores.iter().map(|s| s.n).sum(),
            passed: scores.iter().map(|s| s.c).sum(),
            pass_at_1: mean(&|s| s.pass_at_1),
            by_k: (1..=min_n)
                .map(|k| AtK {
                    k,
                    pass_at_k: mean(&|s| s.pass_at(k)),
                    pass_hat_k: mean(&|s| s.pass_hat(k)),
                })
                .collect(),
            latency: Latency::of(latencies),
        };
    }

    /// Suite pass^k at `k`.
    pub fn pass_hat_k(&self, k: u32) -> f64 {
        crate::score::suite_pass_hat_k(self.cases.iter().map(|c| &c.score), k)
    }

    /// Suite pass@k at `k`.
    pub fn pass_at_k(&self, k: u32) -> f64 {
        crate::score::suite_pass_at_k(self.cases.iter().map(|c| &c.score), k)
    }

    /// `--redact-timing`: every latency becomes `null` and `meta` is dropped, so a fixed
    /// seed gives a byte-identical report.
    pub fn redact_timing(&mut self) {
        self.meta = None;
        self.summary.latency = Latency::redacted();
        for case in &mut self.cases {
            case.score.latency = Latency::redacted();
            for trial in &mut case.trials {
                trial.latency_ms = None;
            }
        }
        for delta in &mut self.baseline {
            delta.base_p95_ms = None;
            delta.new_p95_ms = None;
        }
    }

    /// Reads a JSON report.
    pub fn from_json(text: &str) -> Result<Self, String> {
        serde_json::from_str(text).map_err(|e| format!("not an aircurtain bench report: {e}"))
    }
}

/// Writes a run.
pub trait Reporter {
    /// Writes `report` to `out`.
    fn write(&self, report: &RunReport, out: &mut dyn Write) -> io::Result<()>;
}

/// An output format (`--format`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    /// Human text.
    Text,
    /// The JSON report.
    Json,
    /// JUnit XML.
    Junit,
    /// SARIF 2.1.0.
    Sarif,
    /// A Markdown summary.
    Markdown,
    /// `::error` workflow commands.
    Github,
}

impl Format {
    /// Parses a `--format` value.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "text" => Some(Self::Text),
            "json" => Some(Self::Json),
            "junit" => Some(Self::Junit),
            "sarif" => Some(Self::Sarif),
            "markdown" | "md" => Some(Self::Markdown),
            "github" => Some(Self::Github),
            _ => None,
        }
    }

    /// The reporter for this format; `suite_file` is the path annotations and SARIF
    /// point at.
    pub fn reporter(self, suite_file: &str, color: bool) -> Box<dyn Reporter> {
        match self {
            Self::Text => Box::new(text::TextReporter { color }),
            Self::Json => Box::new(json::JsonReporter),
            Self::Junit => Box::new(junit::JunitReporter),
            Self::Sarif => Box::new(sarif::SarifReporter {
                artifact: Some(suite_file.to_owned()),
            }),
            Self::Markdown => Box::new(markdown::MarkdownReporter),
            Self::Github => Box::new(github::GithubReporter {
                file: suite_file.to_owned(),
            }),
        }
    }
}

/// `0.2222` → `0.22`.
pub fn ratio(value: f64) -> String {
    format!("{value:.2}")
}

/// A latency for humans (`-` when unknown).
pub fn millis(value: Option<f64>) -> String {
    value.map_or_else(|| "-".to_owned(), |ms| format!("{ms:.1} ms"))
}

/// The 1-based line of `- id: <id>` in a suite's text.
pub fn case_line(suite_text: &str, id: &str) -> Option<u64> {
    suite_text.lines().enumerate().find_map(|(i, line)| {
        let trimmed = line.trim_start();
        let rest = trimmed.strip_prefix("- ").unwrap_or(trimmed);
        let value = rest.strip_prefix("id:")?.trim().trim_matches(['"', '\'']);
        (value == id).then(|| u64::try_from(i).unwrap_or(0) + 1)
    })
}
