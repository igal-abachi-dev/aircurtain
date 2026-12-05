//! `LlmRunner` (plan §11.2, §15.9): every LLM case × n trials through a provider, over
//! the virtualized `tools/list`, scored into a [`RunReport`]; with a cost guard.
//!
//! A trial fails when an assertion fails, when the model refused (`refused`) or ran out of
//! tokens (`truncated`), when the provider gave no answer, or when the served model isn't
//! the requested one (a server-side fallback would change the model under test).

use std::time::{Duration, Instant};

use serde_json::Value;

use super::{LlmProvider, Outcome, RouteRequest, ToolDef, Usage};
use crate::{
    assert::{LlmAssertion, LlmObservation, llm_assertions, llm_failures},
    chaos::runner::now_ms,
    report::{CaseReport, RunKind, RunMeta, RunReport, TrialReport, case_line},
    score::CaseScore,
    suite::{LlmSpec, Suite},
    tokens::{Heuristic, TokenEstimator},
};

/// The default model (plan §11.2): set `llm.model` to what production runs.
pub const DEFAULT_MODEL: &str = "claude-opus-5-5";

/// Options from the command line.
#[derive(Clone, Debug, Default)]
pub struct LlmOptions {
    /// The suite file, as reported.
    pub suite_file: String,
    /// The suite text (for case line numbers).
    pub suite_text: String,
    /// `-n`.
    pub n: Option<u32>,
    /// `-k`.
    pub k: Option<u32>,
    /// `--seed` (recorded; model sampling isn't seeded).
    pub seed: Option<u64>,
    /// The run id for `meta`.
    pub run_id: String,
    /// `--max-input-tokens` (cache reads included).
    pub max_input_tokens: Option<u64>,
    /// `--max-output-tokens`.
    pub max_output_tokens: Option<u64>,
}

/// Why a run stopped.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LlmRunError {
    /// The suite has no `llm:` block or a CEL check doesn't compile.
    #[error("{0}")]
    Suite(String),
    /// A token budget would be exceeded.
    #[error("{0}")]
    Budget(String),
}

/// A finished run.
#[derive(Debug)]
pub struct LlmRun {
    /// The report.
    pub report: RunReport,
    /// Total usage.
    pub usage: Usage,
    /// Total retries (not trials).
    pub retries: u32,
}

/// The `llm:` block, or a suite error.
pub fn spec(suite: &Suite) -> Result<&LlmSpec, LlmRunError> {
    suite
        .llm
        .as_ref()
        .ok_or_else(|| LlmRunError::Suite("the suite has no llm: block".into()))
}

/// Compiles every LLM case's assertions.
pub fn check_suite(suite: &Suite) -> Result<(), LlmRunError> {
    for case in &spec(suite)?.cases {
        llm_assertions(&case.expect)
            .map_err(|e| LlmRunError::Suite(format!("llm case {}: {e}", case.id)))?;
    }
    Ok(())
}

/// The tools as the model sees them.
pub fn tool_defs(tools: &[Value]) -> Vec<ToolDef> {
    tools.iter().filter_map(ToolDef::from_mcp).collect()
}

/// A request's input tokens, estimated with `tokens` (tools) and the heuristic (text).
pub fn estimate_request(
    tools: &[Value],
    system: Option<&str>,
    prompt: &str,
    tokens: &dyn TokenEstimator,
) -> u64 {
    let refs: Vec<&Value> = tools.iter().collect();
    let text = system.unwrap_or_default().len() + prompt.len();
    tokens.list_tokens(&refs) + (text as u64 * 2).div_ceil(7)
}

/// The `--dry-run` estimate: per case `(id, trials, input tokens per request)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Estimate {
    /// Per case.
    pub cases: Vec<(String, u32, u64)>,
}

impl Estimate {
    /// Requests in all.
    pub fn requests(&self) -> u64 {
        self.cases.iter().map(|(_, n, _)| u64::from(*n)).sum()
    }

