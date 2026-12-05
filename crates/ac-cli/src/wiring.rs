//! Shared wiring for `wrap`, `proxy` and `inspect` (plan §4.5, §4.6): the trace store,
//! the Phase 1 pipeline, session dependencies and the UI hub.

use std::{
    io::IsTerminal as _,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use ac_api::{
    AppState, HubInfo, WsHub, bind_hub, find_hub, remove_hub_file, router, serve, write_hub_file,
};
use ac_engine::{
    NullSink, NullStore, Pipeline, StoreControl, StoreRecord, TelemetrySink,
    catalog::CatalogHandle,
    finding::{Action, Finding, Layer, Severity},
    floor,
    policy::{PolicyStore, ReloadOutcome, store::PolicyWatcher},
};
use ac_proxy::SessionDeps;
use ac_store::{Redactor, RetentionPolicy, Store, StoreWriter, StoreWriterHandle, WriterConfig};
use arc_swap::ArcSwap;
use tokio::{sync::oneshot, task::JoinHandle};

use crate::{logging::say, paths};

/// The trace store for one process, or nothing when the database can't be opened (the
/// proxy still runs; traffic just isn't recorded).
pub struct Telemetry {
    /// The writer thread, when the database opened.
    pub writer: Option<StoreWriterHandle>,
    /// Per-frame telemetry.
    pub sink: Arc<dyn TelemetrySink>,
    /// Reliable rows.
    pub store_ctl: Arc<dyn StoreControl>,
    /// The database path.
    pub db: PathBuf,
}

impl Telemetry {
    /// Opens the writer on `db`; `secret_headers` are redacted from stored payloads.
    pub fn open(db: &Path, secret_headers: Vec<String>) -> Self {
        let config = WriterConfig {
            redactor: Redactor::new(secret_headers),
            retention: Some(RetentionPolicy::default()),
            ..WriterConfig::default()
        };
        match StoreWriter::spawn_with(db, config) {
            Ok(writer) => Self {
                sink: Arc::new(writer.clone()),
                store_ctl: Arc::new(writer.clone()),
                writer: Some(writer),
                db: db.to_path_buf(),
            },
            Err(error) => {
                say(format!(
                    "trace store unavailable ({error}); traffic will not be recorded"
                ));
                Self {
                    writer: None,
                    sink: Arc::new(NullSink),
                    store_ctl: Arc::new(NullStore),
                    db: db.to_path_buf(),
                }
            }
        }
    }

    /// Commits what's queued and stops the writer thread.
    pub fn close(&self) {
        if let Some(writer) = &self.writer {
            let _ = writer.flush(Duration::from_secs(2));
            let _ = writer.shutdown();
        }
    }
}

/// What the callouts share with the session (mocks; approvals come with holds).
#[derive(Clone, Debug, Default)]
pub struct Callouts {
    /// Response mocks.
    pub mocks: ac_engine::callouts::mock::MockStore,
    /// The approval broker for `hold:` rules (plan §15.6); none in one-shot commands,
    /// which have nobody to approve.
    pub holds: Option<ac_engine::approvals::LocalUiBroker>,
    /// Host-directed faults (`wrap --chaos`), last among the callouts.
    pub chaos: Option<Arc<ac_engine::callouts::chaos::ChaosCallout>>,
}

impl Callouts {
    /// Loads `--mocks` when given.
    pub fn load(mocks: Option<&std::path::Path>) -> Result<Self, String> {
        let mocks = match mocks {
            Some(path) => {
                ac_engine::callouts::mock::MockStore::load(path).map_err(|e| e.to_string())?
            }
            None => ac_engine::callouts::mock::MockStore::new(),
        };
        Ok(Self {
            mocks,
            holds: None,
            chaos: None,
        })
    }

    /// With a local approval broker recording holds through `store` (kept when there is
    /// one already).
    #[must_use]
    pub fn with_holds(mut self, store: Arc<dyn StoreControl>) -> Self {
        if self.holds.is_none() {
            self.holds = Some(ac_engine::approvals::LocalUiBroker::new(store));
        }
        self
    }

    /// The broker as the session sees it.
    pub fn hold_broker(&self) -> Option<Arc<dyn ac_proxy::session::HoldBroker>> {
        self.holds
            .clone()
            .map(|broker| Arc::new(broker) as Arc<dyn ac_proxy::session::HoldBroker>)
    }
}

/// The pipeline (plan §4.4): the floor guards, the policy interceptors (inert in dev
/// mode), the callouts (mocks, approval holds, the output sanitizer), then the sink.
pub fn phase1_pipeline(
    sink: Arc<dyn TelemetrySink>,
    store_ctl: Arc<dyn StoreControl>,
    floor_config: &floor::FloorConfig,
    callouts: &Callouts,
) -> Arc<ArcSwap<Pipeline>> {
    let mut builder = Pipeline::builder().sink(sink);
    for interceptor in floor_config
        .interceptors(Arc::new(floor::StoreLockEvents(store_ctl)))
        .into_iter()
        .chain(ac_engine::policy::standard())
        .chain(ac_engine::callouts::standard_full(
            &callouts.mocks,
            callouts
                .holds
                .clone()
                .map(|broker| Arc::new(broker) as Arc<dyn ac_engine::approvals::ApprovalBroker>),
        ))
    {
        builder = builder.add(interceptor);
    }
    if let Some(chaos) = &callouts.chaos {
        builder = builder.add(chaos.clone());
    }
    Arc::new(ArcSwap::from_pointee(builder.build()))
}

/// Session dependencies over `telemetry`, with a fresh catalog and dev policy.
pub fn session_deps(
    telemetry: &Telemetry,
    floor_config: &floor::FloorConfig,
    callouts: &Callouts,
) -> SessionDeps {
    let callouts = &callouts.clone().with_holds(telemetry.store_ctl.clone());
    SessionDeps {
        pipeline: phase1_pipeline(
            telemetry.sink.clone(),
            telemetry.store_ctl.clone(),
            floor_config,
            callouts,
        ),
        sink: telemetry.sink.clone(),
        store_ctl: telemetry.store_ctl.clone(),
        catalog: CatalogHandle::default(),
        holds: callouts.hold_broker(),
        lock: Default::default(),
        policy: ac_engine::policy::PolicyStore::dev(),
        mocks: callouts.mocks.clone(),
    }
}

/// A UI hub this process serves.
#[derive(Debug)]
pub struct RunningHub {
    /// The bound port.
    pub port: u16,
    /// The API token.
    pub token: String,
    /// The live event fan-out.
    pub ws: WsHub,
    data_dir: PathBuf,
    stop: Option<oneshot::Sender<()>>,
    tail: Option<JoinHandle<()>>,
}

impl RunningHub {
    /// `http://127.0.0.1:<port>/#t=<token>`.
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/#t={}", self.port, self.token)
    }

    /// Stops serving and removes `hub.json` (when it is still ours).
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(tail) = self.tail.take() {
            tail.abort();
        }
        remove_hub_file(&self.data_dir, std::process::id());
    }
}

