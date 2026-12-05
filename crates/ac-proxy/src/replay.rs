//! `ReplayService` (plan §8.4, §15.5): edit & replay, either **live** (a synthetic request
//! on the shared connection, through the mux) or in a **sandbox** (a fresh upstream
//! instance that we initialize ourselves).

use std::{sync::Arc, time::Duration};

use ac_engine::{
    Action, Finding, FrameCtx, Layer, Origin, Outcome, Pipeline, PolicyMode, SessionView, Severity,
    Step, catalog::CatalogHandle,
};
use ac_proto::{
    Direction, Era, Frame, FrameMeta, Kind, Limits, Method, NoCorrelation, ProtocolVersion, RpcId,
    Transport, meta,
};
use arc_swap::ArcSwap;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

use crate::{
    process::ResolvedCommand,
    session::{ControlCmd, ControlError, RULE_REPLAY, pending_for, policy_mode, synthetic},
    stdio::{StdioUp, UpEvent},
};

/// How long a replay waits for its response.
pub const REPLAY_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a sandbox upstream gets to exit.
pub const SANDBOX_GRACE: Duration = Duration::from_secs(1);

/// Why a replay failed.
#[derive(Debug, thiserror::Error)]
pub enum ReplayError {
    /// Lifecycle methods can't be replayed on the live connection.
    #[error("{0} cannot be replayed live; use a sandbox replay")]
    UseSandbox(String),
    /// The request is unusable.
    #[error("bad replay request: {0}")]
    BadRequest(String),
    /// The session refused or is gone.
    #[error(transparent)]
    Session(#[from] ControlError),
    /// No response in time.
    #[error("no response within {0:?}")]
    Timeout(Duration),
    /// The request was dropped (denied without a reply, or the upstream died).
    #[error("the replayed request was dropped")]
    Dropped,
    /// The sandbox upstream couldn't start or failed.
    #[error("sandbox: {0}")]
    Sandbox(String),
}

/// A finished replay.
#[derive(Debug)]
pub struct Replayed {
    /// The synthetic id (live replays only).
    pub id: Option<RpcId>,
    /// The final response frame.
    pub response: Frame,
    /// The sandbox upstream's process id (sandbox replays only).
    pub pid: Option<u32>,
}

fn method_of(request: &Value) -> Result<Method, ReplayError> {
    request
        .get("method")
        .and_then(Value::as_str)
        .map(Method::parse)
        .ok_or_else(|| ReplayError::BadRequest("a request needs a method".into()))
}

/// Replays `request` on the live session. Its id is replaced by a synthetic one; the
/// reply goes only to the caller. `original_frame_id` (the store row being replayed) is
/// recorded as a `replay` finding on the request's trace, so the UI can show both side
/// by side (the trace's `pair_hint` keeps pairing the replay with its own reply).
pub async fn replay_live(
    ctl: &mpsc::Sender<ControlCmd>,
    mut request: Value,
    original_frame_id: Option<i64>,
) -> Result<Replayed, ReplayError> {
    let method = method_of(&request)?;
    if method.is_lifecycle() {
        return Err(ReplayError::UseSandbox(method.as_str().to_owned()));
    }
    if let Some(object) = request.as_object_mut() {
        object.remove("id");
    }
    let mut finding = Finding::new(
        Layer::Internal,
        RULE_REPLAY,
        Severity::Info,
        Action::Annotated,
        "replayed from the UI",
    );
    finding.detail = Some(json!({ "original_frame_id": original_frame_id }));
    let reply = synthetic(ctl, request, Origin::Replay, vec![finding]).await?;
    let response = tokio::time::timeout(REPLAY_TIMEOUT, reply.response)
        .await
        .map_err(|_| ReplayError::Timeout(REPLAY_TIMEOUT))?
        .map_err(|_| ReplayError::Dropped)?;
    Ok(Replayed {
        id: Some(reply.id),
        response,
        pid: None,
    })
}

/// What a sandbox replay needs from the session.
#[derive(Clone)]
pub struct SandboxSpec {
    /// The upstream command.
    pub command: ResolvedCommand,
    /// The session's pipeline.
    pub pipeline: Arc<ArcSwap<Pipeline>>,
    /// The session's catalog (same server, so the same items are callable).
    pub catalog: CatalogHandle,
    /// Frame limits.
    pub limits: Limits,
    /// The server name.
    pub name: Arc<str>,
    /// The live session's id. A sandbox replay runs in that session's process, through
    /// its pipeline and approval broker, so a `hold:` rule parks the replayed call as a
    /// hold of this session: `aircurtain approve` and the UI reach it through the
    /// session's control endpoint.
    pub session_id: Arc<str>,
    /// The configured operating mode (a loaded policy overrides it, as in the session).
    pub policy_mode: PolicyMode,
    /// The session's policy: a sandbox replay is decided by the same snapshot as a live
    /// frame.
    pub policy: Arc<ac_engine::policy::PolicyStore>,
    /// The session's lockfile.
    pub lock: Arc<ac_engine::lock::LockSnapshot>,
}

impl std::fmt::Debug for SandboxSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SandboxSpec")
            .field("command", &self.command)
            .finish_non_exhaustive()
    }
}

