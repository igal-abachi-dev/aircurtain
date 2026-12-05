//! `ChaosRunner` (plan §11.1, §15.9): every case × n trials against the server, through
//! the real pipeline, with seeded faults; scored into a [`RunReport`].
//!
//! Scheduling: cases run in suite order. A case's trials run in batches of up to
//! `concurrency`; a trial with a disruptive fault (malformed frame, slow reader, restart,
//! cancel) runs alone so it can't disturb another trial. When the server dies (a crash),
//! it is started again before the next batch. Faults come from [`FaultPlan`], so they
//! don't depend on the scheduling.

use std::{
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use ac_engine::PolicyMode;
use ac_proto::AcCode;
use ac_proxy::SessionDeps;
use serde_json::{Value, json};

use super::{
    fuzz::mutate,
    host::CallError,
    plan::{FaultPlan, TrialFaults},
    server::{BenchServer, BenchTarget},
};
use crate::{
    assert::{Assertion, TrialObservation, chaos_assertions, failures, schema_errors},
    report::{CaseReport, RunKind, RunMeta, RunReport, TrialReport, case_line},
    score::CaseScore,
    suite::{ResolvedCase, Suite},
};

/// Builds the session dependencies for each (re)start of the server.
pub type DepsFactory = Arc<dyn Fn() -> SessionDeps + Send + Sync>;

/// How long the server may take to start and list its tools.
pub const STARTUP_TIMEOUT: Duration = Duration::from_secs(60);

/// Options from the command line.
#[derive(Clone, Debug, Default)]
pub struct ChaosOptions {
    /// The suite file, as reported.
    pub suite_file: String,
    /// The suite text (for case line numbers).
    pub suite_text: String,
    /// `-n`: trials per case (overrides the suite).
    pub n: Option<u32>,
    /// `-k`: the k of pass^k (overrides the suite).
    pub k: Option<u32>,
    /// `--seed`.
    pub seed: Option<u64>,
    /// The policy mode the deps were built for.
    pub policy_mode: PolicyMode,
    /// The run id for `meta`.
    pub run_id: String,
}

/// Why a run couldn't happen.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RunError {
    /// The suite is unusable (a CEL expression that doesn't compile).
    #[error("{0}")]
    Suite(String),
    /// The server couldn't be started.
    #[error("{0}")]
    Server(String),
}

/// A finished run.
#[derive(Debug)]
pub struct ChaosRun {
    /// The report (no gates, lint or baseline yet).
    pub report: RunReport,
    /// The server's tools (for the lint gate).
    pub tools: Vec<Value>,
    /// `tools/list` again after the last trial, from the same server process (`None`
    /// when it failed): what `audit`'s rug-pull check compares with `tools`.
    pub tools_after: Option<Vec<Value>>,
}

/// One case, ready to run.
struct CaseSpec {
    resolved: ResolvedCase,
    n: u32,
    k: u32,
    input_schema: Value,
    output_schema: Option<Value>,
    listed: bool,
    assertions: Vec<Box<dyn Assertion>>,
    plan: Vec<TrialFaults>,
}

/// One trial's raw result.
struct Trial {
    attempt: u32,
    obs: TrialObservation,
    outcome: String,
    labels: Vec<String>,
    extra: Vec<String>,
}

/// Unix milliseconds.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn disruptive(faults: &TrialFaults) -> bool {
    faults.malformed.is_some()
        || faults.slow_reader_ms.is_some()
        || faults.restart
        || faults.cancel_after_ms.is_some()
}

/// The fault plan of every trial, without running anything (`--dry-run`).
pub fn plan(suite: &Suite, opts: &ChaosOptions) -> Vec<(String, u32, Vec<String>)> {
    let plan = FaultPlan::new(opts.seed.unwrap_or(suite.defaults.seed));
    let mut out = Vec::new();
    for resolved in suite.resolved() {
        let profiles: Vec<_> = suite.profiles_of(&resolved.case).map(|(_, p)| p).collect();
        let n = opts.n.unwrap_or(resolved.n);
        for attempt in 0..n {
            let faults = plan.for_trial(&profiles, &resolved.case.id, attempt);
            let mut labels = faults.labels();
            if let Some(strategies) = &faults.fuzz {
                let names: Vec<&str> = strategies.iter().map(|s| s.as_str()).collect();
                labels.insert(0, format!("arg_fuzz:{}", names.join("|")));
            }
            out.push((resolved.case.id.clone(), attempt, labels));
        }
    }
    out
}

/// Compiles every case's assertions (exit 2 material).
pub fn check_suite(suite: &Suite) -> Result<(), String> {
    for case in &suite.cases {
        chaos_assertions(&case.expect).map_err(|e| format!("case {}: {e}", case.id))?;
    }
    Ok(())
}

async fn start(
    target: &BenchTarget,
    suite: &Suite,
    deps: &DepsFactory,
    opts: &ChaosOptions,
) -> Result<BenchServer, String> {
    BenchServer::start(
        target,
        &suite.server.name,
        opts.policy_mode,
        deps(),
        STARTUP_TIMEOUT,
    )
    .await
}

