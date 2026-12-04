//! `POST /api/v1/sessions/{id}/replay`: forwards to the owning process's
//! `ControlEndpoint`.

use axum::{
    Json,
    extract::{Path, State, rejection::JsonRejection},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;

use super::{bad_request, not_found, with_store};
use crate::{
    control_client::{self, ControlClientError},
    dto::{ReplayRequestDto, ReplayResponseDto},
    security::api_error,
    server::AppState,
};

fn not_live() -> Response {
    api_error(
        StatusCode::CONFLICT,
        "session_not_live",
        "session not live; use sandbox replay",
    )
}

/// Replays one (possibly edited) request through the session.
pub async fn replay(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Json<ReplayRequestDto>, JsonRejection>,
) -> Response {
    let Ok(Json(request)) = body else {
        return bad_request(
            "expected {\"request\": {...}, \"target\": \"live\"|\"sandbox\", \"frame_id\": n}",
        );
    };
    let session = match with_store(&state, move |store| store.session(&id)).await {
        Ok(Some(session)) => session,
        Ok(None) => return not_found("session"),
        Err(response) => return response,
    };
    let (Some(addr), Some(token), None) = (
        session.control_addr,
        session.control_token,
        session.ended_at,
    ) else {
        return not_live();
    };
    let body = json!({
        "request": request.request,
        "target": request.target,
        "original_frame_id": request.frame_id,
    });
    match control_client::replay(&addr, &token, &body).await {
        Ok(value) => match serde_json::from_value::<ReplayResponseDto>(value) {
            Ok(done) => Json(done).into_response(),
            Err(error) => api_error(
                StatusCode::BAD_GATEWAY,
                "control_error",
                &format!("unexpected control answer: {error}"),
            ),
        },
        // The process is gone (or the port was reused by something else).
        Err(ControlClientError::Unreachable(_)) => not_live(),
        Err(ControlClientError::Status {
            status: 409,
            message,
        }) => api_error(StatusCode::CONFLICT, "use_sandbox", &message),
        Err(ControlClientError::Status {
            status: 400,
            message,
        }) => api_error(StatusCode::BAD_REQUEST, "bad_request", &message),
        Err(error) => api_error(StatusCode::BAD_GATEWAY, "control_error", &error.to_string()),
    }
}
