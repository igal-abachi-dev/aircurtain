//! The data endpoints (plan §12.2). Store reads are blocking SQLite calls, so they run
//! on `spawn_blocking`; failures become [`ApiError`](crate::dto::ApiError) bodies that
//! never carry SQL text.

pub mod approvals;
pub mod bench;
pub mod catalog;
pub mod frames;
pub mod lock;
pub mod mocks;
pub mod policy;
pub mod replay;
pub mod sessions;

use std::sync::Arc;

use ac_store::{Store, StoreError};
use axum::{http::StatusCode, response::Response};

use crate::{security::api_error, server::AppState};

/// Runs `query` against the store on the blocking pool.
pub(crate) async fn with_store<T: Send + 'static>(
    state: &AppState,
    query: impl FnOnce(&Store) -> Result<T, StoreError> + Send + 'static,
) -> Result<T, Response> {
    let Some(store) = state.store.clone() else {
        return Err(api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "store_unavailable",
            "the trace store is not open",
        ));
    };
    match tokio::task::spawn_blocking(move || query(&Arc::clone(&store))).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => {
            // The detail (possibly SQL) goes to the log, not to the client.
            eprintln!("aircurtain-api: store query failed: {error}");
            Err(internal())
        }
        Err(error) => {
            eprintln!("aircurtain-api: store task failed: {error}");
            Err(internal())
        }
    }
}

fn internal() -> Response {
    api_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "store_error",
        "the trace store query failed",
    )
}

/// 400 for a malformed query string or path.
pub(crate) fn bad_request(message: &str) -> Response {
    api_error(StatusCode::BAD_REQUEST, "bad_request", message)
}

/// 404.
pub(crate) fn not_found(what: &str) -> Response {
    api_error(
        StatusCode::NOT_FOUND,
        "not_found",
        &format!("no such {what}"),
    )
}
