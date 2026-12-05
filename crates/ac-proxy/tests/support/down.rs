//! `HttpDown` in front of the fixture, and a raw HTTP client (Host overrides, dropped
//! connections).

use std::{collections::HashMap, net::SocketAddr, sync::Arc, time::Duration};

use ac_engine::{Pipeline, StoreControl, VecSink, VecStore, catalog::CatalogHandle, floor};
use ac_proto::Limits;
use ac_proxy::{
    Session, SessionConfig, SessionDeps, UpLink,
    http::{HttpDownConfig, HttpUp, HttpUpConfig, SessionFactory, down},
    process::ServerLog,
    stdio::StdioUp,
};
use arc_swap::ArcSwap;
use serde_json::Value;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::mpsc,
};

use super::{HttpFixture, TIMEOUT, fixture};

pub enum Upstream<'a> {
    Stdio(&'a [&'a str]),
    Http(&'a [&'a str]),
}

pub struct Down {
    pub addr: SocketAddr,
    pub logs: mpsc::Receiver<ServerLog>,
    _fixture: Option<HttpFixture>,
}

pub async fn start(upstream: Upstream<'_>) -> Down {
    start_with(upstream, |_| {}).await
}

/// [`start`] with the config adjusted first.
pub async fn start_with(upstream: Upstream<'_>, tweak: impl FnOnce(&mut HttpDownConfig)) -> Down {
    start_inner(upstream, tweak, None).await
}

/// [`start`] enforcing `policy_yaml` (the policy interceptors run after the floor).
pub async fn start_policy(upstream: Upstream<'_>, policy_yaml: &str) -> Down {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mcp-policy.yaml");
    std::fs::write(&path, policy_yaml).unwrap();
    let loader = ac_engine::policy::store::PolicyLoader {
        path,
        workspace: dir.path().to_path_buf(),
        ctx_overrides: Default::default(),
        locked: false,
    };
    let compiled = loader.load().unwrap_or_else(|e| panic!("{e}"));
    let store = ac_engine::policy::PolicyStore::fixed(compiled);
    start_inner(upstream, |_| {}, Some(store)).await
}

