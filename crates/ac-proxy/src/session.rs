//! The `Session` actor (plan §4.7, §7.3, §8.4, §8.5).
//!
//! One task owns everything about one downstream connection: the mux, the era detector,
//! parked frames and the upstream link. It never shares them, so nothing is locked on the
//! frame path. Every channel is bounded (1024): when the host stops reading, the down
//! writer blocks, the actor stops pulling upstream events, and the child blocks. That is
//! the intended backpressure.

use std::{
    collections::HashMap,
    fmt,
    pin::Pin,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use ac_engine::{
    Action, CompiledPolicy, Finding, FrameCtx, HoldReason, Layer, Origin, Outcome, PendingRequest,
    Pipeline, PolicyMode, SessionRow, SessionView, Severity, Step, StoreControl, StoreRecord,
    TelemetrySink,
    catalog::{CatalogHandle, CatalogRefresher, RefreshHandle},
};
use ac_proto::{
    AcCode, Direction, Era, Frame, FrameMeta, Kind, Limits, Method, RpcId, Transport,
    errors::{PARSE_ERROR, error_response},
    meta,
};
use arc_swap::ArcSwap;
use bytes::Bytes;
use futures::{
    StreamExt as _,
    future::{AbortHandle, Abortable},
    stream::FuturesUnordered,
};
use serde_json::{Value, json};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

use crate::{
    era::{EraChange, EraDetector},
    http::HttpUp,
    mux::{AskSummary, IdMux, Route},
    process::{ExitInfo, ResolvedCommand, ServerLog, stderr::now_us},
    refresh::SessionFetcher,
    stdio::{CHANNEL_CAPACITY, Inbound, SeqCounter, StdioUp, UpEvent},
};

/// The rule of the finding added to a response that arrives after its cancel (modern).
pub const RULE_LATE_MESSAGE: &str = "late_message";
/// The rule of the finding linking a replayed request to its original frame.
pub const RULE_REPLAY: &str = "replay";

/// Session settings.
#[derive(Clone, Debug)]
pub struct SessionConfig {
    /// The session id (a ULID).
    pub id: Arc<str>,
    /// The server name from the host config.
    pub name: Arc<str>,
    /// `wrap`, `bridge` or `proxy`.
    pub mode: String,
    /// The operating mode.
    pub policy_mode: PolicyMode,
    /// Frame limits.
    pub limits: Limits,
    /// Sequence numbers shared with the readers.
    pub seq: SeqCounter,
    /// Modern era only: respawn the upstream when it crashes (`--restart`).
    pub restart: bool,
    /// The upstream command, for restarts and sandbox replay.
    pub command: Option<ResolvedCommand>,
    /// Where upstream stderr lines go (also used after a restart).
    pub logs: Option<mpsc::Sender<ServerLog>>,
    /// How long the child gets to exit after its stdin closes.
    pub grace: Duration,
    /// How long a catalog refresh may take.
    pub refresh_timeout: Duration,
    /// The `--unsafe-*` flags in effect (JSON), stored on the session row.
    pub unsafe_flags: Option<String>,
    /// How often a held request carrying a `progressToken` gets a
    /// `notifications/progress` keep-alive (plan §8.5).
    pub hold_progress: Duration,
    /// The origin of host frames (`Bench` for `bench` runs; `Live` otherwise).
    pub origin: Origin,
    /// Byte-level faults toward the host: `None` unless `wrap --chaos` asks for them.
    pub byte_faults: Option<crate::stdio::ByteFaults>,
    /// `--upstream-timeout`: how long a host request may wait for the server once it is
    /// forwarded (a held request's wait for approval doesn't count). When it runs out,
    /// the host gets `-32013` and the server a `notifications/cancelled`; a late answer
    /// is dropped as unsolicited (plan §8.5). `None`: no limit.
    pub upstream_timeout: Option<Duration>,
}

/// The default keep-alive interval for held requests.
pub const DEFAULT_HOLD_PROGRESS: Duration = Duration::from_secs(10);

impl SessionConfig {
    /// Defaults for a `wrap` session in dev mode.
    pub fn new(id: impl Into<Arc<str>>, name: impl Into<Arc<str>>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            mode: "wrap".into(),
            policy_mode: PolicyMode::Dev,
            limits: Limits::default(),
            seq: SeqCounter::default(),
            restart: false,
            command: None,
            logs: None,
            grace: crate::process::tree::DEFAULT_GRACE,
            refresh_timeout: ac_engine::catalog::refresh::DEFAULT_TIMEOUT,
            hold_progress: DEFAULT_HOLD_PROGRESS,
            unsafe_flags: None,
            origin: Origin::Live,
            byte_faults: None,
            upstream_timeout: None,
        }
    }
}

/// The downstream (host) side.
#[derive(Debug)]
pub enum DownLink {
    /// Our stdin and stdout.
    Stdio {
        /// Decoded host frames.
        inbox: mpsc::Receiver<Inbound>,
        /// Bytes for our stdout writer.
        out: mpsc::Sender<Bytes>,
    },
    /// An `HttpDown` client (or clients): the router feeds and drains the channels.
    Http {
        /// Decoded client frames.
        inbox: mpsc::Receiver<Inbound>,
        /// Frames for the router's dispatcher.
        out: mpsc::Sender<Bytes>,
    },
}

impl DownLink {
    /// A link over a fresh pair of channels; returns the test ends (inbox sender, output
    /// receiver).
    pub fn channels() -> (Self, mpsc::Sender<Inbound>, mpsc::Receiver<Bytes>) {
        let (inbox_tx, inbox) = mpsc::channel(CHANNEL_CAPACITY);
        let (out, out_rx) = mpsc::channel(CHANNEL_CAPACITY);
        (Self::Stdio { inbox, out }, inbox_tx, out_rx)
    }
}