    /// Input tokens in all (before caching).
    pub fn input_tokens(&self) -> u64 {
        self.cases
            .iter()
            .map(|(_, n, per)| u64::from(*n) * per)
            .sum()
    }
}

/// Estimates the run without calling the model.
pub fn estimate(
    suite: &Suite,
    tools: &[Value],
    opts: &LlmOptions,
    tokens: &dyn TokenEstimator,
) -> Result<Estimate, LlmRunError> {
    let llm = spec(suite)?;
    Ok(Estimate {
        cases: llm
            .cases
            .iter()
            .map(|case| {
                (
                    case.id.clone(),
                    opts.n.or(case.n).unwrap_or(suite.defaults.n),
                    estimate_request(tools, llm.system.as_deref(), &case.prompt, tokens),
                )
            })
            .collect(),
    })
}

struct Trial {
    attempt: u32,
    passed: bool,
    outcome: String,
    latency: Option<Duration>,
    reasons: Vec<String>,
    usage: Usage,
    retries: u32,
}

/// Whether `served` is `requested` (or a dated snapshot of it).
fn same_model(requested: &str, served: &str) -> bool {
    served == requested
        || served
            .strip_prefix(requested)
            .and_then(|rest| rest.strip_prefix('-'))
            .is_some_and(|date| !date.is_empty() && date.chars().all(|c| c.is_ascii_digit()))
}

async fn trial(
    provider: &dyn LlmProvider,
    req: &RouteRequest,
    tools: &[Value],
    assertions: &[Box<dyn LlmAssertion>],
    attempt: u32,
) -> Trial {
    let started = Instant::now();
    let answer = provider.route(req).await;
    let latency = started.elapsed();
    let response = match answer {
        Ok(response) => response,
        Err(error) => {
            return Trial {
                attempt,
                passed: false,
                outcome: "error".into(),
                latency: None,
                reasons: vec![format!("provider: {error}")],
                usage: Usage::default(),
                retries: 0,
            };
        }
    };
    let mut obs = LlmObservation::default();
    let mut reasons = Vec::new();
    match &response.outcome {
        Outcome::ToolUse { name, input } => {
            obs.tool = Some(name.clone());
            obs.args = Some(input.clone());
            obs.input_schema = tools
                .iter()
                .find(|t| t.get("name").and_then(Value::as_str) == Some(name))
                .and_then(|t| t.get("inputSchema"))
                .cloned();
        }
        Outcome::NoTool => obs.note = Some("the model answered without a tool".into()),
        Outcome::Refused { category } => {
            let why = match category {
                Some(category) => format!("refused ({category})"),
                None => "refused".to_owned(),
            };
            obs.note = Some(why.clone());
            reasons.push(why);
        }
        Outcome::Truncated => {
            obs.note = Some("max_tokens".into());
            reasons.push("truncated: the model ran out of output tokens".into());
        }
    }
    if let Some(served) = &response.served_model
        && !same_model(provider.model(), served)
    {
        reasons.push(format!(
            "served by {served}, not the requested {}",
            provider.model()
        ));
    }
    reasons.extend(llm_failures(assertions, &obs));
    Trial {
        attempt,
        passed: reasons.is_empty(),
        outcome: response.outcome.as_str().to_owned(),
        latency: Some(latency),
        reasons,
        usage: response.usage,
        retries: response.retries,
    }
}

