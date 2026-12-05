//! One-shot catalog fetches (plan §9.2 `ac lock`; reused by `lint`, `bench` and `audit`):
//! start a headless session with the real pipeline (dev mode, no lockfile), act as the
//! host (discover or initialize, then list every kind, page by page), and shut down.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use ac_engine::{
    NullSink, NullStore, PolicyMode,
    catalog::{CatalogHandle, ItemKind},
};
use ac_proto::{Direction, Frame, FrameMeta, Transport};
use ac_proxy::{
    DownLink, Session, SessionConfig, SessionDeps, UpLink,
    http::{HttpUp, HttpUpConfig},
    process::{CommandSpec, resolve},
    stdio::{Inbound, StdioUp},
};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::wiring::phase1_pipeline;

/// The modern protocol version the fetch speaks.
const MODERN_VERSION: &str = "2026-07-28";
/// How long one request may take (a cold `npx` start can be slow).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// A guard against servers that paginate forever.
const MAX_PAGES: usize = 1000;

/// What to fetch from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// A stdio command line (program first) with extra environment.
    Command {
        /// Program and arguments.
        argv: Vec<String>,
        /// Extra environment.
        env: Vec<(String, String)>,
    },
    /// A Streamable HTTP URL.
    Url(String),
}

/// A server's catalog as the host saw it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FetchedCatalog {
    /// `serverInfo`.
    pub server_info: Option<Value>,
    /// `instructions`.
    pub instructions: Option<String>,
    /// Every listed item, per kind, in list order.
    pub items: BTreeMap<ItemKind, Vec<Value>>,
}

/// The in-memory host side of the session.
struct Host {
    inbox: mpsc::Sender<Inbound>,
    out: mpsc::Receiver<bytes::Bytes>,
    next_id: i64,
    modern: bool,
}

impl Host {
    fn meta() -> Value {
        json!({
            "io.modelcontextprotocol/protocolVersion": MODERN_VERSION,
            "io.modelcontextprotocol/clientInfo": {"name": "aircurtain-oneshot", "version": env!("CARGO_PKG_VERSION")},
            "io.modelcontextprotocol/clientCapabilities": {},
        })
    }

    async fn send(&mut self, value: Value) -> Result<(), String> {
        let frame = Frame::from_value(
            value,
            Direction::HostToServer,
            FrameMeta::new(0, Transport::Stdio),
        );
        self.inbox
            .send(Inbound::Frame(frame))
            .await
            .map_err(|_| "the session ended".to_owned())
    }

    /// The next frame the session sends the host (each chunk is exactly one frame; the
    /// stdout writer adds the newline).
    async fn next_frame(&mut self) -> Result<Value, String> {
        match self.out.recv().await {
            Some(chunk) => serde_json::from_slice(&chunk)
                .map_err(|e| format!("bad frame from the session: {e}")),
            None => Err("the server closed the session".into()),
        }
    }

    /// Sends a request and waits for its response (skipping notifications and requests).
    async fn request(&mut self, method: &str, mut params: Value) -> Result<Value, String> {
        if self.modern
            && let Some(map) = params.as_object_mut()
        {
            map.insert("_meta".into(), Self::meta());
        }
        self.next_id += 1;
        let id = self.next_id;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await?;
        tokio::time::timeout(REQUEST_TIMEOUT, async {
            loop {
                let frame = self.next_frame().await?;
                if frame.get("method").is_none() && frame.get("id") == Some(&json!(id)) {
                    return Ok(frame);
                }
            }
        })
        .await
        .map_err(|_| format!("{method}: no answer within {} s", REQUEST_TIMEOUT.as_secs()))?
    }

    /// Discover (modern) or initialize (legacy); returns the result.
    async fn handshake(&mut self) -> Result<Value, String> {
        self.modern = true;
        let discover = self.request("server/discover", json!({})).await?;
        if let Some(result) = discover.get("result") {
            return Ok(result.clone());
        }
        self.modern = false;
        let init = self
            .request(
                "initialize",
                json!({
                    "protocolVersion": "2025-11-25",
                    "capabilities": {},
                    "clientInfo": {"name": "aircurtain-oneshot", "version": env!("CARGO_PKG_VERSION")},
                }),
            )
            .await?;
        let result = init.get("result").cloned().ok_or_else(|| {
            format!(
                "initialize failed: {}",
                init.get("error").unwrap_or(&Value::Null)
            )
        })?;
        self.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .await?;
        Ok(result)
    }