/// The upstream (server) side.
#[derive(Debug)]
pub enum UpLink {
    /// A child process over stdio.
    Stdio(StdioUp),
    /// A Streamable HTTP server.
    Http(HttpUp),
}

/// The actor's upstream.
#[derive(Debug)]
enum Upstream {
    Stdio(StdioUp),
    Http(HttpUp),
}

impl Upstream {
    async fn recv(&mut self) -> Option<UpEvent> {
        match self {
            Self::Stdio(up) => up.events.recv().await,
            Self::Http(up) => up.events.recv().await,
        }
    }

    fn pid(&self) -> Option<u32> {
        match self {
            Self::Stdio(up) => up.tree.as_ref().and_then(crate::process::ProcessTree::pid),
            Self::Http(_) => None,
        }
    }
}

/// Approves or denies held frames (the approval UI, E11). Without one, decisions fail
/// with [`ControlError::UnknownHold`].
pub trait HoldBroker: Send + Sync {
    /// Applies a decision to the hold `id`.
    fn decide(
        &self,
        id: &str,
        approve: bool,
        edited_args: Option<Value>,
    ) -> Result<(), ControlError>;

    /// The held request went away (host cancel, upstream exit, session end): forget the
    /// hold `id` and record it as cancelled.
    fn cancelled(&self, _id: &str) {}
}

impl HoldBroker for ac_engine::approvals::LocalUiBroker {
    fn decide(
        &self,
        id: &str,
        approve: bool,
        edited_args: Option<Value>,
    ) -> Result<(), ControlError> {
        use ac_engine::approvals::{DecideError, Decision};
        ac_engine::approvals::LocalUiBroker::decide(
            self,
            id,
            Decision::from_parts(approve, edited_args),
            "control",
        )
        .map_err(|e| match e {
            DecideError::Unknown(id) => ControlError::UnknownHold(id),
            DecideError::BadArgs | DecideError::Placeholder(_) => {
                ControlError::BadRequest(e.to_string())
            }
        })
    }

    fn cancelled(&self, id: &str) {
        self.cancel(id);
    }
}

/// The mode a frame runs in: a loaded policy decides it (a reload may switch enforce
/// and monitor); without one, the session's configured mode. Shared with sandbox replay.
pub(crate) fn policy_mode(
    policy: &ac_engine::policy::CompiledPolicy,
    configured: ac_engine::PolicyMode,
) -> ac_engine::PolicyMode {
    if policy.enforcing() {
        policy.mode
    } else {
        configured
    }
}

/// What the session needs from outside.
#[derive(Clone)]
pub struct SessionDeps {
    /// The pipeline, swapped atomically on policy reload.
    pub pipeline: Arc<ArcSwap<Pipeline>>,
    /// Lossy per-frame telemetry, for frames the pipeline never sees.
    pub sink: Arc<dyn TelemetrySink>,
    /// Reliable writes (the session row).
    pub store_ctl: Arc<dyn StoreControl>,
    /// This session's catalog.
    pub catalog: CatalogHandle,
    /// The approval broker, when there is one.
    pub holds: Option<Arc<dyn HoldBroker>>,
    /// The lockfile the floor verifies against (`LockSnapshot::none()` without one).
    pub lock: Arc<ac_engine::lock::LockSnapshot>,
    /// The live policy; every frame pins `policy.current()` (`PolicyStore::dev()` in dev
    /// mode).
    pub policy: Arc<ac_engine::policy::PolicyStore>,
    /// The process's response mocks (shared with the pipeline's `MockCallout`).
    pub mocks: ac_engine::callouts::mock::MockStore,
}

impl fmt::Debug for SessionDeps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionDeps").finish_non_exhaustive()
    }
}

/// Why a control command failed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ControlError {
    /// No such hold.
    #[error("unknown hold {0}")]
    UnknownHold(String),
    /// Not implemented in this build.
    #[error("{0} is not supported yet")]
    Unsupported(&'static str),
    /// The request is unusable.
    #[error("bad request: {0}")]
    BadRequest(String),
    /// The session is gone.
    #[error("the session has ended")]
    Closed,
}

/// The answer to a synthetic request: its id, and where its response will arrive.
#[derive(Debug)]
pub struct SyntheticReply {
    /// The synthetic id (`ac~…`).
    pub id: RpcId,
    /// Resolves with the final response frame (after the server→host pipeline). Dropped
    /// when the request is denied without a reply, cancelled, or the upstream dies.
    pub response: oneshot::Receiver<Frame>,
}

/// Commands from the control endpoint, the fetcher and replay.
#[derive(Debug)]
pub enum ControlCmd {
    /// Send a request of our own upstream, through the pipeline.
    Synthetic {
        /// The request; `jsonrpc` and `id` are set by the session.
        request: Value,
        /// `Refresh`, `Replay`, …
        origin: Origin,
        /// Findings to attach to the request's trace.
        findings: Vec<Finding>,
        /// Answered at once with the id and the response receiver.
        reply: oneshot::Sender<Result<SyntheticReply, ControlError>>,
    },
    /// Decide a hold.
    Decide {
        /// The hold id.
        id: String,
        /// Approve or deny.
        approve: bool,
        /// Replacement arguments.
        edited_args: Option<Value>,
        /// The result.
        reply: oneshot::Sender<Result<(), ControlError>>,
    },
    /// Add, remove or toggle a mock (`MockCmd` JSON).
    Mock {
        /// The mock definition.
        spec: Value,
        /// The result.
        reply: oneshot::Sender<Result<(), ControlError>>,
    },
    /// Record where this process's control endpoint listens.
    SetControl {
        /// `127.0.0.1:port`.
        addr: String,
        /// The bearer token.
        token: String,
    },
    /// Stop the session.
    Shutdown,
}

