//! A session wired to the fixture, with the host side as channels.
#![allow(dead_code)]

use std::{
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use std::sync::Mutex;

use ac_engine::{
    FrameCtx, Hold, HoldReason, Hook, Interceptor, Interest, Pipeline, Resolution, Stage,
    StoreControl, VecSink, VecStore, Verdict, catalog::CatalogHandle, floor,
};
use ac_proto::{Direction, Frame, FrameMeta, Limits, Transport};
use ac_proto::{Method, event::ClientRequest};
use ac_proxy::{
    DownLink, Session, SessionConfig, SessionDeps, SessionHandle, UpLink,
    http::{HttpUp, HttpUpConfig},
    process::{ResolvedCommand, ServerLog, Via},
    stdio::{Inbound, SeqCounter, StdioUp},
};
use ac_testkit::fixture_bin;
use arc_swap::ArcSwap;
use bytes::Bytes;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::sync::oneshot;

pub mod down;

pub const TIMEOUT: Duration = Duration::from_secs(15);
pub const META_VERSION: &str = "io.modelcontextprotocol/protocolVersion";

pub fn fixture(args: &[&str]) -> ResolvedCommand {
    ResolvedCommand {
        program: fixture_bin(),
        args: args.iter().map(Into::into).collect(),
        env: Vec::new(),
        cwd: None,
        via: Via::Native,
    }
}

#[derive(Default)]
pub struct Options {
    pub args: Vec<String>,
    pub extra: Vec<Arc<dyn Interceptor>>,
    pub restart: bool,
    /// Serve the fixture over Streamable HTTP (`HttpUp`) instead of stdio.
    pub http: bool,
    /// The lockfile the floor verifies against.
    pub lock: Option<ac_engine::lock::LockSnapshot>,
    /// Where the lock verifier reports.
    pub lock_events: Option<Arc<dyn ac_engine::floor::LockEvents>>,
    /// The policy (dev without one).
    pub policy: Option<Arc<ac_engine::policy::PolicyStore>>,
    /// The held-request keep-alive interval (default 10 s).
    pub hold_progress: Option<Duration>,
    /// `--upstream-timeout`.
    pub upstream_timeout: Option<Duration>,
}

/// `ac-fixture --transport http` as a child process; killed on drop.
pub struct HttpFixture {
    child: std::process::Child,
    stdin: Option<std::process::ChildStdin>,
    pub port: u16,
}

impl HttpFixture {
    /// Starts it; its stderr lines go to `logs`.
    #[allow(
        clippy::disallowed_methods,
        reason = "the test starts the fixture server directly"
    )]
    pub fn start(args: &[&str], session: Arc<str>, logs: mpsc::Sender<ServerLog>) -> Self {
        use std::io::BufRead as _;
        let mut child = std::process::Command::new(fixture_bin())
            .args(["--transport", "http"])
            .args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let stderr = child.stderr.take().unwrap();
        let (port_tx, port_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stderr)
                .lines()
                .map_while(Result::ok)
            {
                if let Some(port) = line.strip_prefix("LISTENING=") {
                    let _ = port_tx.send(port.parse::<u16>().unwrap());
                }
                let log = ServerLog {
                    session: session.clone(),
                    ts_us: 0,
                    line,
                };
                if logs.blocking_send(log).is_err() {
                    break;
                }
            }
        });
        let port = port_rx
            .recv_timeout(TIMEOUT)
            .expect("the HTTP fixture did not start");
        let stdin = child.stdin.take();
        Self { child, stdin, port }
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/mcp", self.port)
    }
}

impl Drop for HttpFixture {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub struct Harness {
    pub inbox: mpsc::Sender<Inbound>,
    pub out: mpsc::Receiver<Bytes>,
    pub handle: SessionHandle,
    pub sink: Arc<VecSink>,
    pub store: Arc<VecStore>,
    pub logs: mpsc::Receiver<ServerLog>,
    pub seq: SeqCounter,
    pub modern_meta: Option<Value>,
    /// Frames received while waiting for something else.
    pub buffered: Vec<Value>,
    pub pipeline: Arc<ArcSwap<Pipeline>>,
    pub catalog: CatalogHandle,
    pub command: ResolvedCommand,
    pub http: Option<HttpFixture>,
    pub policy: Arc<ac_engine::policy::PolicyStore>,
    pub lock: Arc<ac_engine::lock::LockSnapshot>,
}

impl Harness {
    pub fn start(args: &[&str]) -> Self {
        Self::with(Options {
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            ..Options::default()
        })
    }

