//! Bench (plan §12.1 #7, §12.2): `GET /api/v1/bench/runs`, `GET /api/v1/bench/runs/{id}`
//! (with its trials) and `POST /api/v1/bench/export-case {frame_id}` (a recorded
//! `tools/call` as a `bench.yaml` case).

use ac_store::{BenchRunRow, BenchTrialRow};
use axum::{
    Json,
    extract::{
        Path, Query, State,
        rejection::{JsonRejection, QueryRejection},
    },
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{bad_request, not_found, with_store};
use crate::{security::api_error, server::AppState};

/// `?limit` (default 50, at most 500).
#[derive(Debug, Default, Deserialize)]
pub struct RunsParams {
    /// Page size.
    pub limit: Option<usize>,
}

/// A JSON text column as JSON (the text itself when it isn't JSON).
fn parsed(text: Option<&str>) -> Value {
    text.map_or(Value::Null, |t| {
        serde_json::from_str(t).unwrap_or_else(|_| Value::String(t.to_owned()))
    })
}

/// A run row for the UI.
pub fn run_json(run: &BenchRunRow) -> Value {
    json!({
        "id": run.id,
        "suite": run.suite,
        "kind": run.kind,
        "git_sha": run.git_sha,
        "seed": run.seed,
        "n": run.n,
        "k": run.k,
        "config": parsed(Some(&run.config)),
        "summary": parsed(run.summary.as_deref()),
        "started_at": run.started_at,
        "ended_at": run.ended_at,
    })
}

/// A trial row for the UI.
pub fn trial_json(trial: &BenchTrialRow) -> Value {
    let outcome = parsed(Some(&trial.outcome));
    let outcome = outcome.get("outcome").cloned().unwrap_or(outcome);
    json!({
        "case_id": trial.case_id,
        "attempt": trial.attempt,
        "passed": trial.passed,
        "outcome": outcome,
        "latency_ms": trial.latency_us.map(|us| us as f64 / 1000.0),
        "faults": parsed(trial.faults.as_deref()),
        "failure": trial.failure,
        "frame_ids": parsed(trial.frame_ids.as_deref()),
    })
}

/// Runs, newest first.
pub async fn runs(
    State(state): State<AppState>,
    params: Result<Query<RunsParams>, QueryRejection>,
) -> Response {
    let Ok(Query(params)) = params else {
        return bad_request("limit is a number");
    };
    let limit = params.limit.unwrap_or(50).min(500);
    match with_store(&state, move |store| store.bench_runs(limit)).await {
        Ok(rows) => Json(rows.iter().map(run_json).collect::<Vec<_>>()).into_response(),
        Err(response) => response,
    }
}

/// One run and its trials (by case, then attempt).
pub async fn run(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let found = with_store(&state, move |store| {
        let Some(run) = store.bench_run(&id)? else {
            return Ok(None);
        };
        let trials = store.bench_trials(&id)?;
        Ok(Some((run, trials)))
    })
    .await;
    match found {
        Ok(Some((run, mut trials))) => {
            trials.sort_by(|a, b| a.case_id.cmp(&b.case_id).then(a.attempt.cmp(&b.attempt)));
            let mut body = run_json(&run);
            if let Value::Object(map) = &mut body {
                map.insert(
                    "trials".into(),
                    Value::Array(trials.iter().map(trial_json).collect()),
                );
            }
            Json(body).into_response()
        }
        Ok(None) => not_found("bench run"),
        Err(response) => response,
    }
}

/// `{frame_id}`.
#[derive(Debug, Deserialize)]
pub struct ExportCase {
    /// A `tools/call` request frame, or its response.
    pub frame_id: i64,
}

/// A case id from a tool name and the frame: `[a-z0-9-]`.
fn case_id(tool: &str, frame: i64) -> String {
    let mut id: String = tool
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    id = id.trim_matches('-').to_owned();
    if id.is_empty() {
        id = "call".into();
    }
    format!("{id}-{frame}")
}

/// The `bench.yaml` case for a call: JSON values inside YAML flow style (JSON is YAML).
pub fn case_yaml(id: &str, tool: &str, args: &Value) -> String {
    format!(
        "- id: {id}\n  call: {{ tool: {}, args: {} }}\n  expect: {{ no_error: true, output_schema_valid: true }}\n",
        Value::String(tool.to_owned()),
        args
    )
}

/// The frame (or, for a response, its request) as a `bench.yaml` case:
/// `{yaml, case, server}`.
pub async fn export_case(
    State(state): State<AppState>,
    body: Result<Json<ExportCase>, JsonRejection>,
) -> Response {
    let Ok(Json(ExportCase { frame_id })) = body else {
        return bad_request("expected {\"frame_id\": <number>}");
    };
    let found = with_store(&state, move |store| {
        let Some(detail) = store.frame(frame_id)? else {
            return Ok(None);
        };
        let session = store.session(&detail.row.session_id)?;
        let request =
            if detail.row.method.as_deref() == Some("tools/call") && detail.row.kind == "request" {
                Some(detail)
            } else {
                match detail.pair.as_ref().map(|p| p.id) {
                    Some(pair) => store.frame(pair)?,
                    None => None,
                }
            };
        Ok(Some((request, session.and_then(|s| s.name))))
    })
    .await;
    let (request, server) = match found {
        Ok(Some(found)) => found,
        Ok(None) => return not_found("frame"),
        Err(response) => return response,
    };
    let call = request
        .filter(|r| r.row.method.as_deref() == Some("tools/call"))
        .and_then(|r| serde_json::from_slice::<Value>(&r.raw).ok())
        .and_then(|raw| {
            let params = raw.get("params")?;
            let tool = params.get("name")?.as_str()?.to_owned();
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            Some((tool, args))
        });
    let Some((tool, args)) = call else {
        return api_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "not_a_tool_call",
            "only a tools/call frame (or its response) becomes a bench case",
        );
    };
    let id = case_id(&tool, frame_id);
    Json(json!({
        "yaml": case_yaml(&id, &tool, &args),
        "case": {
            "id": id,
            "call": {"tool": tool, "args": args},
            "expect": {"no_error": true, "output_schema_valid": true},
        },
        "server": server,
    }))
    .into_response()
}