/// What a session looks like from outside, kept current by the actor.
#[derive(Clone, Debug, Default)]
pub struct SessionSnapshot {
    /// The era.
    pub era: Era,
    /// Legacy: the host sent `notifications/initialized`.
    pub initialized: bool,
    /// The host's `clientInfo`.
    pub client_info: Option<Value>,
    /// The host's capabilities.
    pub client_caps: Option<Value>,
    /// The latest `_meta` a host request carried (modern).
    pub last_meta: Option<Value>,
    /// The upstream's process id.
    pub pid: Option<u32>,
}

/// Shared, read-mostly session state.
#[derive(Debug, Default)]
pub struct SessionShared(Mutex<SessionSnapshot>);

impl SessionShared {
    /// A copy of the state.
    pub fn snapshot(&self) -> SessionSnapshot {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn update(&self, f: impl FnOnce(&mut SessionSnapshot)) {
        f(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner));
    }
}

/// Why the session ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExitReason {
    /// The host closed our stdin.
    HostEof,
    /// The host stopped reading our stdout.
    StdoutClosed,
    /// The upstream exited by itself (legacy, or modern without `--restart`).
    ChildExited,
    /// A shutdown was requested (signal or control).
    Shutdown,
    /// Something broke.
    Internal(String),
}

/// How the session ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionExit {
    /// Why.
    pub reason: ExitReason,
    /// How the upstream ended, when there was one.
    pub child: Option<ExitInfo>,
}

/// A running session.
#[derive(Debug)]
pub struct SessionHandle {
    id: Arc<str>,
    ctl: mpsc::Sender<ControlCmd>,
    shared: Arc<SessionShared>,
    join: JoinHandle<SessionExit>,
}

impl SessionHandle {
    /// The session id.
    pub fn id(&self) -> &Arc<str> {
        &self.id
    }

    /// A sender for control commands.
    pub fn control(&self) -> mpsc::Sender<ControlCmd> {
        self.ctl.clone()
    }

    /// The current state.
    pub fn snapshot(&self) -> SessionSnapshot {
        self.shared.snapshot()
    }

    /// The shared state.
    pub fn shared(&self) -> Arc<SessionShared> {
        self.shared.clone()
    }

    /// Sends a synthetic request (see [`ControlCmd::Synthetic`]).
    pub async fn synthetic(
        &self,
        request: Value,
        origin: Origin,
        findings: Vec<Finding>,
    ) -> Result<SyntheticReply, ControlError> {
        synthetic(&self.ctl, request, origin, findings).await
    }

    /// Asks the session to stop.
    pub async fn shutdown(&self) {
        let _ = self.ctl.send(ControlCmd::Shutdown).await;
    }

    /// Whether the session already ended.
    pub fn is_finished(&self) -> bool {
        self.join.is_finished()
    }

    /// Waits for the session to end.
    pub async fn join(self) -> SessionExit {
        self.join.await.unwrap_or_else(|error| SessionExit {
            reason: ExitReason::Internal(format!("session task failed: {error}")),
            child: None,
        })
    }
}

/// Sends a synthetic request over a control channel.
pub async fn synthetic(
    ctl: &mpsc::Sender<ControlCmd>,
    request: Value,
    origin: Origin,
    findings: Vec<Finding>,
) -> Result<SyntheticReply, ControlError> {
    let (reply, rx) = oneshot::channel();
    ctl.send(ControlCmd::Synthetic {
        request,
        origin,
        findings,
        reply,
    })
    .await
    .map_err(|_| ControlError::Closed)?;
    rx.await.map_err(|_| ControlError::Closed)?
}

/// Copies upstream stderr lines into the store (best effort; never blocks).
pub fn spawn_log_drain(
    mut rx: mpsc::Receiver<ServerLog>,
    store: Arc<dyn StoreControl>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        while let Some(log) = rx.recv().await {
            store.try_record(StoreRecord::ServerLog {
                session_id: log.session.to_string(),
                ts_us: log.ts_us,
                line: log.line,
            });
        }
    })
}

/// Who sent a frame, so its outcome can be routed.
enum Source {
    /// The host; `request` is set for requests (to release the mux entry when the
    /// request is answered locally).
    Host { request: Option<RpcId> },
    /// One of our synthetic requests.
    Synthetic(RpcId),
    /// The server; `to` is where a forwarded frame goes.
    Server(Dest),
}

/// Where a server frame goes when forwarded.
enum Dest {
    Host,
    Caller(oneshot::Sender<Frame>),
    Nowhere,
}

type ParkedFuture = Pin<Box<dyn Future<Output = (Source, Outcome)> + Send>>;