impl Drop for RunningHub {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// How starting the hub went.
#[derive(Debug)]
pub enum HubStart {
    /// We host it.
    Started(RunningHub),
    /// Another aircurtain process already hosts it.
    Existing(HubInfo),
    /// No port could be bound and no hub answers.
    Unavailable(String),
}

/// What the hub's policy and lockfile endpoints work on.
#[derive(Clone, Debug, Default)]
pub struct HubPolicy {
    /// The policy in force.
    pub store: Option<Arc<ac_engine::policy::PolicyStore>>,
    /// The lockfile `lock/pin` writes.
    pub lock_path: Option<PathBuf>,
}

/// Binds the hub (`preferred`, then the next ten ports), serves the UI and API over the
/// database at `db`, tails it for the live feed, and records `hub.json`. When every port
/// is taken, looks for an existing hub instead.
pub async fn start_hub(preferred: u16, db: &Path, policy: HubPolicy) -> HubStart {
    let data_dir = paths::data_dir();
    let (listener, port) = match bind_hub(preferred) {
        Ok(bound) => bound,
        Err(error) => {
            return match find_hub(&data_dir).await {
                Some(info) => HubStart::Existing(info),
                None => HubStart::Unavailable(error.to_string()),
            };
        }
    };
    let mut state = AppState::new(port);
    if let Some(store) = policy.store {
        state = state.with_policy(store, policy.lock_path);
    }
    let mut tail = None;
    match Store::open(db) {
        Ok(store) => {
            let store = Arc::new(store);
            tail = Some(state.hub.spawn_tail(store.clone(), ac_api::ws::TAIL_PERIOD));
            state = state.with_store(store);
        }
        Err(error) => say(format!("the UI has no trace data ({error})")),
    }
    let token = state.token.to_string();
    let ws = state.hub.clone();
    let (stop, stopped) = oneshot::channel::<()>();
    tokio::spawn(serve(listener, router(state), async move {
        let _ = stopped.await;
    }));
    let info = HubInfo {
        port,
        pid: std::process::id(),
        started_at: ac_store::now_us(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
    };
    if let Err(error) = write_hub_file(&data_dir, &info) {
        tracing::warn!("could not write hub.json: {error}");
    }
    HubStart::Started(RunningHub {
        port,
        token,
        ws,
        data_dir,
        stop: Some(stop),
        tail,
    })
}

/// Reports a hub start on stderr; returns the hub we host, if any.
pub fn announce_hub(start: HubStart, open: bool) -> Option<RunningHub> {
    match start {
        HubStart::Started(hub) => {
            let url = hub.url();
            say(format!("UI at {url}"));
            if open && let Err(error) = opener::open_browser(&url) {
                tracing::warn!("could not open a browser: {error}");
            }
            Some(hub)
        }
        HubStart::Existing(info) => {
            say(format!(
                "UI hub already running at http://127.0.0.1:{}/ (pid {}); this session's traffic appears there",
                info.port, info.pid
            ));
            None
        }
        HubStart::Unavailable(reason) => {
            say(format!("UI unavailable: {reason}"));
            None
        }
    }
}

/// Whether to open a browser without `--open`: only when a person runs us in a
/// terminal (a host spawning us never gives us a TTY on stdin).
pub fn interactive() -> bool {
    std::io::stdin().is_terminal()
}

/// The floor's CLI flags (`wrap` and `proxy`).
#[derive(Clone, Copy, Debug)]
pub struct FloorFlags<'a> {
    /// `--allow-private-net`.
    pub allow_private_net: &'a [String],
    /// `--ssrf-resolve`.
    pub ssrf_resolve: bool,
    /// `--max-frame-bytes`.
    pub max_frame_bytes: Option<usize>,
    /// `--max-inflight`.
    pub max_inflight: Option<usize>,
    /// `--unsafe-ignore-lock`.
    pub unsafe_ignore_lock: bool,
}

/// The floor (plan §9.1): binary defaults, then the CLI flags, then the policy's
/// `floor:` block, which may only tighten. Prints the `UNSAFE` warning for every
/// `--unsafe-*` flag still in effect.
pub fn floor_config(
    flags: FloorFlags<'_>,
    yaml: Option<&ac_engine::policy::doc::FloorYaml>,
) -> Result<floor::FloorConfig, String> {
    let mut egress = floor::EgressPolicy::from_cidrs(flags.allow_private_net)?;
    if flags.ssrf_resolve {
        egress.resolve = floor::Resolve::All;
    }
    let mut config = floor::FloorConfig::defaults().with_egress(egress);
    if let Some(bytes) = flags.max_frame_bytes {
        config = config
            .with_max_frame_bytes(bytes)
            .map_err(|e| e.to_string())?;
    }
    if let Some(max) = flags.max_inflight {
        config = config.with_max_inflight(max).map_err(|e| e.to_string())?;
    }
    if flags.unsafe_ignore_lock {
        config = config.ignoring_lock();
    }
    if let Some(yaml) = yaml {
        config.tighten(yaml).map_err(|e| e.to_string())?;
    }
    let color = std::io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    for line in config.unsafe_warnings(color) {
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), "{line}");
    }
    Ok(config)
}