    /// A session bridged to the fixture over Streamable HTTP.
    pub fn http(args: &[&str]) -> Self {
        Self::with(Options {
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            http: true,
            ..Options::default()
        })
    }

    pub fn with(options: Options) -> Self {
        let args: Vec<&str> = options.args.iter().map(String::as_str).collect();
        let cmd = fixture(&args);
        let seq = SeqCounter::default();
        let (logs_tx, logs) = mpsc::channel(1024);
        let mut cfg = SessionConfig::new(ulid::Ulid::new().to_string(), "fixture");
        cfg.seq = seq.clone();
        cfg.restart = options.restart;
        cfg.command = Some(cmd.clone());
        cfg.logs = Some(logs_tx.clone());
        cfg.grace = Duration::from_secs(2);
        if let Some(every) = options.hold_progress {
            cfg.hold_progress = every;
        }
        cfg.upstream_timeout = options.upstream_timeout;
        let catalog = CatalogHandle::default();
        let (up, http) = if options.http {
            cfg.command = None;
            cfg.mode = "bridge".into();
            let fixture = HttpFixture::start(&args, cfg.id.clone(), logs_tx);
            let mut http_cfg = HttpUpConfig::new(fixture.url());
            http_cfg.seq = seq.clone();
            let up = HttpUp::new(http_cfg, catalog.clone()).unwrap();
            (UpLink::Http(up), Some(fixture))
        } else {
            let up = StdioUp::spawn(
                &cmd,
                &Limits::default(),
                seq.clone(),
                cfg.id.clone(),
                Some(logs_tx),
            )
            .unwrap();
            (UpLink::Stdio(up), None)
        };
        let (down, inbox, out) = DownLink::channels();
        let sink = Arc::new(VecSink::new());
        let store = Arc::new(VecStore::new());
        let mut builder = Pipeline::builder().sink(sink.clone());
        let verifier = floor::LockVerifier::new(
            floor::OnMismatch::HideItem,
            options
                .lock_events
                .clone()
                .unwrap_or_else(|| Arc::new(floor::NoLockEvents)),
        );
        for interceptor in floor::standard_with(Arc::new(verifier), floor::EgressPolicy::default())
            .into_iter()
            .chain(options.extra)
        {
            builder = builder.add(interceptor);
        }
        let pipeline = Arc::new(ArcSwap::from_pointee(builder.build()));
        let deps = SessionDeps {
            pipeline: pipeline.clone(),
            sink: sink.clone(),
            store_ctl: store.clone() as Arc<dyn StoreControl>,
            catalog: catalog.clone(),
            holds: None,
            lock: Arc::new(options.lock.clone().unwrap_or_default()),
            policy: options
                .policy
                .clone()
                .unwrap_or_else(ac_engine::policy::PolicyStore::dev),
            mocks: Default::default(),
        };
        let policy = deps.policy.clone();
        let lock = deps.lock.clone();
        let handle = Session::spawn(cfg, down, up, deps);
        Self {
            inbox,
            out,
            handle,
            sink,
            store,
            logs,
            seq,
            modern_meta: None,
            buffered: Vec::new(),
            pipeline,
            catalog,
            command: cmd,
            http,
            policy,
            lock,
        }
    }

    /// What a sandbox replay of this session needs.
    pub fn sandbox(&self) -> ac_proxy::replay::SandboxSpec {
        ac_proxy::replay::SandboxSpec {
            command: self.command.clone(),
            pipeline: self.pipeline.clone(),
            catalog: self.catalog.clone(),
            limits: Limits::default(),
            name: Arc::from("fixture"),
            session_id: self.handle.id().clone(),
            policy_mode: ac_engine::PolicyMode::Dev,
            policy: self.policy.clone(),
            lock: self.lock.clone(),
        }
    }

    pub async fn send_value(&self, value: Value) {
        let raw = Bytes::from(serde_json::to_vec(&value).unwrap());
        self.send_raw(raw).await;
    }

    pub async fn send_raw(&self, raw: Bytes) {
        let meta = FrameMeta::new(self.seq.fetch_add(1, Ordering::Relaxed), Transport::Stdio);
        let frame = Frame::decode(raw, Direction::HostToServer, meta, &Limits::default()).unwrap();
        self.inbox.send(Inbound::Frame(frame)).await.unwrap();
    }