/// Builds the pending-request record for a request frame.
pub fn pending_for(frame: &Frame, synthetic: bool) -> Option<PendingRequest> {
    let method = frame.method()?.clone();
    let params = frame.params();
    let name = method
        .target_name_field()
        .and_then(|field| params?.get(field)?.as_str())
        .map(str::to_owned);
    let cursor = params
        .and_then(|p| p.get("cursor"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    Some(PendingRequest {
        method,
        name,
        // MRTR integrity (AskCorrelation) matches retries on it.
        args_digest: ac_engine::args_digest(params),
        started_at: Instant::now(),
        synthetic,
        cursor,
    })
}

pub(crate) fn warn(message: &str) {
    use std::io::Write as _;
    let _ = writeln!(std::io::stderr(), "aircurtain: {message}");
}

fn encode(value: &Value) -> Bytes {
    Bytes::from(serde_json::to_vec(value).unwrap_or_default())
}

struct Actor {
    cfg: SessionConfig,
    deps: SessionDeps,
    shared: Arc<SessionShared>,
    refresh: RefreshHandle,
    ctl_rx: mpsc::Receiver<ControlCmd>,
    down_inbox: mpsc::Receiver<Inbound>,
    down_out: mpsc::Sender<Bytes>,
    up: Upstream,
    mux: IdMux,
    era: EraDetector,
    parked: FuturesUnordered<ParkedFuture>,
    /// Parked host requests: the abort handle and the hold id.
    parked_ids: HashMap<RpcId, (AbortHandle, String)>,
    synthetic_origin: HashMap<RpcId, Origin>,
    /// Forwarded host requests and when their `--upstream-timeout` runs out.
    deadlines: HashMap<RpcId, Instant>,
    row: SessionRow,
    initialized: bool,
    client_info: Option<Value>,
    server_info: Option<Value>,
}

/// The session actor.
#[derive(Debug)]
pub struct Session;

impl Session {
    /// Starts the actor.
    pub fn spawn(
        cfg: SessionConfig,
        down: DownLink,
        up: UpLink,
        deps: SessionDeps,
    ) -> SessionHandle {
        let (ctl, ctl_rx) = mpsc::channel(CHANNEL_CAPACITY);
        let shared = Arc::new(SessionShared::default());
        let fetcher = Arc::new(SessionFetcher::new(ctl.clone(), shared.clone()));
        let refresher = Arc::new(
            CatalogRefresher::new(fetcher, deps.catalog.clone()).with_timeout(cfg.refresh_timeout),
        );
        let refresh = RefreshHandle::new(refresher, cfg.policy_mode);
        let (inbox, out, down_transport) = match down {
            DownLink::Stdio { inbox, out } => (inbox, out, "stdio"),
            DownLink::Http { inbox, out } => (inbox, out, "http"),
        };
        let (up, up_transport, upstream) = match up {
            UpLink::Stdio(up) => (
                Upstream::Stdio(up),
                "stdio",
                cfg.command.as_ref().map(upstream_text),
            ),
            UpLink::Http(up) => {
                let url = up.url_text();
                (Upstream::Http(up), "http", Some(url))
            }
        };
        let pid = up.pid();
        shared.update(|s| s.pid = pid);
        let row = SessionRow {
            id: cfg.id.to_string(),
            name: Some(cfg.name.to_string()),
            mode: cfg.mode.clone(),
            policy_mode: policy_mode_str(cfg.policy_mode).into(),
            down_transport: Some(down_transport.into()),
            up_transport: Some(up_transport.into()),
            upstream,
            pid: pid.map(i64::from),
            unsafe_flags: cfg.unsafe_flags.clone(),
            started_at: now_us(),
            ..SessionRow::default()
        };
        let id = cfg.id.clone();
        let actor = Actor {
            cfg,
            deps,
            shared: shared.clone(),
            refresh,
            ctl_rx,
            down_inbox: inbox,
            down_out: out,
            up,
            mux: IdMux::new(),
            era: EraDetector::new(),
            parked: FuturesUnordered::new(),
            parked_ids: HashMap::new(),
            synthetic_origin: HashMap::new(),
            deadlines: HashMap::new(),
            row,
            initialized: false,
            client_info: None,
            server_info: None,
        };
        let join = tokio::spawn(actor.run());
        SessionHandle {
            id,
            ctl,
            shared,
            join,
        }
    }
}

fn policy_mode_str(mode: PolicyMode) -> &'static str {
    match mode {
        PolicyMode::Dev => "dev",
        PolicyMode::Policy => "policy",
        PolicyMode::Locked => "locked",
        PolicyMode::Monitor => "monitor",
    }
}

/// The command line as stored: secrets in arguments are redacted.
fn upstream_text(cmd: &ResolvedCommand) -> String {
    let mut text = cmd.program.display().to_string();
    for arg in &cmd.args {
        text.push(' ');
        text.push_str(&arg.to_string_lossy());
    }
    ac_engine::secrets::redact(&text).unwrap_or(text)
}

/// Sleeps until `at` (forever without one; the `select!` branch is disabled then).
async fn sleep_until_opt(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at.into()).await,
        None => std::future::pending().await,
    }
}

impl Actor {
    async fn run(mut self) -> SessionExit {
        self.save_row();
        let reason = loop {
            let next_deadline = self.deadlines.values().min().copied();
            tokio::select! {
                biased;
                () = sleep_until_opt(next_deadline), if next_deadline.is_some() => {
                    if let Err(reason) = self.on_deadlines().await {
                        break reason;
                    }
                }
                Some(cmd) = self.ctl_rx.recv() => {
                    if let Some(reason) = self.on_control(cmd).await {
                        break reason;
                    }
                }
                Some((source, outcome)) = self.parked.next(), if !self.parked.is_empty() => {
                    if let Err(reason) = self.route(source, outcome).await {
                        break reason;
                    }
                }
                event = self.up.recv() => {
                    if let Some(reason) = self.on_up(event.unwrap_or(UpEvent::Closed)).await {
                        break reason;
                    }
                }
                inbound = self.down_inbox.recv() => {
                    if let Some(reason) = self.on_down(inbound.unwrap_or(Inbound::Eof)).await {
                        break reason;
                    }
                }
            }
        };
        self.finish(reason).await
    }