/// Runs the suite's LLM cases over `tools` (the virtualized `tools/list`).
pub async fn run(
    suite: &Suite,
    tools: &[Value],
    provider: &dyn LlmProvider,
    opts: &LlmOptions,
) -> Result<LlmRun, LlmRunError> {
    check_suite(suite)?;
    let llm = spec(suite)?;
    let started_at = now_ms();
    let concurrency = usize::try_from(suite.defaults.concurrency.max(1)).unwrap_or(1);
    let defs = tool_defs(tools);
    let mut used = Usage::default();
    let mut retries = 0;
    let mut cases = Vec::new();
    let mut latencies = Vec::new();
    for case in &llm.cases {
        let n = opts.n.or(case.n).unwrap_or(suite.defaults.n);
        let k = opts.k.or(case.k).unwrap_or(suite.defaults.k);
        let assertions =
            llm_assertions(&case.expect).map_err(|e| LlmRunError::Suite(e.to_string()))?;
        let req = RouteRequest {
            system: llm.system.clone(),
            prompt: case.prompt.clone(),
            tools: defs.clone(),
        };
        let per_request = estimate_request(tools, llm.system.as_deref(), &case.prompt, &Heuristic);
        let mut trials = Vec::new();
        let mut attempt = 0;
        while attempt < n {
            let batch: Vec<u32> = (attempt..n.min(attempt + concurrency as u32)).collect();
            attempt += batch.len() as u32;
            if let Some(max) = opts.max_input_tokens {
                let next = used.input + used.cache_read + per_request * batch.len() as u64;
                if next > max {
                    return Err(LlmRunError::Budget(format!(
                        "stopped before case {}: the next {} requests would bring input to about {next} tokens, over --max-input-tokens {max}",
                        case.id,
                        batch.len()
                    )));
                }
            }
            let futures = batch
                .into_iter()
                .map(|a| trial(provider, &req, tools, &assertions, a));
            for done in futures::future::join_all(futures).await {
                used.input += done.usage.input;
                used.output += done.usage.output;
                used.cache_read += done.usage.cache_read;
                retries += done.retries;
                trials.push(done);
            }
            if let Some(max) = opts.max_output_tokens
                && used.output > max
            {
                return Err(LlmRunError::Budget(format!(
                    "stopped in case {}: {} output tokens used, over --max-output-tokens {max}",
                    case.id, used.output
                )));
            }
            if let Some(max) = opts.max_input_tokens
                && used.input + used.cache_read > max
            {
                return Err(LlmRunError::Budget(format!(
                    "stopped in case {}: {} input tokens used, over --max-input-tokens {max}",
                    case.id,
                    used.input + used.cache_read
                )));
            }
        }
        trials.sort_by_key(|t| t.attempt);
        let passed: Vec<bool> = trials.iter().map(|t| t.passed).collect();
        let case_latencies: Vec<Duration> = trials.iter().filter_map(|t| t.latency).collect();
        latencies.extend(case_latencies.iter().copied());
        cases.push(CaseReport {
            id: case.id.clone(),
            tool: case.expect.tool.clone(),
            line: case_line(&opts.suite_text, &case.id),
            k,
            score: CaseScore::new(&passed, &case_latencies),
            trials: trials
                .into_iter()
                .map(|t| TrialReport {
                    attempt: t.attempt,
                    passed: t.passed,
                    outcome: t.outcome,
                    latency_ms: t.latency.map(|l| l.as_secs_f64() * 1000.0),
                    faults: Vec::new(),
                    reasons: t.reasons,
                })
                .collect(),
        });
    }
    let mut report = RunReport {
        suite: opts.suite_file.clone(),
        kind: RunKind::Llm,
        server: suite.server.name.clone(),
        seed: opts.seed.unwrap_or(suite.defaults.seed),
        n: opts.n.unwrap_or(suite.defaults.n),
        k: opts.k.unwrap_or(suite.defaults.k),
        model: Some(provider.model().to_owned()),
        effort: llm.effort.clone(),
        summary: Default::default(),
        cases,
        lint: None,
        gates: None,
        baseline: Vec::new(),
        meta: Some(RunMeta {
            run_id: opts.run_id.clone(),
            started_at,
            ended_at: now_ms(),
            git_sha: std::env::var("GITHUB_SHA").ok().filter(|s| !s.is_empty()),
        }),
    };
    report.summarize(&latencies);
    Ok(LlmRun {
        report,
        usage: used,
        retries,
    })
}