async fn start_inner(
    upstream: Upstream<'_>,
    tweak: impl FnOnce(&mut HttpDownConfig),
    policy: Option<Arc<ac_engine::policy::PolicyStore>>,
) -> Down {
    let (logs_tx, logs) = mpsc::channel(1024);
    let (factory, fixture, http): (SessionFactory, _, _) = match upstream {
        Upstream::Stdio(args) => {
            let cmd = fixture(args);
            let logs_tx = logs_tx.clone();
            let policy = policy.clone();
            let factory: SessionFactory = Arc::new(move |down, seq, _auth| {
                let mut cfg = SessionConfig::new(ulid::Ulid::new().to_string(), "fixture");
                cfg.mode = "proxy".into();
                cfg.seq = seq.clone();
                cfg.grace = Duration::from_secs(2);
                let up = StdioUp::spawn(
                    &cmd,
                    &Limits::default(),
                    seq,
                    cfg.id.clone(),
                    Some(logs_tx.clone()),
                )
                .map_err(|e| e.to_string())?;
                Ok(Session::spawn(
                    cfg,
                    down,
                    UpLink::Stdio(up),
                    deps(CatalogHandle::default(), policy.clone()),
                ))
            });
            (factory, None, false)
        }
        Upstream::Http(args) => {
            let fixture = HttpFixture::start(args, Arc::from("fixture"), logs_tx.clone());
            let url = fixture.url();
            let policy = policy.clone();
            let factory: SessionFactory = Arc::new(move |down, seq, auth| {
                let mut cfg = SessionConfig::new(ulid::Ulid::new().to_string(), "fixture");
                cfg.mode = "proxy".into();
                cfg.seq = seq.clone();
                let catalog = CatalogHandle::default();
                let mut http_cfg = HttpUpConfig::new(url.clone());
                http_cfg.seq = seq;
                http_cfg.auth = auth.map(ac_proxy::http::UpAuth::Forwarded);
                let up = HttpUp::new(http_cfg, catalog.clone()).map_err(|e| e.to_string())?;
                Ok(Session::spawn(
                    cfg,
                    down,
                    UpLink::Http(up),
                    deps(catalog, policy.clone()),
                ))
            });
            (factory, Some(fixture), true)
        }
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut cfg = HttpDownConfig::for_listen(addr, &[], http);
    cfg.keepalive = Duration::from_millis(100);
    cfg.limits.max_frame_bytes = 1 << 20;
    tweak(&mut cfg);
    // An empty `--forward-auth` upstream stands for the fixture's URL.
    if let (Some(forward), Some(fixture)) = (cfg.forward_auth.as_mut(), &fixture)
        && forward.upstream.is_empty()
    {
        forward.upstream = fixture.url();
    }
    let router = down::router(cfg, factory);
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    Down {
        addr,
        logs,
        _fixture: fixture,
    }
}

fn deps(
    catalog: CatalogHandle,
    policy: Option<Arc<ac_engine::policy::PolicyStore>>,
) -> SessionDeps {
    let sink = Arc::new(VecSink::new());
    let mut builder = Pipeline::builder().sink(sink.clone());
    let enforced = policy.is_some();
    for interceptor in floor::standard().into_iter().chain(
        enforced
            .then(ac_engine::policy::standard)
            .into_iter()
            .flatten(),
    ) {
        builder = builder.add(interceptor);
    }
    SessionDeps {
        pipeline: Arc::new(ArcSwap::from_pointee(builder.build())),
        sink,
        store_ctl: Arc::new(VecStore::new()) as Arc<dyn StoreControl>,
        catalog,
        holds: None,
        lock: Default::default(),
        policy: policy.unwrap_or_else(ac_engine::policy::PolicyStore::dev),
        mocks: Default::default(),
    }
}

impl Down {
    /// Waits for a fixture stderr line containing `needle`.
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

    /// No fixture stderr line containing `needle` within `wait`.
    pub async fn no_log_line(&mut self, needle: &str, wait: Duration) {
        let found = tokio::time::timeout(wait, async {
            loop {
                match self.logs.recv().await {
                    Some(log) if log.line.contains(needle) => return log.line,
                    Some(_) => {}
                    None => std::future::pending::<()>().await,
                }
            }
        })
        .await;
        assert!(found.is_err(), "unexpected stderr line: {found:?}");
    }

    pub fn host(&self) -> String {
        format!("127.0.0.1:{}", self.addr.port())
    }
}

pub struct Reply {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: String,
}

impl Reply {
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|e| panic!("{e}: {}", self.body))
    }

    pub fn events(&self) -> Vec<Value> {
        self.body
            .lines()
            .filter_map(|l| l.strip_prefix("data: "))
            .map(|d| serde_json::from_str(d).unwrap())
            .collect()
    }

    /// The final JSON-RPC message: the JSON body, or the last SSE event.
    pub fn message(&self) -> Value {
        if self
            .headers
            .get("content-type")
            .is_some_and(|c| c.starts_with("text/event-stream"))
        {
            return self.events().pop().unwrap_or(Value::Null);
        }
        self.json()
    }
}

/// The request text. `headers` may override `Host` and `Content-Type`.
pub fn request_text(
    down: &Down,
    method: &str,
    headers: &[(&str, &str)],
    body: Option<&Value>,
) -> String {
    let body = body.map(Value::to_string).unwrap_or_default();
    let has = |name: &str| headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(name));
    let mut text = format!(
        "{method} /mcp HTTP/1.1\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    if !has("Host") {
        text.push_str(&format!("Host: {}\r\n", down.host()));
    }
    if !has("Content-Type") && method == "POST" {
        text.push_str(
            "Content-Type: application/json\r\nAccept: application/json, text/event-stream\r\n",
        );
    }
    for (name, value) in headers {
        text.push_str(&format!("{name}: {value}\r\n"));
    }
    // A 2026-07-28 client sends the routing headers with every modern request
    // (HeaderGuard requires them); tests that probe them pass their own Mcp-Method.
    if method == "POST" && !has("Mcp-Method") {
        for (name, value) in mirror_headers(&body) {
            text.push_str(&format!("{name}: {value}\r\n"));
        }
    }
    text.push_str("\r\n");
    text.push_str(&body);
    text
}