    /// Stops the upstream and records the end of the session.
    async fn finish(mut self, reason: ExitReason) -> SessionExit {
        self.abort_parked();
        let child = self.stop_upstream().await;
        let store = self.deps.store_ctl.clone();
        let rec = StoreRecord::SessionEnd {
            id: self.cfg.id.to_string(),
            ended_at: now_us(),
            exit_code: child.and_then(|c| c.code).map(i64::from),
        };
        let _ = tokio::task::spawn_blocking(move || store.record(rec)).await;
        SessionExit { reason, child }
    }

    /// Stdio: closes the child's stdin (by dropping the only sender) and shuts the tree
    /// down. HTTP: stops the streams and ends a legacy session.
    async fn stop_upstream(&mut self) -> Option<ExitInfo> {
        match &mut self.up {
            Upstream::Stdio(up) => {
                let (closed, _) = mpsc::channel(1);
                drop(std::mem::replace(&mut up.out, closed));
                let tree = up.tree.take()?;
                Some(tree.shutdown(self.cfg.grace).await)
            }
            Upstream::Http(up) => {
                up.shutdown().await;
                None
            }
        }
    }

    fn save_row(&self) {
        let store = self.deps.store_ctl.clone();
        let rec = StoreRecord::Session(Box::new(self.row.clone()));
        tokio::task::spawn_blocking(move || store.record(rec));
    }

    fn view(&self, origin: Origin, duplicate: bool, policy: &CompiledPolicy) -> SessionView {
        SessionView {
            id: self.cfg.id.clone(),
            name: self.cfg.name.clone(),
            era: self.era.era(),
            client_info: self.client_info.clone(),
            server_info: self.server_info.clone(),
            transport: match self.up {
                Upstream::Stdio(_) => Transport::Stdio,
                Upstream::Http(_) => Transport::Http,
            },
            origin,
            policy_mode: policy_mode(policy, self.cfg.policy_mode),
            inflight: self.mux.inflight(),
            duplicate_inflight_id: duplicate,
        }
    }

    fn ctx(&self, origin: Origin, duplicate: bool) -> FrameCtx {
        let policy = self.deps.policy.current();
        let mut cx = FrameCtx::pinned(
            Arc::new(self.view(origin, duplicate, &policy)),
            self.deps.catalog.clone(),
            policy,
            self.deps.lock.clone(),
        );
        cx.refresh = Some(self.refresh.clone());
        cx
    }

    fn next_meta(&self) -> FrameMeta {
        FrameMeta::new(
            self.cfg
                .seq
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            Transport::Stdio,
        )
    }

    fn on_era(&mut self, change: EraChange) {
        if change.unknown_version {
            warn(&format!("unknown protocol version in era {:?}", change.era));
        }
        let era = change.era;
        self.shared.update(|s| s.era = era.clone());
        match &era {
            Era::Legacy(v) | Era::Modern(v) => {
                self.row.era = Some(
                    if matches!(era, Era::Legacy(_)) {
                        "legacy"
                    } else {
                        "modern"
                    }
                    .into(),
                );
                self.row.protocol_version = Some(v.as_str().to_owned());
                self.save_row();
            }
            Era::Unknown | Era::Probing => {}
        }
    }

    /// Drops every parked request; their holds are recorded as cancelled.
    fn abort_parked(&mut self) {
        for (handle, hold) in self.parked_ids.values() {
            if let Some(broker) = &self.deps.holds {
                broker.cancelled(hold);
            }
            handle.abort();
        }
        self.parked_ids.clear();
    }

    /// Runs the pipeline and routes (or parks) the result.
    async fn process(
        &mut self,
        cx: FrameCtx,
        frame: Frame,
        source: Source,
    ) -> Result<(), ExitReason> {
        let pipeline = self.deps.pipeline.load_full();
        let progress_token = frame
            .params()
            .and_then(|p| p.pointer("/_meta/progressToken"))
            .cloned();
        match pipeline.run(cx, frame, &self.mux) {
            Step::Done(outcome) => self.route(source, outcome).await,
            Step::Parked(parked) => {
                let (handle, registration) = AbortHandle::new_pair();
                let approval = matches!(parked.hold().reason, HoldReason::Approval { .. });
                if let Source::Host {
                    request: Some(id), ..
                } = &source
                {
                    self.parked_ids
                        .insert(id.clone(), (handle, parked.hold().id.to_string()));
                }
                // A held approval keeps the host waiting: progress keep-alives stop its
                // request timeout from firing (plan §8.5).
                let keep_alive = progress_token
                    .filter(|_| approval && matches!(source, Source::Host { .. }))
                    .map(|token| (token, self.down_out.clone(), self.cfg.hold_progress));
                let future = async move {
                    let resume = Abortable::new(parked.resume(pipeline), registration);
                    let outcome = match keep_alive {
                        None => resume.await,
                        Some((token, out, every)) => {
                            tokio::pin!(resume);
                            let mut tick = tokio::time::interval_at(
                                tokio::time::Instant::now() + every,
                                every,
                            );
                            let mut n: u64 = 0;
                            loop {
                                tokio::select! {
                                    outcome = &mut resume => break outcome,
                                    _ = tick.tick() => {
                                        n = n.saturating_add(1);
                                        let note = serde_json::json!({
                                            "jsonrpc": "2.0",
                                            "method": "notifications/progress",
                                            "params": {
                                                "progressToken": token,
                                                "progress": n,
                                                "message": "awaiting approval (aircurtain)",
                                            },
                                        });
                                        let _ = out.send(encode(&note)).await;
                                    }
                                }
                            }
                        }
                    }
                    .unwrap_or(Outcome::Drop);
                    (source, outcome)
                };
                self.parked.push(Box::pin(future));
                Ok(())
            }
        }
    }

