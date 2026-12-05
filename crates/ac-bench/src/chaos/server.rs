//! One bench server: a headless session through the real pipeline (origin `Bench`), the
//! chaos relay in front of the child, and the bench host on the session's downstream.

use std::{sync::Arc, time::Duration};

use ac_engine::{
    NullSink, NullStore, Origin, Pipeline, PolicyMode, catalog::CatalogHandle, floor,
    lock::LockSnapshot, policy::PolicyStore,
};
use ac_proxy::{
    DownLink, Session, SessionConfig, SessionDeps, SessionHandle, UpLink,
    http::{HttpUp, HttpUpConfig},
    process::ResolvedCommand,
};
use arc_swap::ArcSwap;
use serde_json::Value;

use super::{host::HostClient, transport::ChaosTransport};

/// Session dependencies with the standard floor and policy interceptors, no telemetry
/// and no approvals (tests; the CLI builds its own with `wrap`'s wiring).
pub fn default_deps(policy: Arc<PolicyStore>, lock: Arc<LockSnapshot>) -> SessionDeps {
    let sink = Arc::new(NullSink);
    let mut builder = Pipeline::builder().sink(sink.clone());
    for interceptor in floor::standard()
        .into_iter()
        .chain(ac_engine::policy::standard())
    {
        builder = builder.add(interceptor);
    }
    SessionDeps {
        pipeline: Arc::new(ArcSwap::from_pointee(builder.build())),
        sink,
        store_ctl: Arc::new(NullStore),
        catalog: CatalogHandle::default(),
        holds: None,
        lock,
        policy,
        mocks: Default::default(),
    }
}

/// What to start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BenchTarget {
    /// A stdio command (every fault applies).
    Command(ResolvedCommand),
    /// A Streamable HTTP URL (the stdio faults are skipped).
    Url(String),
}

/// A running server under test.
#[derive(Debug)]
pub struct BenchServer {
    /// The host side.
    pub host: HostClient,
    /// The fault injector (`None` over HTTP).
    pub chaos: Option<ChaosTransport>,
    /// The handshake result.
    pub handshake: Value,
    /// `tools/list`.
    pub tools: Vec<Value>,
    session: SessionHandle,
}

impl BenchServer {
    /// Starts `target` behind the session (with `deps`: the suite's pipeline, policy and
    /// lock), then discovers or initializes and lists the tools.
    pub async fn start(
        target: &BenchTarget,
        name: &str,
        policy_mode: PolicyMode,
        deps: SessionDeps,
        timeout: Duration,
    ) -> Result<Self, String> {
        let mut cfg = SessionConfig::new(format!("bench-{name}"), name.to_owned());
        cfg.mode = "bench".into();
        cfg.origin = Origin::Bench;
        cfg.policy_mode = policy_mode;
        let (chaos, up) = match target {
            BenchTarget::Command(cmd) => {
                let (chaos, up) =
                    ChaosTransport::spawn(cmd.clone(), cfg.limits, cfg.seq.clone(), cfg.id.clone())
                        .map_err(|e| format!("cannot start {name}: {e}"))?;
                (Some(chaos), UpLink::Stdio(up))
            }
            BenchTarget::Url(url) => {
                let mut http = HttpUpConfig::new(url.clone());
                http.limits = cfg.limits;
                http.seq = cfg.seq.clone();
                let up = HttpUp::new(http, deps.catalog.clone())
                    .map_err(|e| format!("cannot reach {url}: {e}"))?;
                (None, UpLink::Http(up))
            }
        };
        let (down, inbox, out) = DownLink::channels();
        let session = Session::spawn(cfg, down, up, deps);
        let host = HostClient::spawn(inbox, out);
        let mut server = Self {
            host,
            chaos,
            handshake: Value::Null,
            tools: Vec::new(),
            session,
        };
        let ready = async {
            server.handshake = server.host.handshake(timeout).await?;
            server.tools = server.host.list_tools(timeout).await?;
            Ok::<_, String>(())
        }
        .await;
        match ready {
            Ok(()) => Ok(server),
            Err(error) => {
                server.stop().await;
                Err(error)
            }
        }
    }

    /// The tool's `inputSchema` / `outputSchema`.
    pub fn tool(&self, name: &str) -> Option<&Value> {
        self.tools
            .iter()
            .find(|t| t.get("name").and_then(Value::as_str) == Some(name))
    }

    /// The `restart` fault: kills the server and starts a new one. Modern era only (a
    /// legacy server would need a new handshake the host never sends) and stdio only:
    /// returns `Ok(false)` and does nothing otherwise.
    pub async fn restart(&self) -> Result<bool, String> {
        match &self.chaos {
            Some(chaos) if self.host.modern() => chaos.restart().await.map(|()| true),
            _ => Ok(false),
        }
    }

    /// Whether the session (and so the server) is still running.
    pub fn alive(&self) -> bool {
        !self.host.ended()
    }

    /// Shuts the session and the server down.
    pub async fn stop(self) {
        self.session.shutdown().await;
        let _ = tokio::time::timeout(Duration::from_secs(10), self.session.join()).await;
        if let Some(chaos) = self.chaos {
            let _ = tokio::time::timeout(Duration::from_secs(10), chaos.join()).await;
        }
    }
}
