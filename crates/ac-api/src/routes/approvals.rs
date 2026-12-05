//! Approvals (plan §12.2, §3.2): `GET /api/v1/approvals` lists the pending holds of live
//! sessions from the store; `POST /api/v1/approvals/{id}` forwards a decision to the
//! owning process's `ControlEndpoint` (`/control/v1/holds/{id}`).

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
    dto::{ApprovalDecisionDto, ApprovalDto, ApprovalListDto},
    security::api_error,
    server::AppState,
};

/// The pending approvals.
pub async fn list(State(state): State<AppState>) -> Response {
    match with_store(&state, |store| store.pending_holds()).await {
        Ok(rows) => Json(ApprovalListDto {
            items: rows.into_iter().map(ApprovalDto::from).collect(),
        })
        .into_response(),
        Err(response) => response,
    }
}

/// Approves, denies or edits-and-approves one hold.
pub async fn decide(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Json<ApprovalDecisionDto>, JsonRejection>,
) -> Response {
    let Ok(Json(decision)) = body else {
        return bad_request(r#"expected {"decision": "approve"|"deny", "edited_args"?: {...}}"#);
    };
    if !matches!(decision.decision.as_str(), "approve" | "deny") {
        return bad_request("decision must be approve or deny");
    }
    if decision
        .edited_args
        .as_ref()
        .is_some_and(|a| !a.is_object())
    {
        return bad_request("edited_args must be a JSON object");
    }
    if decision.decision == "deny" && decision.edited_args.is_some() {
        return bad_request("edited_args only go with approve");
    }
    let hold_id = id.clone();
    let found = with_store(&state, move |store| {
        let Some(hold) = store.hold(&hold_id)? else {
            return Ok(None);
        };
        let session = store.session(&hold.session_id)?;
        Ok(Some((hold, session)))
    })
    .await;
    let (hold, session) = match found {
        Ok(Some(found)) => found,
        Ok(None) => return not_found("hold"),
        Err(response) => return response,
    };
    if hold.status != "pending" {
        return api_error(
            StatusCode::CONFLICT,
            "hold_not_pending",
            &format!("the hold is already {}", hold.status),
        );
    }
    let Some((addr, token)) = session
        .filter(|s| s.ended_at.is_none())
        .and_then(|s| Some((s.control_addr?, s.control_token?)))
    else {
        return api_error(
            StatusCode::CONFLICT,
            "session_not_live",
            "the session holding this call is not running",
        );
    };
    let body = json!({"decision": decision.decision, "edited_args": decision.edited_args});
    let path = format!("/control/v1/holds/{id}");
    match control_client::post(&addr, &token, &path, &body).await {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(ControlClientError::Unreachable(_)) => api_error(
            StatusCode::CONFLICT,
            "session_not_live",
            "the session holding this call is not running",
        ),
        Err(ControlClientError::Status {
            status: 404,
            message,
        }) => api_error(StatusCode::CONFLICT, "hold_not_pending", &message),
        Err(ControlClientError::Status {
            status: 400,
            message,
        }) => api_error(StatusCode::BAD_REQUEST, "bad_request", &message),
        Err(other) => api_error(StatusCode::BAD_GATEWAY, "control_error", &other.to_string()),
    }
}