/// The recorded handshake of the live session.
#[derive(Clone, Debug, Default)]
pub struct Recorded {
    /// The era.
    pub era: Era,
    /// The host's capabilities.
    pub client_caps: Option<Value>,
    /// The host's `clientInfo`.
    pub client_info: Option<Value>,
}

struct Sandbox {
    up: StdioUp,
    seq: u64,
}

impl Sandbox {
    fn meta(&mut self) -> FrameMeta {
        self.seq += 1;
        FrameMeta::new(self.seq, Transport::Stdio)
    }

    async fn send(&mut self, value: &Value) -> Result<(), ReplayError> {
        let bytes = serde_json::to_vec(value).unwrap_or_default();
        self.up
            .out
            .send(bytes.into())
            .await
            .map_err(|_| ReplayError::Sandbox("the upstream closed its stdin".into()))
    }

    /// The next response with `id` (other frames are ignored).
    async fn response(&mut self, id: &RpcId) -> Result<Frame, ReplayError> {
        let wait = async {
            loop {
                match self.up.events.recv().await {
                    Some(UpEvent::Frame(frame))
                        if frame.kind().is_response() && frame.id() == Some(id) =>
                    {
                        return Ok(frame);
                    }
                    Some(UpEvent::Closed) | None => {
                        return Err(ReplayError::Sandbox("the upstream exited".into()));
                    }
                    Some(_) => {}
                }
            }
        };
        tokio::time::timeout(REPLAY_TIMEOUT, wait)
            .await
            .map_err(|_| ReplayError::Timeout(REPLAY_TIMEOUT))?
    }
}

async fn run_pipeline(pipeline: &Arc<Pipeline>, cx: FrameCtx, frame: Frame) -> Outcome {
    match pipeline.run(cx, frame, &NoCorrelation) {
        Step::Done(outcome) => outcome,
        Step::Parked(parked) => parked.resume(pipeline.clone()).await,
    }
}

/// Replays `request` against a **fresh** upstream instance: legacy servers are
/// initialized with the recorded capabilities and client info first; modern requests
/// get the recorded `_meta`. The request and its reply pass the pipeline (origin
/// `Replay`); the instance is shut down afterwards.
///
/// HTTP upstreams need no spawn: a sandbox replay is a plain new POST.
/// TODO(E04-EN01-T03): route HTTP upstreams through `HttpUp` here.
pub async fn replay_sandbox(
    spec: &SandboxSpec,
    recorded: &Recorded,
    mut request: Value,
) -> Result<Replayed, ReplayError> {
    let method = method_of(&request)?;
    let up = StdioUp::spawn(
        &spec.command,
        &spec.limits,
        Arc::default(),
        Arc::from("sandbox"),
        None,
    )
    .map_err(|e| ReplayError::Sandbox(e.to_string()))?;
    let pid = up.tree.as_ref().and_then(crate::process::ProcessTree::pid);
    let mut sandbox = Sandbox { up, seq: 0 };
    let result = sandbox_exchange(spec, recorded, &mut sandbox, &method, &mut request).await;
    let (closed, _) = mpsc::channel(1);
    drop(std::mem::replace(&mut sandbox.up.out, closed));
    if let Some(tree) = sandbox.up.tree.take() {
        tree.shutdown(SANDBOX_GRACE).await;
    }
    result.map(|response| Replayed {
        id: None,
        response,
        pid,
    })
}