    async fn send_down(&mut self, bytes: Bytes) -> Result<(), ExitReason> {
        self.down_out
            .send(bytes)
            .await
            .map_err(|_| ExitReason::StdoutClosed)
    }

    async fn send_up(&mut self, frame: Frame) {
        match &mut self.up {
            // A failure means the child's stdin is gone; the up reader reports the exit.
            Upstream::Stdio(up) => {
                let _ = up.out.send(frame.encode()).await;
            }
            Upstream::Http(up) => up.send(frame, &self.era.era()),
        }
    }

    async fn route(&mut self, source: Source, outcome: Outcome) -> Result<(), ExitReason> {
        match source {
            Source::Host { request } => {
                if let Some(id) = &request {
                    self.parked_ids.remove(id);
                }
                match outcome {
                    Outcome::Forward(frame) => {
                        if let (Some(id), Some(limit)) = (&request, self.cfg.upstream_timeout) {
                            self.deadlines.insert(id.clone(), Instant::now() + limit);
                        }
                        self.send_up(frame).await;
                    }
                    other => {
                        // Answered (or dropped) here: the server never sees it.
                        if let Some(id) = &request {
                            self.mux.route_response(id);
                            self.mux.take_cancelled(id);
                        }
                        if let Outcome::Reply(frame) = other {
                            self.send_down(frame.encode()).await?;
                        }
                    }
                }
            }
            Source::Synthetic(id) => match outcome {
                Outcome::Forward(frame) => self.send_up(frame).await,
                Outcome::Reply(frame) => {
                    self.synthetic_origin.remove(&id);
                    if let Route::Synthetic(_, tx) = self.mux.route_response(&id) {
                        let _ = tx.send(frame);
                    }
                }
                Outcome::Drop => {
                    self.synthetic_origin.remove(&id);
                    self.mux.route_response(&id);
                }
            },
            Source::Server(dest) => match outcome {
                Outcome::Forward(frame) => match dest {
                    Dest::Host => self.send_down(frame.encode()).await?,
                    Dest::Caller(tx) => {
                        let _ = tx.send(frame);
                    }
                    Dest::Nowhere => {}
                },
                Outcome::Reply(frame) => self.send_up(frame).await,
                Outcome::Drop => {}
            },
        }
        Ok(())
    }

    async fn on_down(&mut self, inbound: Inbound) -> Option<ExitReason> {
        let result = match inbound {
            Inbound::Frame(frame) => self.on_host_frame(frame).await,
            Inbound::Malformed { error, .. } => {
                warn(&format!("malformed frame from the host: {error}"));
                self.send_down(encode(&error_response(
                    None,
                    PARSE_ERROR,
                    "Parse error",
                    None,
                )))
                .await
            }
            Inbound::Oversize { len } => {
                warn(&format!(
                    "dropped a {len}-byte frame from the host (over the cap)"
                ));
                self.send_down(encode(&error_response(
                    None,
                    AcCode::FrameLimit.code(),
                    "frame too large",
                    None,
                )))
                .await
            }
            Inbound::Eof => Err(ExitReason::HostEof),
        };
        result.err()
    }

    async fn on_host_frame(&mut self, frame: Frame) -> Result<(), ExitReason> {
        if let Some(change) = self.era.observe(&frame, None) {
            self.on_era(change);
        }
        let mut duplicate = false;
        let mut request = None;
        let mut answered = None;
        match frame.kind() {
            Kind::Request => {
                self.note_host_request(&frame);
                if let (Some(id), Some(pending)) = (frame.id(), pending_for(&frame, false)) {
                    if self.mux.register_host(id.clone(), pending).is_ok() {
                        request = Some(id.clone());
                    } else {
                        duplicate = true;
                    }
                }
            }
            Kind::Notification => {
                if frame.method() == Some(&Method::Initialized) {
                    self.initialized = true;
                    self.shared.update(|s| s.initialized = true);
                }
                if frame.method() == Some(&Method::Cancelled) && self.on_cancel(&frame) {
                    // The request is parked: it never reached the server, so neither
                    // does the cancel.
                    return Ok(());
                }
            }
            Kind::Response | Kind::ErrorResponse => {
                // An answer to a server ask: ResponseCorrelation allows it only when it
                // is correlated (without this every host answer was dropped).
                if let Some(ask) = frame.id().and_then(|id| self.mux.route_client_answer(id)) {
                    answered = Some(PendingRequest {
                        method: ask.method,
                        name: None,
                        args_digest: [0; 32],
                        started_at: ask.started_at,
                        synthetic: false,
                        cursor: None,
                    });
                }
            }
            Kind::Batch | Kind::Invalid(_) => {}
        }
        let mut cx = self.ctx(self.cfg.origin, duplicate);
        cx.correlated = answered;
        // HttpDown requests carry their headers for HeaderGuard.
        cx.headers = frame.meta().headers.clone();
        self.process(cx, frame, Source::Host { request }).await
    }

