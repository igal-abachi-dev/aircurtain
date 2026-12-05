//! `POST /api/v1/lock/pin` (plan §12.2): pin, pin all, or unpin, with compare-and-swap.

use ac_engine::catalog::ItemKind;
use axum::{
    Json,
    extract::{State, rejection::JsonRejection},
    http::StatusCode,
    response::{IntoResponse, Response},
};

use super::{bad_request, with_store};
use crate::{
    dto::{PinRequestDto, PinResponseDto},
    lock_writer::{self, LockWriteError, kind_from_name},
    security::api_error,
    server::AppState,
};

/// The HTTP answer for a write error.
pub(crate) fn lock_error(error: &LockWriteError) -> Response {
    match error {
        LockWriteError::Conflict { .. } => api_error(
            StatusCode::CONFLICT,
            "conflict",
            "mcp.lock.json changed on disk; reload and try again",
        ),
        LockWriteError::NotFound { .. } => {
            api_error(StatusCode::NOT_FOUND, "not_found", &error.to_string())
        }
        LockWriteError::Invalid(_) => api_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_lockfile",
            &error.to_string(),
        ),
        LockWriteError::Io(_) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "io_error",
            &error.to_string(),
        ),
    }
}

/// Pins (or unpins) from the latest recorded definitions.
pub async fn pin(
    State(state): State<AppState>,
    body: Result<Json<PinRequestDto>, JsonRejection>,
) -> Response {
    let Ok(Json(request)) = body else {
        return bad_request(
            "expected {\"server\", \"kind\", \"name\" (or \"*\"), \"base_sha\", \"unpin\"}",
        );
    };
    let Some(path) = state.lock_path.clone() else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "no_lockfile",
            "this hub has no lockfile path",
        );
    };
    let all = request.name == "*";
    let kind: Option<ItemKind> = request.kind.as_deref().and_then(kind_from_name);
    if !all && kind.is_none() {
        return bad_request("kind must be tool, prompt, resource or resource_template");
    }
    let server = request.server.clone();
    let rows = match with_store(&state, move |store| store.latest_snapshots(Some(&server))).await {
        Ok(rows) => rows,
        Err(response) => return response,
    };
    let result = tokio::task::spawn_blocking(move || {
        let base = request.base_sha.as_deref();
        match (all, request.unpin, kind) {
            (true, false, _) => lock_writer::pin_all(&path, &rows, &request.server, base, true),
            (true, true, _) => Err(LockWriteError::Invalid(
                "unpin needs one item, not *".to_owned(),
            )),
            (false, false, Some(kind)) => lock_writer::pin(
                &path,
                &rows,
                &request.server,
                kind,
                &request.name,
                base,
                true,
            ),
            (false, true, Some(kind)) => {
                lock_writer::unpin(&path, &request.server, kind, &request.name, base, true)
            }
            (false, _, None) => Err(LockWriteError::Invalid("no kind".to_owned())),
        }
    })
    .await;
    match result {
        Ok(Ok(written)) => Json(PinResponseDto {
            sha: written.sha,
            changed: u32::try_from(written.changed).unwrap_or(u32::MAX),
        })
        .into_response(),
        Ok(Err(error)) => lock_error(&error),
        Err(_) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "the lock write failed",
        ),
    }
}
