//! Mocks (plan §12.2): `POST /api/v1/sessions/{id}/mocks` and `DELETE /api/v1/mocks/{id}`,
//! forwarded to the owning process's `ControlEndpoint` (`/control/v1/mocks`).

use axum::{
    Json,
    extract::{Path, State, rejection::JsonRejection},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

use super::{bad_request, not_found, with_store};
use crate::{
    control_client::{self, ControlClientError},
    security::api_error,
    server::AppState,
};

fn control_error(error: ControlClientError) -> Response {
    match error {
        ControlClientError::Unreachable(_) => api_error(
            StatusCode::CONFLICT,
            "session_not_live",
            "the session's process is not running",
        ),
        ControlClientError::Status {
            status: 400,
            message,
        } => api_error(StatusCode::BAD_REQUEST, "bad_request", &message),
        other => api_error(StatusCode::BAD_GATEWAY, "control_error", &other.to_string()),
    }
}

/// Adds (or toggles, removes) a mock in a live session. A body without `op` adds a rule;
/// the hub fills in the rule id and the session's server. Answers `{id}`.
pub async fn create(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Json<Value>, JsonRejection>,
) -> Response {
    let Ok(Json(Value::Object(mut spec))) = body else {
        return bad_request(
            "expected {\"tool\": ..., \"args\": {\"exact\"|\"subset\": {...}}, \"result\": {...}}",
        );
    };
    let session = match with_store(&state, move |store| store.session(&id)).await {
        Ok(Some(session)) => session,
        Ok(None) => return not_found("session"),
        Err(response) => return response,
    };
    let (Some(addr), Some(token), None) = (
        session.control_addr.clone(),
        session.control_token.clone(),
        session.ended_at,
    ) else {
        return api_error(
            StatusCode::CONFLICT,
            "session_not_live",
            "mocks apply to a running session",
        );
    };
    let op = spec
        .entry("op")
        .or_insert_with(|| json!("add"))
        .as_str()
        .unwrap_or_default()
        .to_owned();
    if op == "add" {
        if !spec.contains_key("tool") || !spec.contains_key("result") {
            return bad_request("a mock needs `tool` and `result`");
        }
        spec.entry("id")
            .or_insert_with(|| json!(format!("mock_{}", ulid::Ulid::new())));
        spec.entry("server")
            .or_insert_with(|| json!(session.name.clone()));
    }
    let rule_id = spec.get("id").cloned().unwrap_or(Value::Null);
    match control_client::post(&addr, &token, "/control/v1/mocks", &Value::Object(spec)).await {
        Ok(_) => Json(json!({"id": rule_id})).into_response(),
        Err(error) => control_error(error),
    }
}

/// Removes a mock from whichever live session holds it.
pub async fn delete(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let sessions = match with_store(&state, |store| {
        store.sessions(&ac_store::read::SessionQuery {
            live_only: true,
            limit: Some(500),
        })
    })
    .await
    {
        Ok(sessions) => sessions,
        Err(response) => return response,
    };
    let body = json!({"op": "remove", "id": id});
    for session in sessions {
        let (Some(addr), Some(token)) = (session.control_addr, session.control_token) else {
            continue;
        };
        if control_client::post(&addr, &token, "/control/v1/mocks", &body)
            .await
            .is_ok()
        {
            return StatusCode::NO_CONTENT.into_response();
        }
    }
    not_found("mock")
}