    /// Remembers what the host told us about itself.
    fn note_host_request(&mut self, frame: &Frame) {
        let Some(params) = frame.params() else {
            return;
        };
        if frame.method() == Some(&Method::Initialize) {
            self.client_info = params.get("clientInfo").cloned();
            let caps = params.get("capabilities").cloned();
            let info = self.client_info.clone();
            self.shared.update(|s| {
                s.client_info = info;
                s.client_caps = caps;
            });
            self.row.client_info = self.client_info.as_ref().map(Value::to_string);
        } else if let Some(meta_value) = params.get("_meta")
            && meta::protocol_version(params).is_some()
        {
            let meta_value = meta_value.clone();
            let info = meta_value.get(meta::CLIENT_INFO).cloned();
            let caps = meta::client_caps(params).cloned();
            if self.client_info.is_none() {
                self.client_info = info.clone();
            }
            self.shared.update(|s| {
                s.last_meta = Some(meta_value);
                if info.is_some() {
                    s.client_info = info;
                }
                if caps.is_some() {
                    s.client_caps = caps;
                }
            });
        }
    }

    /// Host `notifications/cancelled`. Returns true when the request was parked (it is
    /// dropped and the notification must not be forwarded).
    fn on_cancel(&mut self, frame: &Frame) -> bool {
        let Some(id) = frame
            .params()
            .and_then(|p| p.get("requestId"))
            .and_then(RpcId::from_value)
        else {
            return false;
        };
        if let Some((handle, hold)) = self.parked_ids.remove(&id) {
            if let Some(broker) = &self.deps.holds {
                broker.cancelled(&hold);
            }
            handle.abort();
            return true;
        }
        self.deadlines.remove(&id);
        self.mux.cancel(&id);
        false
    }

    /// `--upstream-timeout` ran out for some forwarded requests: answer the host with
    /// `-32013`, cancel upstream, and forget the request (a late answer is unsolicited).
    async fn on_deadlines(&mut self) -> Result<(), ExitReason> {
        let now = Instant::now();
        let expired: Vec<RpcId> = self
            .deadlines
            .iter()
            .filter(|(_, at)| **at <= now)
            .map(|(id, _)| id.clone())
            .collect();
        let limit = self.cfg.upstream_timeout.unwrap_or_default();
        for id in expired {
            self.deadlines.remove(&id);
            if !matches!(self.mux.route_response(&id), Route::Host(_)) {
                continue;
            }
            self.mux.take_cancelled(&id);
            let message = format!(
                "the MCP server did not answer within {} s (--upstream-timeout)",
                limit.as_secs()
            );
            let error = error_response(
                Some(&id),
                AcCode::Timeout.code(),
                &message,
                Some(json!({"aircurtain": {"code": AcCode::Timeout.name()}})),
            );
            self.send_down(encode(&error)).await?;
            let cancel = json!({
                "jsonrpc": "2.0",
                "method": "notifications/cancelled",
                "params": {"requestId": id.to_value(), "reason": message},
            });
            let frame = Frame::from_value(cancel, Direction::HostToServer, self.next_meta());
            self.send_up(frame).await;
            warn(&format!(
                "request {id} timed out after {} s; cancelled",
                limit.as_secs()
            ));
        }
        Ok(())
    }

    async fn on_up(&mut self, event: UpEvent) -> Option<ExitReason> {
        match event {
            UpEvent::Frame(frame) => self.on_server_frame(frame).await.err(),
            UpEvent::Malformed { error, .. } => {
                warn(&format!("malformed frame from the server: {error}"));
                None
            }
            UpEvent::Oversize { len } => {
                warn(&format!(
                    "dropped a {len}-byte frame from the server (over the cap)"
                ));
                None
            }
            UpEvent::Closed => self.on_child_exit().await,
        }
    }

    async fn on_server_frame(&mut self, frame: Frame) -> Result<(), ExitReason> {
        let mut dest = Dest::Host;
        let mut correlated = None;
        let mut origin = Origin::Live;
        let mut late = false;
        match frame.kind() {
            Kind::Response | Kind::ErrorResponse => {
                if let Some(id) = frame.id() {
                    match self.mux.route_response(id) {
                        Route::Host(pending) => {
                            self.deadlines.remove(id);
                            late = self.mux.take_cancelled(id);
                            correlated = Some(pending);
                        }
                        Route::Synthetic(pending, tx) => {
                            origin = self.synthetic_origin.remove(id).unwrap_or(Origin::Replay);
                            correlated = Some(pending);
                            dest = Dest::Caller(tx);
                        }
                        Route::Unsolicited => {}
                    }
                }
            }
            Kind::Request => {
                if let (Some(id), Some(method)) = (frame.id(), frame.method()) {
                    self.mux.register_server_ask(
                        id.clone(),
                        AskSummary {
                            method: method.clone(),
                            started_at: Instant::now(),
                        },
                    );
                }
            }
            Kind::Notification => {
                // Progress for a token we minted goes to the UI only.
                let ours = frame
                    .params()
                    .and_then(|p| p.get("progressToken"))
                    .and_then(Value::as_str)
                    .is_some_and(|t| self.mux.progress_route(t).is_some());
                if ours {
                    dest = Dest::Nowhere;
                }
            }
            Kind::Batch | Kind::Invalid(_) => {}
        }
        let pending_method = correlated
            .as_ref()
            .map(|p: &PendingRequest| p.method.clone());
        if let Some(change) = self.era.observe(&frame, pending_method.as_ref()) {
            self.on_era(change);
        }
        if pending_method == Some(Method::Initialize)
            && let Some(info) = frame.result().and_then(|r| r.get("serverInfo"))
        {
            self.server_info = Some(info.clone());
            self.row.server_info = Some(info.to_string());
            self.save_row();
        }
        let mut cx = self.ctx(origin, false);
        cx.correlated = correlated;
        if late && matches!(self.era.era(), Era::Modern(_)) {
            cx.add(Finding::new(
                Layer::Floor,
                RULE_LATE_MESSAGE,
                Severity::Low,
                Action::Annotated,
                "response arrived after the host cancelled the request",
            ));
        }
        self.process(cx, frame, Source::Server(dest)).await
    }

