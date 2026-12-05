//! Persists a run as `bench_runs` + `bench_trials` rows through [`StoreControl`].

use std::time::Duration;

use ac_engine::{
    StoreControl, StoreRecord,
    telemetry::{BenchRunRow, BenchTrialRow},
};
use serde_json::json;

use crate::report::RunReport;

/// Writes `report` (which must carry `meta`) and its trials; `config` is the suite as
/// JSON. False when a row couldn't be queued or the flush timed out.
pub fn persist(report: &RunReport, config: &serde_json::Value, store: &dyn StoreControl) -> bool {
    let Some(meta) = &report.meta else {
        return false;
    };
    let summary = json!({
        "summary": report.summary,
        "gates": report.gates,
        "cases": report.cases.iter().map(|c| json!({
            "id": c.id,
            "k": c.k,
            "score": c.score,
        })).collect::<Vec<_>>(),
        "model": report.model,
        "effort": report.effort,
    });
    let mut ok = store.record(StoreRecord::BenchRun(Box::new(BenchRunRow {
        id: meta.run_id.clone(),
        suite: report.suite.clone(),
        kind: report.kind.as_str().to_owned(),
        git_sha: meta.git_sha.clone(),
        seed: i64::try_from(report.seed).unwrap_or(i64::MAX),
        n: i64::from(report.n),
        k: i64::from(report.k),
        config: config.to_string(),
        summary: Some(summary.to_string()),
        started_at: meta.started_at,
        ended_at: Some(meta.ended_at),
    })));
    for case in &report.cases {
        for trial in &case.trials {
            ok &= store.record(StoreRecord::BenchTrial(Box::new(BenchTrialRow {
                run_id: meta.run_id.clone(),
                case_id: case.id.clone(),
                attempt: i64::from(trial.attempt),
                passed: trial.passed,
                outcome: json!({"outcome": trial.outcome}).to_string(),
                latency_us: trial.latency_ms.map(|ms| (ms * 1000.0).round() as i64),
                faults: (!trial.faults.is_empty()).then(|| json!(trial.faults).to_string()),
                failure: (!trial.reasons.is_empty()).then(|| trial.reasons.join("; ")),
                frame_ids: None,
            })));
        }
    }
    ok && store.flush(Duration::from_secs(5))
}

/// Rebuilds a report from stored rows (for `--baseline <run-id>` and `bench compare`).
pub fn report_from_rows(run: &BenchRunRow, trials: &[BenchTrialRow]) -> Result<RunReport, String> {
    use crate::{
        report::{CaseReport, RunKind, RunMeta, Summary, TrialReport},
        score::CaseScore,
    };
    let summary: serde_json::Value = run
        .summary
        .as_deref()
        .map(serde_json::from_str)
        .transpose()
        .map_err(|e| format!("run {}: bad summary: {e}", run.id))?
        .unwrap_or_default();
    let mut cases = Vec::new();
    for case in summary
        .get("cases")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
    {
        let id = case
            .get("id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let score: CaseScore =
            serde_json::from_value(case.get("score").cloned().unwrap_or_default())
                .map_err(|e| format!("run {}: bad case score: {e}", run.id))?;
        let k = case
            .get("k")
            .and_then(serde_json::Value::as_u64)
            .and_then(|k| u32::try_from(k).ok())
            .unwrap_or(1);
        let trials = trials
            .iter()
            .filter(|t| t.case_id == id)
            .map(|t| TrialReport {
                attempt: u32::try_from(t.attempt).unwrap_or(0),
                passed: t.passed,
                outcome: serde_json::from_str::<serde_json::Value>(&t.outcome)
                    .ok()
                    .and_then(|v| {
                        v.get("outcome")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_owned)
                    })
                    .unwrap_or_else(|| t.outcome.clone()),
                latency_ms: t.latency_us.map(|us| us as f64 / 1000.0),
                faults: t
                    .faults
                    .as_deref()
                    .and_then(|f| serde_json::from_str(f).ok())
                    .unwrap_or_default(),
                reasons: t.failure.iter().cloned().collect(),
            })
            .collect();
        cases.push(CaseReport {
            id,
            tool: None,
            line: None,
            k,
            score,
            trials,
        });
    }
    let summary_block: Summary = summary
        .get("summary")
        .cloned()
        .and_then(|s| serde_json::from_value(s).ok())
        .unwrap_or_default();
    Ok(RunReport {
        suite: run.suite.clone(),
        kind: if run.kind == "llm" {
            RunKind::Llm
        } else {
            RunKind::Chaos
        },
        server: serde_json::from_str::<serde_json::Value>(&run.config)
            .ok()
            .and_then(|c| {
                c.pointer("/server/name")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_default(),
        seed: u64::try_from(run.seed).unwrap_or(0),
        n: u32::try_from(run.n).unwrap_or(0),
        k: u32::try_from(run.k).unwrap_or(0),
        model: summary
            .get("model")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        effort: summary
            .get("effort")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        summary: summary_block,
        cases,
        lint: None,
        gates: summary
            .get("gates")
            .cloned()
            .and_then(|g| serde_json::from_value(g).ok()),
        baseline: Vec::new(),
        meta: Some(RunMeta {
            run_id: run.id.clone(),
            started_at: run.started_at,
            ended_at: run.ended_at.unwrap_or(run.started_at),
            git_sha: run.git_sha.clone(),
        }),
    })
}
