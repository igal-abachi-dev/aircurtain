//! Shared wiring for `wrap`, `proxy` and `inspect` (plan §4.5, §4.6): the trace store,
//! the Phase 1 pipeline, session dependencies and the UI hub.

use std::{
    io::IsTerminal as _,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use ac_api::{
    AppState, HubInfo, bind_hub, find_hub, remove_hub_file, router, serve, write_hub_file,
};
use ac_engine::{
    NullSink, NullStore, Pipeline, StoreControl, TelemetrySink, catalog::CatalogHandle, floor,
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

/// The Phase 1 pipeline (plan §4.4): the floor guards, then the sink.
pub fn phase1_pipeline(
    sink: Arc<dyn TelemetrySink>,
    store_ctl: Arc<dyn StoreControl>,
) -> Arc<ArcSwap<Pipeline>> {
    let mut builder = Pipeline::builder().sink(sink);
    let verifier = floor::LockVerifier::new(
        floor::OnMismatch::HideItem,
        Arc::new(floor::StoreLockEvents(store_ctl)),
    );
    for interceptor in floor::standard_with(Arc::new(verifier)) {
        builder = builder.add(interceptor);
    }
    Arc::new(ArcSwap::from_pointee(builder.build()))
}

/// Session dependencies over `telemetry`, with a fresh catalog.
pub fn session_deps(telemetry: &Telemetry) -> SessionDeps {
    SessionDeps {
        pipeline: phase1_pipeline(telemetry.sink.clone(), telemetry.store_ctl.clone()),
        sink: telemetry.sink.clone(),
        store_ctl: telemetry.store_ctl.clone(),
        catalog: CatalogHandle::default(),
        holds: None,
        lock: Default::default(),
    }
}

/// A UI hub this process serves.
#[derive(Debug)]
pub struct RunningHub {
    /// The bound port.
    pub port: u16,
    /// The API token.
    pub token: String,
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

/// Binds the hub (`preferred`, then the next ten ports), serves the UI and API over the
/// database at `db`, tails it for the live feed, and records `hub.json`. When every port
/// is taken, looks for an existing hub instead.
pub async fn start_hub(preferred: u16, db: &Path) -> HubStart {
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