/// The lockfile snapshot for `--lock` (`DIR/mcp.lock.json`, DIR = `--workspace` or the
/// current directory); empty without `--lock`.
/// The lockfile `<workspace>/mcp.lock.json` (the workspace defaults to `cwd`). It is
/// loaded whenever it exists, like the policy next to it, so pinning a server is enough
/// to protect it; `required` (`--lock`, `--locked`) makes a missing file an error.
pub fn load_lock(
    required: bool,
    workspace: Option<&std::path::Path>,
    cwd: &std::path::Path,
) -> Result<Arc<ac_engine::lock::LockSnapshot>, String> {
    let dir = match workspace {
        Some(dir) if dir.is_absolute() => dir.to_path_buf(),
        Some(dir) => cwd.join(dir),
        None => cwd.to_path_buf(),
    };
    let path = dir.join(ac_engine::lock::LOCKFILE_NAME);
    if !required && !path.is_file() {
        return Ok(Arc::default());
    }
    ac_engine::lock::LockFile::read(&path)
        .map(|file| Arc::new(file.snapshot()))
        .map_err(|error| format!("--lock: {error} (create it with `aircurtain lock`)"))
}

/// Where policy reload outcomes go: stderr always; a frame-less finding on the session
/// (`policy_reloaded` / `policy_reload_failed`); and the `policy_reloaded` WebSocket
/// event once a hub is attached.
#[derive(Clone, Default)]
pub struct ReloadEvents {
    hub: Arc<Mutex<Option<WsHub>>>,
}