    /// Sends a request (with the modern `_meta` once discovered).
    pub async fn send_request(&self, id: Value, method: &str, mut params: Value) {
        if let Some(meta) = &self.modern_meta
            && let Some(object) = params.as_object_mut()
        {
            object.insert("_meta".into(), meta.clone());
        }
        self.send_value(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await;
    }

    pub async fn notify(&self, method: &str, params: Value) {
        self.send_value(json!({"jsonrpc":"2.0","method":method,"params":params}))
            .await;
    }

    pub async fn recv_raw(&mut self) -> Bytes {
        tokio::time::timeout(TIMEOUT, self.out.recv())
            .await
            .expect("timed out waiting for the host output")
            .expect("output closed")
    }

    pub async fn recv(&mut self) -> Value {
        serde_json::from_slice(&self.recv_raw().await).unwrap()
    }

    /// Waits for the response with `id`, buffering anything else.
    pub async fn response(&mut self, id: &Value) -> Value {
        if let Some(at) = self
            .buffered
            .iter()
            .position(|f| f.get("id") == Some(id) && f.get("method").is_none())
        {
            return self.buffered.remove(at);
        }
        loop {
            let frame = self.recv().await;
            if frame.get("id") == Some(id) && frame.get("method").is_none() {
                return frame;
            }
            self.buffered.push(frame);
        }
    }

    pub async fn request(&mut self, id: Value, method: &str, params: Value) -> Value {
        self.send_request(id.clone(), method, params).await;
        self.response(&id).await
    }

    pub async fn initialize_legacy(&mut self) -> Value {
        let result = self
            .request(json!(0), "initialize", json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"0"}}))
            .await;
        self.notify("notifications/initialized", json!({})).await;
        result
    }

    pub async fn discover_modern(&mut self) -> Value {
        self.modern_meta = Some(json!({
            META_VERSION: "2026-07-28",
            "io.modelcontextprotocol/clientInfo": {"name":"t","version":"0"},
            "io.modelcontextprotocol/clientCapabilities": {"sampling": {}},
        }));
        self.request(json!(0), "server/discover", json!({})).await
    }

    /// Waits for a stderr line from the fixture containing `needle`.
    pub async fn log_line(&mut self, needle: &str) -> String {
        tokio::time::timeout(TIMEOUT, async {
            loop {
                let log = self.logs.recv().await.expect("log channel closed");
                if log.line.contains(needle) {
                    return log.line;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no stderr line containing {needle:?}"))
    }

    /// Nothing arrives on the host side within `wait`.
    pub async fn assert_silent(&mut self, wait: Duration) {
        if let Ok(Some(frame)) = tokio::time::timeout(wait, self.out.recv()).await {
            panic!(
                "unexpected frame to the host: {}",
                String::from_utf8_lossy(&frame)
            );
        }
    }
}

pub fn call(name: &str, args: Value) -> Value {
    json!({"name": name, "arguments": args})
}

pub fn text_of(response: &Value) -> &str {
    response["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
}

/// Holds `tools/call slow` until released (after `delay`, or never when `None`).
pub struct HoldSlow {
    delay: Option<Duration>,
    pending: Mutex<Vec<oneshot::Sender<Resolution>>>,
    approval: bool,
}

impl HoldSlow {
    pub fn new(delay: Option<Duration>) -> Arc<Self> {
        Arc::new(Self {
            delay,
            pending: Mutex::new(Vec::new()),
            approval: false,
        })
    }

    /// Holds as an approval would (`HoldReason::Approval`).
    pub fn approval(delay: Option<Duration>) -> Arc<Self> {
        Arc::new(Self {
            delay,
            pending: Mutex::new(Vec::new()),
            approval: true,
        })
    }
}

impl Interceptor for HoldSlow {
    fn name(&self) -> &'static str {
        "hold_slow"
    }
    fn stage(&self) -> Stage {
        Stage::Policy
    }
    fn interest(&self) -> Interest {
        Interest::hooks(Hook::ClientRequest).methods([Method::ToolsCall])
    }
    fn on_client_request(&self, _cx: &mut FrameCtx, ev: &ClientRequest<'_>) -> Verdict {
        if ev
            .params
            .and_then(|p| p.get("name"))
            .and_then(Value::as_str)
            != Some("slow")
        {
            return Verdict::Allow;
        }
        let (hold, tx) = Hold::new(
            Duration::from_secs(30),
            Verdict::deny(-32010, "hold_slow", "timed out"),
            if self.approval {
                HoldReason::Approval {
                    rule: "test".into(),
                }
            } else {
                HoldReason::Async("test".into())
            },
        );
        match self.delay {
            Some(delay) => {
                tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    let _ = tx.send(Verdict::Allow.into());
                });
            }
            None => self.pending.lock().unwrap().push(tx),
        }
        Verdict::Hold(hold)
    }
}
