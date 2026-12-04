//! `ControlEndpoint` (plan §4.6 "Control", §9.6): a per-process local API the UI hub uses
//! to reach a `wrap` process — replay, hold decisions, mocks, shutdown.
//!
//! Bound to `127.0.0.1:0`. Every request must carry the right `Host` header (DNS
//! rebinding) and `Authorization: Bearer <token>` (compared in constant time).

use std::{net::SocketAddr, sync::Arc};

use axum::{
    Json, Router,
    extract::{Path, Request, State},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::post,
};
use serde::Deserialize;
use serde_json::{Value, json};
use subtle::ConstantTimeEq as _;
use tokio::{
    net::TcpListener,
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

use crate::{
    replay::{Recorded, ReplayError, SandboxSpec, replay_live, replay_sandbox},
    session::{ControlCmd, ControlError, SessionShared},
};

#[derive(Clone)]
struct ControlState {
    ctl: mpsc::Sender<ControlCmd>,
    shared: Arc<SessionShared>,
    sandbox: Option<Arc<SandboxSpec>>,
    token: Arc<str>,
    hosts: Arc<[String; 2]>,
}

/// A running control endpoint.
#[derive(Debug)]
pub struct ControlEndpoint {
    addr: SocketAddr,
    token: String,
    task: JoinHandle<()>,
}

impl ControlEndpoint {
    /// Binds `127.0.0.1:0`, starts serving, and registers the address and token on the
    /// session row.
    pub async fn serve(
        ctl: mpsc::Sender<ControlCmd>,
        shared: Arc<SessionShared>,
        sandbox: Option<SandboxSpec>,
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let addr = listener.local_addr()?;
        let token = hex::encode(rand::random::<[u8; 32]>());
        let state = ControlState {
            ctl: ctl.clone(),
            shared,
            sandbox: sandbox.map(Arc::new),
            token: Arc::from(token.as_str()),
            hosts: Arc::new([
                format!("127.0.0.1:{}", addr.port()),
                format!("localhost:{}", addr.port()),
            ]),
        };
        let router = Router::new()
            .route("/control/v1/replay", post(replay))
            .route("/control/v1/holds/{id}", post(decide))
            .route("/control/v1/mocks", post(mock))
            .route("/control/v1/shutdown", post(shutdown))
            .layer(middleware::from_fn_with_state(state.clone(), guard))
            .with_state(state);
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        let _ = ctl
            .send(ControlCmd::SetControl {
                addr: addr.to_string(),
                token: token.clone(),
            })
            .await;
        Ok(Self { addr, token, task })
    }

    /// Where it listens.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The bearer token.
    pub fn token(&self) -> &str {
        &self.token
    }
}

impl Drop for ControlEndpoint {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({"error": message.into()}))).into_response()
}

async fn guard(State(state): State<ControlState>, request: Request, next: Next) -> Response {
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or_default();
    if !state.hosts.iter().any(|allowed| allowed == host) {
        return error(StatusCode::FORBIDDEN, "unexpected Host header");
    }
    let presented = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .unwrap_or_default();
    if !bool::from(presented.as_bytes().ct_eq(state.token.as_bytes())) {
        return error(StatusCode::UNAUTHORIZED, "missing or wrong token");
    }
    next.run(request).await
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Target {
    Live,
    Sandbox,
}

#[derive(Deserialize)]
struct ReplayBody {
    request: Value,
    #[serde(default = "live")]
    target: Target,
    #[serde(default)]
    original_frame_id: Option<i64>,
}

fn live() -> Target {
    Target::Live
}

fn replay_status(error: &ReplayError) -> StatusCode {
    match error {
        ReplayError::UseSandbox(_) => StatusCode::CONFLICT,
        ReplayError::BadRequest(_) | ReplayError::Session(ControlError::BadRequest(_)) => {
            StatusCode::BAD_REQUEST
        }
        ReplayError::Timeout(_) => StatusCode::GATEWAY_TIMEOUT,
        ReplayError::Session(_) | ReplayError::Dropped | ReplayError::Sandbox(_) => {
            StatusCode::BAD_GATEWAY
        }
    }
}

async fn replay(State(state): State<ControlState>, Json(body): Json<ReplayBody>) -> Response {
    let result = match body.target {
        Target::Live => replay_live(&state.ctl, body.request, body.original_frame_id).await,
        Target::Sandbox => match &state.sandbox {
            Some(spec) => {
                let snapshot = state.shared.snapshot();
                let recorded = Recorded {
                    era: snapshot.era,
                    client_caps: snapshot.client_caps,
                    client_info: snapshot.client_info,
                };
                replay_sandbox(spec, &recorded, body.request).await
            }
            None => return error(StatusCode::NOT_IMPLEMENTED, "sandbox replay is unavailable"),
        },
    };
    match result {
        Ok(done) => Json(json!({
            "synthetic_id": done.id.map(|id| id.to_value()),
            "response": done.response.value(),
            "pid": done.pid,
        }))
        .into_response(),
        Err(e) => error(replay_status(&e), e.to_string()),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Decision {
    Approve,
    Deny,
}

#[derive(Deserialize)]
struct DecideBody {
    decision: Decision,
    #[serde(default)]
    edited_args: Option<Value>,
}

async fn ask(
    state: &ControlState,
    cmd: impl FnOnce(oneshot::Sender<Result<(), ControlError>>) -> ControlCmd,
) -> Response {
    let (reply, rx) = oneshot::channel();
    if state.ctl.send(cmd(reply)).await.is_err() {
        return error(StatusCode::SERVICE_UNAVAILABLE, "the session has ended");
    }
    match rx.await {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err(e @ ControlError::UnknownHold(_))) => error(StatusCode::NOT_FOUND, e.to_string()),
        Ok(Err(e @ ControlError::Unsupported(_))) => {
            error(StatusCode::NOT_IMPLEMENTED, e.to_string())
        }
        Ok(Err(e @ ControlError::BadRequest(_))) => error(StatusCode::BAD_REQUEST, e.to_string()),
        Ok(Err(ControlError::Closed)) | Err(_) => {
            error(StatusCode::SERVICE_UNAVAILABLE, "the session has ended")
        }
    }
}

async fn decide(
    State(state): State<ControlState>,
    Path(id): Path<String>,
    Json(body): Json<DecideBody>,
) -> Response {
    let approve = matches!(body.decision, Decision::Approve);
    ask(&state, |reply| ControlCmd::Decide {
        id,
        approve,
        edited_args: body.edited_args,
        reply,
    })
    .await
}

async fn mock(State(state): State<ControlState>, Json(spec): Json<Value>) -> Response {
    ask(&state, |reply| ControlCmd::Mock { spec, reply }).await
}

async fn shutdown(State(state): State<ControlState>) -> Response {
    if state.ctl.send(ControlCmd::Shutdown).await.is_err() {
        return error(StatusCode::SERVICE_UNAVAILABLE, "the session has ended");
    }
    StatusCode::ACCEPTED.into_response()
}