/// The headers a modern client derives from a request body: protocol version, method,
/// name, and the fixture's one mirrored parameter (`locate`'s `region`).
pub fn mirror_headers(body: &str) -> Vec<(String, String)> {
    use ac_proto::headers::{MCP_METHOD, MCP_NAME, MCP_PROTOCOL_VERSION, encode_value};
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    let (Some(version), Some(method), true) = (
        value
            .pointer("/params/_meta/io.modelcontextprotocol~1protocolVersion")
            .and_then(Value::as_str),
        value.get("method").and_then(Value::as_str),
        value.get("id").is_some(),
    ) else {
        return Vec::new();
    };
    let mut out = vec![
        (MCP_PROTOCOL_VERSION.to_owned(), version.to_owned()),
        (MCP_METHOD.to_owned(), method.to_owned()),
    ];
    let target = match method {
        "tools/call" | "prompts/get" => value.pointer("/params/name"),
        "resources/read" => value.pointer("/params/uri"),
        _ => None,
    };
    if let Some(target) = target.and_then(Value::as_str) {
        out.push((MCP_NAME.to_owned(), encode_value(target)));
    }
    if method == "tools/call"
        && value.pointer("/params/name").and_then(Value::as_str) == Some("locate")
        && let Some(region) = value
            .pointer("/params/arguments/region")
            .and_then(Value::as_str)
    {
        out.push(("Mcp-Param-Region".to_owned(), encode_value(region)));
    }
    out
}

fn dechunk(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut rest = body;
    while let Some(end) = rest.windows(2).position(|w| w == b"\r\n") {
        let size =
            usize::from_str_radix(std::str::from_utf8(&rest[..end]).unwrap().trim(), 16).unwrap();
        if size == 0 {
            break;
        }
        out.extend_from_slice(&rest[end + 2..end + 2 + size]);
        rest = &rest[end + 2 + size + 2..];
    }
    out
}

fn parse(raw: &[u8]) -> Reply {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("no header end");
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let mut lines = head.lines();
    let status = lines
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers: HashMap<String, String> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    let mut body = raw[split + 4..].to_vec();
    if headers
        .get("transfer-encoding")
        .is_some_and(|t| t.contains("chunked"))
    {
        body = dechunk(&body);
    }
    Reply {
        status,
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    }
}

/// One request, read to the end.
pub async fn send(
    down: &Down,
    method: &str,
    headers: &[(&str, &str)],
    body: Option<&Value>,
) -> Reply {
    let mut stream = TcpStream::connect(down.addr).await.unwrap();
    stream
        .write_all(request_text(down, method, headers, body).as_bytes())
        .await
        .unwrap();
    let mut raw = Vec::new();
    tokio::time::timeout(TIMEOUT, stream.read_to_end(&mut raw))
        .await
        .unwrap()
        .unwrap();
    parse(&raw)
}

/// Sends a request and returns the open connection once the status line has arrived.
pub async fn open(
    down: &Down,
    method: &str,
    headers: &[(&str, &str)],
    body: Option<&Value>,
) -> (TcpStream, String) {
    let mut stream = TcpStream::connect(down.addr).await.unwrap();
    stream
        .write_all(request_text(down, method, headers, body).as_bytes())
        .await
        .unwrap();
    let mut buffer = vec![0u8; 4096];
    let n = tokio::time::timeout(TIMEOUT, stream.read(&mut buffer))
        .await
        .unwrap()
        .unwrap();
    (stream, String::from_utf8_lossy(&buffer[..n]).into_owned())
}

/// Reads from an open stream until `needle` appears.
pub async fn read_until(stream: &mut TcpStream, needle: &str) -> String {
    let mut seen = Vec::new();
    let mut buffer = [0u8; 4096];
    tokio::time::timeout(TIMEOUT, async {
        while !String::from_utf8_lossy(&seen).contains(needle) {
            let n = stream.read(&mut buffer).await.unwrap();
            assert!(
                n > 0,
                "stream closed before {needle:?}: {}",
                String::from_utf8_lossy(&seen)
            );
            seen.extend_from_slice(&buffer[..n]);
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {needle:?} in {}", String::from_utf8_lossy(&seen)));
    String::from_utf8_lossy(&seen).into_owned()
}

pub const MODERN_META: &str = r#"{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"t","version":"0"},"io.modelcontextprotocol/clientCapabilities":{}}"#;

/// A modern request body.
pub fn modern(id: Value, method: &str, mut params: Value) -> Value {
    params["_meta"] = serde_json::from_str(MODERN_META).unwrap();
    serde_json::json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}

/// Initializes a legacy session; returns its id.
pub async fn initialize(down: &Down) -> String {
    let reply = send(
        down,
        "POST",
        &[],
        Some(&serde_json::json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"0"}}})),
    )
    .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(
        reply.message()["result"]["protocolVersion"],
        "2025-11-25",
        "{}",
        reply.body
    );
    let session = reply.headers["mcp-session-id"].clone();
    let initialized = send(
        down,
        "POST",
        &[("Mcp-Session-Id", &session)],
        Some(&serde_json::json!({"jsonrpc":"2.0","method":"notifications/initialized"})),
    )
    .await;
    assert_eq!(initialized.status, 202);
    session
}