/// Runs the suite's cases against `target`.
pub async fn run(
    suite: &Suite,
    target: &BenchTarget,
    deps: DepsFactory,
    opts: &ChaosOptions,
) -> Result<ChaosRun, RunError> {
    check_suite(suite).map_err(RunError::Suite)?;
    let started_at = now_ms();
    let seed = opts.seed.unwrap_or(suite.defaults.seed);
    let fault_plan = FaultPlan::new(seed);
    let concurrency = usize::try_from(suite.defaults.concurrency.max(1)).unwrap_or(1);
    let mut server = start(target, suite, &deps, opts)
        .await
        .map_err(RunError::Server)?;
    let tools = server.tools.clone();
    let mut cases = Vec::new();
    let mut latencies = Vec::new();
    for resolved in suite.resolved() {
        let profiles: Vec<_> = suite.profiles_of(&resolved.case).map(|(_, p)| p).collect();
        let n = opts.n.unwrap_or(resolved.n);
        let k = opts.k.unwrap_or(resolved.k);
        let tool = server.tool(&resolved.case.call.tool).cloned();
        let spec = CaseSpec {
            input_schema: tool
                .as_ref()
                .and_then(|t| t.get("inputSchema"))
                .cloned()
                .unwrap_or_else(|| json!({"type": "object"})),
            output_schema: tool.as_ref().and_then(|t| t.get("outputSchema")).cloned(),
            listed: tool.is_some(),
            assertions: chaos_assertions(&resolved.case.expect).map_err(RunError::Suite)?,
            plan: (0..n)
                .map(|a| fault_plan.for_trial(&profiles, &resolved.case.id, a))
                .collect(),
            resolved,
            n,
            k,
        };
        let mut trials = Vec::new();
        let mut attempt = 0;
        while attempt < spec.n {
            // A batch: one disruptive trial alone, or up to `concurrency` others.
            let mut batch = Vec::new();
            while attempt < spec.n && batch.len() < concurrency {
                let faults = spec.plan.get(attempt as usize).cloned().unwrap_or_default();
                if disruptive(&faults) && !batch.is_empty() {
                    break;
                }
                let alone = disruptive(&faults);
                batch.push((attempt, faults));
                attempt += 1;
                if alone {
                    break;
                }
            }
            if !server.alive() {
                server.stop().await;
                match start(target, suite, &deps, opts).await {
                    Ok(fresh) => server = fresh,
                    Err(error) => {
                        return Err(RunError::Server(format!(
                            "the server could not be restarted after it exited: {error}"
                        )));
                    }
                }
            }
            let futures = batch
                .into_iter()
                .map(|(attempt, faults)| trial(&server, &spec, attempt, faults));
            trials.extend(futures::future::join_all(futures).await);
        }
        let report = score_case(&spec, trials, &opts.suite_text, &mut latencies);
        cases.push(report);
    }
    let tools_after = if server.alive() {
        server.host.list_tools(STARTUP_TIMEOUT).await.ok()
    } else {
        None
    };
    server.stop().await;
    let mut report = RunReport {
        suite: opts.suite_file.clone(),
        kind: RunKind::Chaos,
        server: suite.server.name.clone(),
        seed,
        n: opts.n.unwrap_or(suite.defaults.n),
        k: opts.k.unwrap_or(suite.defaults.k),
        model: None,
        effort: None,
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
    Ok(ChaosRun {
        report,
        tools,
        tools_after,
    })
}

fn score_case(
    spec: &CaseSpec,
    mut trials: Vec<Trial>,
    suite_text: &str,
    latencies: &mut Vec<Duration>,
) -> CaseReport {
    trials.sort_by_key(|t| t.attempt);
    let reference = trials
        .iter()
        .find(|t| {
            t.obs.fuzzed.is_none()
                && !t.obs.cancelled
                && !t.obs.restarted
                && t.obs.result().is_some()
        })
        .and_then(|t| t.obs.result().cloned());
    let mut passed = Vec::new();
    let mut case_latencies = Vec::new();
    let mut reports = Vec::new();
    for mut trial in trials {
        trial.obs.reference = reference.clone();
        let mut reasons = failures(&spec.assertions, &trial.obs);
        reasons.extend(trial.extra);
        let ok = reasons.is_empty();
        passed.push(ok);
        let latency = trial.obs.response.is_some().then_some(trial.obs.latency);
        if let Some(latency) = latency {
            case_latencies.push(latency);
            latencies.push(latency);
        }
        reports.push(TrialReport {
            attempt: trial.attempt,
            passed: ok,
            outcome: trial.outcome,
            latency_ms: latency.map(|l| l.as_secs_f64() * 1000.0),
            faults: trial.labels,
            reasons,
        });
    }
    CaseReport {
        id: spec.resolved.case.id.clone(),
        tool: Some(spec.resolved.case.call.tool.clone()),
        line: case_line(suite_text, &spec.resolved.case.id),
        k: spec.k,
        score: CaseScore::new(&passed, &case_latencies),
        trials: reports,
    }
}

fn outcome_of(obs: &TrialObservation, error: Option<&CallError>) -> String {
    if obs.cancelled {
        return "cancelled".into();
    }
    if obs.restarted {
        return "restarted".into();
    }
    let code = obs
        .response
        .as_ref()
        .and_then(|r| r.pointer("/error/code"))
        .and_then(Value::as_i64);
    match (&obs.response, error) {
        // The session's answer for requests in flight when the server exited.
        (Some(_), _) if code == Some(i64::from(AcCode::UpstreamUnavailable.code())) => {
            "crash".into()
        }
        (Some(response), _) if response.get("error").is_some() => "error".into(),
        (Some(_), _) if obs.is_error() => "tool_error".into(),
        (Some(_), _) => "ok".into(),
        (None, Some(CallError::Timeout(_))) => "timeout".into(),
        (None, _) => "crash".into(),
    }
}

async fn trial(server: &BenchServer, spec: &CaseSpec, attempt: u32, faults: TrialFaults) -> Trial {
    let case = &spec.resolved.case;
    let timeout = spec.resolved.timeout;
    let host = &server.host;
    let mut labels = faults.labels();
    let mut extra = Vec::new();
    if !spec.listed && !server.tools.is_empty() {
        extra.push(format!("the server lists no tool named {}", case.call.tool));
    }
    let mut args = case.call.args.clone();
    let mut fuzzed = None;
    if let Some(strategies) = &faults.fuzz {
        let (mutated, mutation) = mutate(
            &spec.input_schema,
            &args,
            &mut faults.fuzz_rng(),
            strategies,
        );
        let valid = schema_errors(&spec.input_schema, &mutated)
            .map(|errors| errors.is_empty())
            .unwrap_or(true);
        fuzzed = Some(valid);
        labels.insert(0, mutation.label());
        args = mutated;
    }
    let skip = |labels: &mut Vec<String>, prefix: &str, why: &str| {
        for label in labels.iter_mut().filter(|l| l.starts_with(prefix)) {
            label.push_str(&format!(" (skipped: {why})"));
        }
    };
    if let Some(kind) = faults.malformed {
        match &server.chaos {
            Some(chaos) => {
                chaos.malformed(kind).await;
            }
            None => skip(&mut labels, "malformed_frame", "http"),
        }
    }
    if let Some(ms) = faults.slow_reader_ms {
        match &server.chaos {
            Some(chaos) => chaos.slow_reader(Duration::from_millis(ms)).await,
            None => skip(&mut labels, "slow_reader", "http"),
        }
    }
    let params = json!({"name": case.call.tool, "arguments": args});
    let started = Instant::now();
    let primary = host.start("tools/call", params.clone()).await;
    let copies =
        faults.burst.map_or(0, |size| size.saturating_sub(1)) + u32::from(faults.duplicate_request);
    let mut extras = Vec::new();
    for _ in 0..copies {
        extras.push(host.start("tools/call", params.clone()).await);
    }
    let mut restarted = false;
    if faults.restart {
        tokio::time::sleep(Duration::from_millis(20)).await;
        match server.restart().await {
            Ok(true) => restarted = true,
            Ok(false) => skip(
                &mut labels,
                "restart",
                if server.chaos.is_some() {
                    "legacy"
                } else {
                    "http"
                },
            ),
            Err(error) => extra.push(format!("restart: {error}")),
        }
    }
    let mut obs = TrialObservation {
        tool: case.call.tool.clone(),
        output_schema: spec.output_schema.clone(),
        modern: host.modern(),
        fuzzed,
        restarted,
        ..TrialObservation::default()
    };
    let mut error = None;
    let mut cancelled_id = None;
    match primary {
        Ok((id, rx)) => {
            let wait = host.wait(id, rx, timeout);
            tokio::pin!(wait);
            let answer = match faults.cancel_after_ms {
                Some(ms) => tokio::select! {
                    answer = &mut wait => Some(answer),
                    () = tokio::time::sleep(Duration::from_millis(ms)) => None,
                },
                None => Some(wait.await),
            };
            match answer {
                Some(Ok(response)) => {
                    obs.latency = started.elapsed();
                    obs.response = Some(response);
                }
                Some(Err(e)) => {
                    obs.failure = Some(e.to_string());
                    error = Some(e);
                }
                None => {
                    let _ = host.cancel(id).await;
                    obs.cancelled = true;
                    cancelled_id = Some(id);
                }
            }
        }
        Err(e) => {
            obs.failure = Some(e.to_string());
            error = Some(e);
        }
    }
    let mut lost = 0;
    for copy in extras {
        let answered = match copy {
            Ok((id, rx)) => host.wait(id, rx, timeout).await.is_ok(),
            Err(_) => false,
        };
        lost += u32::from(!answered);
    }
    if lost > 0 {
        extra.push(format!(
            "{lost} of {copies} concurrent copies of the call got no response"
        ));
    }
    obs.healthy_after = Some(host.probe().await);
    if let Some(id) = cancelled_id {
        obs.late_messages = host.late(id);
    }
    let outcome = outcome_of(&obs, error.as_ref());
    Trial {
        attempt,
        obs,
        outcome,
        labels,
        extra,
    }
}