    /// Every item of `kind`, following `nextCursor`. A server without the method lists
    /// nothing.
    async fn list_all(&mut self, kind: ItemKind) -> Result<Vec<Value>, String> {
        let method = kind.list_method().to_string();
        let mut items = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let params = match &cursor {
                Some(cursor) => json!({"cursor": cursor}),
                None => json!({}),
            };
            let response = self.request(&method, params).await?;
            let Some(result) = response.get("result") else {
                let code = response.pointer("/error/code").and_then(Value::as_i64);
                if code == Some(-32601) {
                    return Ok(items);
                }
                return Err(format!(
                    "{method} failed: {}",
                    response.get("error").unwrap_or(&Value::Null)
                ));
            };
            if let Some(page) = result.get(kind.result_field()).and_then(Value::as_array) {
                items.extend(page.iter().cloned());
            }
            match result.get("nextCursor").and_then(Value::as_str) {
                Some(next) => cursor = Some(next.to_owned()),
                None => return Ok(items),
            }
        }
        Err(format!("{method}: more than {MAX_PAGES} pages"))
    }
}

/// Whether the handshake result advertises `kind` (missing capabilities: try anyway).
fn advertised(result: &Value, kind: ItemKind) -> bool {
    let Some(capabilities) = result.get("capabilities").and_then(Value::as_object) else {
        return true;
    };
    let key = match kind {
        ItemKind::Tool => "tools",
        ItemKind::Prompt => "prompts",
        ItemKind::Resource | ItemKind::ResourceTemplate => "resources",
    };
    capabilities.contains_key(key)
}

/// Fetches `name`'s catalog from `target`.
pub async fn fetch_catalog(name: &str, target: &Target) -> Result<FetchedCatalog, String> {
    let mut cfg = SessionConfig::new(ulid::Ulid::new().to_string(), name);
    cfg.mode = "oneshot".into();
    cfg.policy_mode = PolicyMode::Dev;
    let catalog = CatalogHandle::default();
    let deps = SessionDeps {
        pipeline: phase1_pipeline(
            Arc::new(NullSink),
            Arc::new(NullStore),
            &ac_engine::floor::FloorConfig::defaults(),
            &crate::wiring::Callouts::default(),
        ),
        sink: Arc::new(NullSink),
        store_ctl: Arc::new(NullStore),
        catalog: catalog.clone(),
        holds: None,
        lock: Arc::default(),
        policy: ac_engine::policy::PolicyStore::dev(),
        mocks: Default::default(),
    };
    let up = match target {
        Target::Command { argv, env } => {
            let (program, args) = argv.split_first().ok_or("an empty command")?;
            let spec = CommandSpec {
                program: program.clone(),
                args: args.to_vec(),
                env: env.clone(),
                cwd: None,
            };
            let path_env = std::env::var_os("PATH").unwrap_or_default();
            let cmd =
                resolve(&spec, &path_env).map_err(|e| format!("cannot start {program}: {e}"))?;
            let up = StdioUp::spawn(&cmd, &cfg.limits, cfg.seq.clone(), cfg.id.clone(), None)
                .map_err(|e| format!("cannot start {program}: {e}"))?;
            cfg.command = Some(cmd);
            UpLink::Stdio(up)
        }
        Target::Url(url) => {
            let mut http = HttpUpConfig::new(url.clone());
            http.limits = cfg.limits;
            http.seq = cfg.seq.clone();
            UpLink::Http(
                HttpUp::new(http, catalog).map_err(|e| format!("cannot reach {url}: {e}"))?,
            )
        }
    };
    let (down, inbox, out) = DownLink::channels();
    let session = Session::spawn(cfg, down, up, deps);
    let mut host = Host {
        inbox,
        out,
        next_id: 0,
        modern: false,
    };
    let fetched = async {
        let result = host.handshake().await?;
        let mut fetched = FetchedCatalog {
            server_info: result.get("serverInfo").cloned(),
            instructions: result
                .get("instructions")
                .and_then(Value::as_str)
                .map(str::to_owned),
            items: BTreeMap::new(),
        };
        for kind in ItemKind::ALL {
            let items = if advertised(&result, kind) {
                host.list_all(kind).await?
            } else {
                Vec::new()
            };
            fetched.items.insert(kind, items);
        }
        Ok::<_, String>(fetched)
    }
    .await;
    session.shutdown().await;
    drop(host);
    let _ = tokio::time::timeout(Duration::from_secs(10), session.join()).await;
    fetched
}