    /// The child closed its stdout: fail everything in flight (plan §8.5), then exit
    /// (legacy) or respawn (modern with `--restart`).
    async fn on_child_exit(&mut self) -> Option<ExitReason> {
        self.abort_parked();
        self.synthetic_origin.clear();
        self.deadlines.clear();
        for (id, pending) in self.mux.drain_host() {
            if pending.synthetic {
                continue;
            }
            let error = error_response(
                Some(&id),
                AcCode::UpstreamUnavailable.code(),
                "the MCP server exited",
                Some(json!({"aircurtain": {"code": AcCode::UpstreamUnavailable.name()}})),
            );
            if self.send_down(encode(&error)).await.is_err() {
                return Some(ExitReason::StdoutClosed);
            }
        }
        let modern = matches!(self.era.era(), Era::Modern(_));
        if modern && self.cfg.restart {
            let info = self.stop_upstream().await;
            warn(&format!(
                "the MCP server exited ({info:?}); restarting it (--restart)"
            ));
            match self.respawn() {
                Ok(()) => return None,
                Err(error) => {
                    warn(&format!("restart failed: {error}"));
                    return Some(ExitReason::ChildExited);
                }
            }
        }
        Some(ExitReason::ChildExited)
    }

    fn respawn(&mut self) -> Result<(), String> {
        let cmd = self
            .cfg
            .command
            .clone()
            .ok_or_else(|| "no command to restart".to_owned())?;
        let up = StdioUp::spawn(
            &cmd,
            &self.cfg.limits,
            self.cfg.seq.clone(),
            self.cfg.id.clone(),
            self.cfg.logs.clone(),
        )
        .map_err(|e| e.to_string())?;
        let pid = up.tree.as_ref().and_then(crate::process::ProcessTree::pid);
        self.up = Upstream::Stdio(up);
        self.shared.update(|s| s.pid = pid);
        self.row.pid = pid.map(i64::from);
        self.save_row();
        Ok(())
    }

    async fn on_control(&mut self, cmd: ControlCmd) -> Option<ExitReason> {
        match cmd {
            ControlCmd::Synthetic {
                request,
                origin,
                findings,
                reply,
            } => match self.start_synthetic(request, origin, findings).await {
                Ok((answer, frame_result)) => {
                    let _ = reply.send(Ok(answer));
                    frame_result.err()
                }
                Err(error) => {
                    let _ = reply.send(Err(error));
                    None
                }
            },
            ControlCmd::Decide {
                id,
                approve,
                edited_args,
                reply,
            } => {
                let result = match &self.deps.holds {
                    Some(broker) => broker.decide(&id, approve, edited_args),
                    None => Err(ControlError::UnknownHold(id)),
                };
                let _ = reply.send(result);
                None
            }
            ControlCmd::Mock { spec, reply } => {
                let result = serde_json::from_value::<ac_engine::callouts::mock::MockCmd>(spec)
                    .map_err(|e| ControlError::BadRequest(e.to_string()))
                    .and_then(|cmd| {
                        self.deps
                            .mocks
                            .apply(cmd)
                            .map(|_| ())
                            .map_err(|e| ControlError::BadRequest(e.to_string()))
                    });
                let _ = reply.send(result);
                None
            }
            ControlCmd::SetControl { addr, token } => {
                self.row.control_addr = Some(addr);
                self.row.control_token = Some(token);
                let store = self.deps.store_ctl.clone();
                let rec = StoreRecord::Session(Box::new(self.row.clone()));
                // Important: the hub can't reach this process without it.
                let _ = tokio::task::spawn_blocking(move || store.record(rec)).await;
                None
            }
            ControlCmd::Shutdown => Some(ExitReason::Shutdown),
        }
    }

    /// Registers, runs and sends one synthetic request.
    async fn start_synthetic(
        &mut self,
        mut request: Value,
        origin: Origin,
        findings: Vec<Finding>,
    ) -> Result<(SyntheticReply, Result<(), ExitReason>), ControlError> {
        let object = request
            .as_object_mut()
            .ok_or_else(|| ControlError::BadRequest("a request must be an object".into()))?;
        if !object.get("method").is_some_and(Value::is_string) {
            return Err(ControlError::BadRequest("a request needs a method".into()));
        }
        object.insert("jsonrpc".into(), Value::from("2.0"));
        object.insert("id".into(), Value::from("ac~pending"));
        let probe = Frame::from_value(request.clone(), Direction::HostToServer, self.next_meta());
        let pending = pending_for(&probe, true)
            .ok_or_else(|| ControlError::BadRequest("not a request".into()))?;
        let (tx, response) = oneshot::channel();
        let id = self.mux.register_synthetic(pending, tx);
        if let Some(object) = request.as_object_mut() {
            object.insert("id".into(), id.to_value());
        }
        self.synthetic_origin.insert(id.clone(), origin);
        let frame = Frame::from_value(request, Direction::HostToServer, self.next_meta());
        let mut cx = self.ctx(origin, false);
        cx.findings = findings;
        let result = self.process(cx, frame, Source::Synthetic(id.clone())).await;
        Ok((SyntheticReply { id, response }, result))
    }
}
