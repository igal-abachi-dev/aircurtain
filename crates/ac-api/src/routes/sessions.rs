//! `GET /api/v1/sessions?live=&limit=` and `GET /api/v1/sessions/{id}`.

use ac_store::SessionQuery;
use axum::{
    Json,
    extract::{Path, Query, State, rejection::QueryRejection},
    response::{IntoResponse, Response},
};
use serde::Deserialize;

use super::{bad_request, not_found, with_store};
use crate::{dto::SessionDto, server::AppState};

/// Query parameters of the listing.
#[derive(Debug, Default, Deserialize)]
pub struct SessionsParams {
    /// Only sessions that haven't ended.
    #[serde(default)]
    pub live: Option<bool>,
    /// At most this many (default 100).
    #[serde(default)]
    pub limit: Option<usize>,
}

/// Sessions, newest first.
pub async fn list(
    State(state): State<AppState>,
    params: Result<Query<SessionsParams>, QueryRejection>,
) -> Response {
    let Ok(Query(params)) = params else {
        return bad_request("invalid query parameters (live=true|false, limit=N)");
    };
    let query = SessionQuery {
        live_only: params.live.unwrap_or(false),
        limit: params.limit,
    };
    match with_store(&state, move |store| store.sessions(&query)).await {
        Ok(rows) => {
            Json(rows.into_iter().map(SessionDto::from).collect::<Vec<_>>()).into_response()
        }
        Err(response) => response,
    }
}

/// One session.
pub async fn get(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match with_store(&state, move |store| store.session(&id)).await {
        Ok(Some(row)) => Json(SessionDto::from(row)).into_response(),
        Ok(None) => not_found("session"),
        Err(response) => response,
    }
}