impl ReloadEvents {
    /// Sends later outcomes to `hub` too.
    pub fn attach(&self, hub: &WsHub) {
        if let Ok(mut slot) = self.hub.lock() {
            *slot = Some(hub.clone());
        }
    }
}

/// Reports reloads of `store` and starts its watcher (none in dev or locked mode).
pub fn watch_policy(
    store: &Arc<PolicyStore>,
    session_id: Option<String>,
    store_ctl: Arc<dyn StoreControl>,
) -> (Option<PolicyWatcher>, ReloadEvents) {
    let events = ReloadEvents::default();
    let hub = events.hub.clone();
    store.on_reload(move |outcome| {
        let (finding, event) = match outcome {
            ReloadOutcome::Reloaded(policy) => {
                let file = policy
                    .source
                    .as_ref()
                    .map_or_else(String::new, |s| s.path.display().to_string());
                say(format!("policy reloaded: {file}"));
                (
                    Finding::new(
                        Layer::Policy,
                        "policy_reloaded",
                        Severity::Info,
                        Action::Annotated,
                        format!("policy reloaded from {file}"),
                    ),
                    ac_api::dto::WsEvent::PolicyReloaded {
                        ok: true,
                        message: None,
                    },
                )
            }
            ReloadOutcome::Failed(error) => {
                say(format!(
                    "policy reload failed; the previous policy stays in effect:\n{error}"
                ));
                (
                    Finding::new(
                        Layer::Policy,
                        "policy_reload_failed",
                        Severity::High,
                        Action::Annotated,
                        error.to_string(),
                    ),
                    ac_api::dto::WsEvent::PolicyReloaded {
                        ok: false,
                        message: Some(error.to_string()),
                    },
                )
            }
        };
        if let Some(session_id) = &session_id {
            store_ctl.record(StoreRecord::Finding {
                session_id: session_id.clone(),
                finding: Box::new(finding),
            });
        }
        if let Some(hub) = hub.lock().ok().and_then(|slot| slot.clone()) {
            hub.publish(event);
        }
    });
    let watcher = match store.watch() {
        Ok(watcher) => watcher,
        Err(error) => {
            say(format!(
                "cannot watch the policy file ({error}); edits need a restart"
            ));
            None
        }
    };
    (watcher, events)
}
