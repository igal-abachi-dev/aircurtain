//! Calls a session's `ControlEndpoint` (plan §15.5): the hub forwards replays to the
//! process that owns the session. The address and token come from the store.

use std::time::Duration;

use ac_proxy::http::{ClientOpts, build_client};
use serde_json::Value;

/// How long a replay may take end to end (the endpoint's own limit is 30 s).
pub const REPLAY_TIMEOUT: Duration = Duration::from_secs(35);

/// Why the control endpoint couldn't be used.
#[derive(Debug, thiserror::Error)]
pub enum ControlClientError {
    /// Nothing answered (the process is gone).
    #[error("control endpoint unreachable: {0}")]
    Unreachable(String),
    /// It answered with an error status.
    #[error("control endpoint answered {status}: {message}")]
    Status {
        /// The HTTP status.
        status: u16,
        /// Its `error` text.
        message: String,
    },
    /// The answer wasn't JSON.
    #[error("control endpoint answered with invalid JSON: {0}")]
    Decode(String),
}

/// `POST http://<addr>/control/v1/replay` with the session's bearer token. The client
/// never follows redirects.
pub async fn replay(addr: &str, token: &str, body: &Value) -> Result<Value, ControlClientError> {
    let client = build_client(ClientOpts {
        connect_timeout: Duration::from_secs(2),
    })
    .map_err(|e| ControlClientError::Unreachable(e.to_string()))?;
    let response = client
        .post(format!("http://{addr}/control/v1/replay"))
        .bearer_auth(token)
        .timeout(REPLAY_TIMEOUT)
        .json(body)
        .send()
        .await
        .map_err(|e| ControlClientError::Unreachable(e.to_string()))?;
    let status = response.status();
    let value: Value = response
        .json()
        .await
        .map_err(|e| ControlClientError::Decode(e.to_string()))?;
    if !status.is_success() {
        return Err(ControlClientError::Status {
            status: status.as_u16(),
            message: value
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("unknown error")
                .to_owned(),
        });
    }
    Ok(value)
}

/// How long a quick control call (mocks, hold decisions) may take.
pub const QUICK_TIMEOUT: Duration = Duration::from_secs(10);

/// `POST http://<addr><path>` with the session's bearer token; `None` for an empty
/// success body (`204 No Content`).
pub async fn post(
    addr: &str,
    token: &str,
    path: &str,
    body: &Value,
) -> Result<Option<Value>, ControlClientError> {
    let client = build_client(ClientOpts {
        connect_timeout: Duration::from_secs(2),
    })
    .map_err(|e| ControlClientError::Unreachable(e.to_string()))?;
    let response = client
        .post(format!("http://{addr}{path}"))
        .bearer_auth(token)
        .timeout(QUICK_TIMEOUT)
        .json(body)
        .send()
        .await
        .map_err(|e| ControlClientError::Unreachable(e.to_string()))?;
    let status = response.status();
    let text = response
        .text()
        .await
        .map_err(|e| ControlClientError::Decode(e.to_string()))?;
    let value: Option<Value> = if text.trim().is_empty() {
        None
    } else {
        Some(serde_json::from_str(&text).map_err(|e| ControlClientError::Decode(e.to_string()))?)
    };
    if !status.is_success() {
        return Err(ControlClientError::Status {
            status: status.as_u16(),
            message: value
                .as_ref()
                .and_then(|v| v.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("unknown error")
                .to_owned(),
        });
    }
    Ok(value)
}
