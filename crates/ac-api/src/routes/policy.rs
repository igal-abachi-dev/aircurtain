//! `/api/v1/policy` (plan §12.2): the policy in force, previewed and applied edits, and
//! explain.

use std::sync::Arc;

use ac_engine::{
    PolicyMode,
    policy::{CompiledPolicy, explain::explain as run_explain},
};
use axum::{
    Json,
    extract::{State, rejection::JsonRejection},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::Value;

use super::{bad_request, with_store};
use crate::{
    dto::{
        ExplainRequestDto, ExplainResponseDto, PolicyApplyRequestDto, PolicyApplyResponseDto,
        PolicyDiagnosticDto, PolicyDto, PolicyPreviewRequestDto, PolicyServerDto,
    },
    policy_writer::{self, WriteError, sha_hex},
    security::api_error,
    server::AppState,
};

/// `dev`, `policy`, `locked` or `monitor`.
pub fn mode_name(mode: PolicyMode) -> &'static str {
    match mode {
        PolicyMode::Dev => "dev",
        PolicyMode::Policy => "policy",
        PolicyMode::Locked => "locked",
        PolicyMode::Monitor => "monitor",
    }
}

fn policy_path(state: &AppState) -> Option<std::path::PathBuf> {
    state
        .policy
        .as_ref()?
        .loader()
        .map(|loader| loader.path.clone())
}

fn no_policy() -> Response {
    api_error(
        StatusCode::CONFLICT,
        "no_policy",
        "running in dev mode without a policy file; create mcp-policy.yaml first",
    )
}

fn write_error(error: &WriteError) -> Response {
    match error {
        WriteError::Conflict { .. } => api_error(
            StatusCode::CONFLICT,
            "conflict",
            "file changed on disk — reload preview",
        ),
        WriteError::NotSurgical(_) => api_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "not_surgical",
            &error.to_string(),
        ),
        WriteError::Invalid(_) => api_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_op",
            &error.to_string(),
        ),
        WriteError::Io(_) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "io_error",
            &error.to_string(),
        ),
    }
}

/// The policy in force.
pub async fn get(State(state): State<AppState>) -> Response {
    let policy: Arc<CompiledPolicy> = state
        .policy
        .as_ref()
        .map_or_else(|| Arc::new(CompiledPolicy::dev()), |p| p.current());
    let path = policy_path(&state);
    let sha = path
        .as_ref()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| sha_hex(&t));
    let servers = policy
        .server_names()
        .map(|name| {
            let server = policy.server(name);
            PolicyServerDto {
                name: name.to_owned(),
                tool_rules: server
                    .map(|s| s.rules().map(|r| r.pattern.clone()).collect())
                    .unwrap_or_default(),
                allows_everything: server.is_some_and(|s| s.allows_everything()),
            }
        })
        .collect();
    let errors = state
        .policy
        .as_ref()
        .and_then(|p| p.last_error())
        .map(|e| {
            e.0.iter()
                .map(|d| PolicyDiagnosticDto {
                    file: d.file.clone(),
                    line: u32::try_from(d.line).unwrap_or(0),
                    column: u32::try_from(d.column).unwrap_or(0),
                    message: d.message.clone(),
                    rule: d.rule.clone(),
                })
                .collect()
        })
        .unwrap_or_default();
    Json(PolicyDto {
        path: path.map(|p| p.display().to_string()),
        sha,
        mode: mode_name(policy.mode).to_owned(),
        servers,
        errors,
    })
    .into_response()
}

/// A diff (or a snippet) for `ops`.
pub async fn preview(
    State(state): State<AppState>,
    body: Result<Json<PolicyPreviewRequestDto>, JsonRejection>,
) -> Response {
    let Ok(Json(request)) = body else {
        return bad_request("expected {\"ops\": [...]}");
    };
    let Some(path) = policy_path(&state) else {
        return no_policy();
    };
    let result = tokio::task::spawn_blocking(move || {
        let text = std::fs::read_to_string(&path).map_err(|e| WriteError::Io(e.to_string()))?;
        policy_writer::preview(&text, &request.ops)
    })
    .await;
    match result {
        Ok(Ok(preview)) => Json(preview).into_response(),
        Ok(Err(error)) => write_error(&error),
        Err(_) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "preview failed",
        ),
    }
}

/// Writes `ops` if the file still hashes to `base_sha`, then reloads the policy.
pub async fn apply(
    State(state): State<AppState>,
    body: Result<Json<PolicyApplyRequestDto>, JsonRejection>,
) -> Response {
    let Ok(Json(request)) = body else {
        return bad_request("expected {\"ops\": [...], \"base_sha\": \"…\"}");
    };
    let Some(path) = policy_path(&state) else {
        return no_policy();
    };
    let store = state.policy.clone();
    let result = tokio::task::spawn_blocking(move || {
        let applied = policy_writer::apply(&path, &request.ops, &request.base_sha)?;
        // Don't wait for the file watcher.
        if let Some(store) = store {
            let _ = store.reload();
        }
        Ok::<_, WriteError>(applied)
    })
    .await;
    match result {
        Ok(Ok(applied)) => Json(PolicyApplyResponseDto { sha: applied.sha }).into_response(),
        Ok(Err(error)) => write_error(&error),
        Err(_) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "apply failed",
        ),
    }
}

/// A dry run of one call against the latest recorded catalog.
pub async fn explain(
    State(state): State<AppState>,
    body: Result<Json<ExplainRequestDto>, JsonRejection>,
) -> Response {
    let Ok(Json(request)) = body else {
        return bad_request("expected {\"server\", \"tool\", \"args\"}");
    };
    let policy: Arc<CompiledPolicy> = state
        .policy
        .as_ref()
        .map_or_else(|| Arc::new(CompiledPolicy::dev()), |p| p.current());
    let server = request.server.clone();
    let tools = match with_store(&state, move |store| store.latest_snapshots(Some(&server))).await {
        Ok(rows) => rows
            .into_iter()
            .filter(|r| r.kind == "tool")
            .filter_map(|r| serde_json::from_str::<Value>(&r.canonical).ok())
            .collect::<Vec<_>>(),
        Err(response) => return response,
    };
    let args = if request.args.is_null() {
        serde_json::json!({})
    } else {
        request.args
    };
    let result = tokio::task::spawn_blocking(move || {
        run_explain(policy, &tools, &request.server, &request.tool, &args)
    })
    .await;
    match result {
        Ok(explanation) => match serde_json::to_value(&explanation)
            .and_then(serde_json::from_value::<ExplainResponseDto>)
        {
            Ok(dto) => Json(dto).into_response(),
            Err(_) => api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "explain failed",
            ),
        },
        Err(_) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "explain failed",
        ),
    }
}