async fn sandbox_exchange(
    spec: &SandboxSpec,
    recorded: &Recorded,
    sandbox: &mut Sandbox,
    method: &Method,
    request: &mut Value,
) -> Result<Frame, ReplayError> {
    let modern_version = match &recorded.era {
        Era::Modern(version) => Some(version.clone()),
        _ => None,
    };
    match &modern_version {
        None if *method != Method::Initialize => {
            let version = recorded
                .era
                .version()
                .cloned()
                .unwrap_or(ProtocolVersion::V2025_11_25);
            let init_id = RpcId::Str(Arc::from("ac~sandbox~init"));
            sandbox
                .send(&json!({
                    "jsonrpc": "2.0",
                    "id": init_id.to_value(),
                    "method": "initialize",
                    "params": {
                        "protocolVersion": version.as_str(),
                        "capabilities": recorded.client_caps.clone().unwrap_or_else(|| json!({})),
                        "clientInfo": recorded.client_info.clone().unwrap_or_else(|| json!({"name": "aircurtain-sandbox", "version": env!("CARGO_PKG_VERSION")})),
                    },
                }))
                .await?;
            let init = sandbox.response(&init_id).await?;
            if init.kind() != &Kind::Response {
                return Err(ReplayError::Sandbox("initialize failed".into()));
            }
            sandbox
                .send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
                .await?;
        }
        None => {}
        Some(version) => {
            let mut meta_object = Map::new();
            meta_object.insert(meta::PROTOCOL_VERSION.into(), Value::from(version.as_str()));
            if let Some(info) = &recorded.client_info {
                meta_object.insert(meta::CLIENT_INFO.into(), info.clone());
            }
            meta_object.insert(
                meta::CLIENT_CAPABILITIES.into(),
                recorded.client_caps.clone().unwrap_or_else(|| json!({})),
            );
            if let Some(object) = request.as_object_mut() {
                let params = object.entry("params").or_insert_with(|| json!({}));
                if let Some(params) = params.as_object_mut() {
                    let existing = params.entry("_meta").or_insert_with(|| json!({}));
                    if let Some(existing) = existing.as_object_mut() {
                        for (key, value) in meta_object {
                            existing.entry(key).or_insert(value);
                        }
                    }
                }
            }
        }
    }
    let id = RpcId::Str(Arc::from("ac~sandbox~1"));
    if let Some(object) = request.as_object_mut() {
        object.insert("jsonrpc".into(), Value::from("2.0"));
        object.insert("id".into(), id.to_value());
    }
    let pipeline = spec.pipeline.load_full();
    // One policy snapshot for the request and its reply, as for a live frame.
    let policy = spec.policy.current();
    let ctx = || {
        let view = SessionView {
            era: recorded.era.clone(),
            origin: Origin::Replay,
            policy_mode: policy_mode(&policy, spec.policy_mode),
            ..SessionView::new(spec.session_id.clone(), spec.name.clone())
        };
        FrameCtx::pinned(
            Arc::new(view),
            spec.catalog.clone(),
            policy.clone(),
            spec.lock.clone(),
        )
    };
    let frame = Frame::from_value(request.clone(), Direction::HostToServer, sandbox.meta());
    let pending = pending_for(&frame, true);
    let cx = ctx();
    match run_pipeline(&pipeline, cx, frame).await {
        Outcome::Forward(frame) => sandbox.send(frame.value()).await?,
        Outcome::Reply(reply) => return Ok(reply),
        Outcome::Drop => return Err(ReplayError::Dropped),
    }
    let response = sandbox.response(&id).await?;
    let mut cx = ctx();
    cx.correlated = pending;
    match run_pipeline(&pipeline, cx, response).await {
        Outcome::Forward(frame) => Ok(frame),
        Outcome::Reply(_) | Outcome::Drop => Err(ReplayError::Dropped),
    }
}
