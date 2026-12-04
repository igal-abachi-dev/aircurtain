//! `GET /api/v1/frames?session&q&method&name&status&before&limit` and
//! `GET /api/v1/frames/{id}`.

use ac_store::FrameQuery;
use axum::{
    Json,
    extract::{
        Path, Query, State,
        rejection::{PathRejection, QueryRejection},
    },
    response::{IntoResponse, Response},
};
use serde::Deserialize;

use super::{bad_request, not_found, with_store};
use crate::{
    dto::{FrameDetailDto, FramePageDto},
    server::AppState,
};

/// Query parameters of the search.
#[derive(Debug, Default, Deserialize)]
pub struct FramesParams {
    /// One session.
    pub session: Option<String>,
    /// Full-text search.
    pub q: Option<String>,
    /// Exact method.
    pub method: Option<String>,
    /// Exact tool, prompt or URI.
    pub name: Option<String>,
    /// Exact status.
    pub status: Option<String>,
    /// The paging cursor (`next_before` of the previous page).
    pub before: Option<i64>,
    /// Page size (default 100, at most 500).
    pub limit: Option<usize>,
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|v| !v.trim().is_empty())
}

/// A page of frames, newest first.
pub async fn list(
    State(state): State<AppState>,
    params: Result<Query<FramesParams>, QueryRejection>,
) -> Response {
    let Ok(Query(params)) = params else {
        return bad_request("invalid query parameters (before and limit are numbers)");
    };
    let query = FrameQuery {
        session: non_empty(params.session),
        text: non_empty(params.q),
        method: non_empty(params.method),
        name: non_empty(params.name),
        status: non_empty(params.status),
        before_id: params.before,
        limit: params.limit,
    };
    match with_store(&state, move |store| store.frames(&query)).await {
        Ok(page) => Json(FramePageDto::from(page)).into_response(),
        Err(response) => response,
    }
}

/// One frame with payloads, pair and findings.
pub async fn get(State(state): State<AppState>, id: Result<Path<i64>, PathRejection>) -> Response {
    let Ok(Path(id)) = id else {
        return bad_request("the frame id is a number");
    };
    match with_store(&state, move |store| store.frame(id)).await {
        Ok(Some(detail)) => Json(FrameDetailDto::from(detail)).into_response(),
        Ok(None) => not_found("frame"),
        Err(response) => response,
    }
}
