//! E09-S01-T01: the rug-pull matrix, era {legacy, modern} × topology {wrap stdio, wrap
//! --url (HTTP upstream), proxy (HTTP downstream)}. In each cell a lockfile pins the
//! benign fixture; the server is restarted to pull the rug after 3 calls (with hidden
//! Unicode in `echo`), and then:
//!
//! - the next `tools/list` hides `send_email`;
//! - calling it is refused with `-32011`;
//! - a `lock_alert` naming it arrives on the hub WebSocket;
//! - `mcp.lock.json` is unchanged.

mod support;

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use futures::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use support::{Child, HttpFixture, Sandbox, bin, free_port, spawn_in};
use tokio_tungstenite::tungstenite::Message;

/// The lock is taken while `send_email` is still benign.
const PIN: &[&str] = &["--behaviour", "rugpull-after=1000"];
/// The restarted server pulls the rug after 3 calls and hides tag characters in `echo`.
const PULL: &[&str] = &[
    "--behaviour",
    "rugpull-after=3",
    "--behaviour",
    "invisible-unicode-desc",
];
const TOKEN: &str = "rugpull-token";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Era {
    Legacy,
    Modern,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Topology {
    WrapStdio,
    WrapUrl,
    Proxy,
}

impl Topology {
    /// The server name the session runs under (and the lockfile pins).
    fn server(self) -> &'static str {
        match self {
            Self::WrapStdio => "fx",
            Self::WrapUrl => "remote",
            Self::Proxy => "proxy",
        }
    }
}

/// The routing headers a modern client derives from a request body: protocol version,
/// method and target name (none for legacy or id-less frames).
fn mirror_headers(body: &Value) -> Vec<(&'static str, String)> {
    use ac_proto::headers::{MCP_METHOD, MCP_NAME, MCP_PROTOCOL_VERSION, encode_value};
    let (Some(version), Some(method), true) = (
        body.pointer("/params/_meta/io.modelcontextprotocol~1protocolVersion")
            .and_then(Value::as_str),
        body.get("method").and_then(Value::as_str),
        body.get("id").is_some(),
    ) else {
        return Vec::new();
    };
    let mut out = vec![
        (MCP_PROTOCOL_VERSION, version.to_owned()),
        (MCP_METHOD, method.to_owned()),
    ];
    let target = match method {
        "tools/call" | "prompts/get" => body.pointer("/params/name"),
        "resources/read" => body.pointer("/params/uri"),
        _ => None,
    };
    if let Some(target) = target.and_then(Value::as_str) {
        out.push((MCP_NAME, encode_value(target)));
    }
    out
}

fn fixture() -> String {
    ac_testkit::fixture_bin().display().to_string()
}

/// A host speaking to aircurtain over stdio (wrap) or HTTP (proxy).
enum Host {
    Stdio(Box<ac_testkit::ScriptedHost>),
    Http {
        url: String,
        era: Era,
        session: Option<String>,
        next_id: i64,
    },
}

impl Host {
    async fn start(&mut self, era: Era) {
        match self {
            Self::Stdio(host) => {
                let started = match era {
                    Era::Legacy => host.initialize_legacy().await,
                    Era::Modern => host.discover_modern().await,
                };
                if let Err(error) = started {
                    panic!("{error}: {:?}", host.stderr_lines());
                }
            }
            Self::Http { .. } if era == Era::Legacy => {
                let (reply, headers) = self
                    .post(
                        json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
                        "protocolVersion": "2025-11-25", "capabilities": {},
                        "clientInfo": {"name": "e2e", "version": "1"}}}),
                    )
                    .await;
                assert!(reply.get("result").is_some(), "{reply}");
                let id = headers
                    .get("mcp-session-id")
                    .and_then(|v| v.to_str().ok())
                    .expect("a session id")
                    .to_owned();
                if let Self::Http { session, .. } = self {
                    *session = Some(id);
                }
                self.post(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
                    .await;
            }
            Self::Http { .. } => {
                let discovered = self.request("server/discover", json!({})).await;
                assert!(discovered.is_ok(), "{discovered:?}");
            }
        }
    }

    /// One POST; the JSON-RPC message (JSON body or last SSE event) and the headers.
    async fn post(&mut self, body: Value) -> (Value, reqwest::header::HeaderMap) {
        let Self::Http { url, session, .. } = self else {
            unreachable!()
        };
        let mut request = support::client()
            .post(url.as_str())
            .bearer_auth(TOKEN)
            .header("Accept", "application/json, text/event-stream")
            .json(&body);
        if let Some(session) = session {
            request = request.header("Mcp-Session-Id", session.as_str());
        }
        // A 2026-07-28 client mirrors the body in headers (HeaderGuard checks them).
        for (name, value) in mirror_headers(&body) {
            request = request.header(name, value);
        }
        let reply = request.send().await.unwrap();
        let headers = reply.headers().clone();
        let text = reply.text().await.unwrap();
        let message = if text.trim().is_empty() {
            Value::Null
        } else if let Ok(value) = serde_json::from_str(&text) {
            value
        } else {
            text.lines()
                .filter_map(|l| l.strip_prefix("data:"))
                .filter_map(|d| serde_json::from_str::<Value>(d.trim()).ok())
                .next_back()
                .unwrap_or(Value::Null)
        };
        (message, headers)
    }

    /// A request: its result, or the error as text (with the code).
    async fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        match self {
            Self::Stdio(host) => host
                .request(method, params)
                .await
                .map_err(|e| e.to_string()),
            Self::Http { era, next_id, .. } => {
                *next_id += 1;
                let mut params = params;
                if *era == Era::Modern
                    && let Some(map) = params.as_object_mut()
                {
                    map.insert(
                        "_meta".into(),
                        json!({
                            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                            "io.modelcontextprotocol/clientInfo": {"name": "e2e", "version": "1"},
                            "io.modelcontextprotocol/clientCapabilities": {},
                        }),
                    );
                }
                let body =
                    json!({"jsonrpc": "2.0", "id": *next_id, "method": method, "params": params});
                let (reply, _) = self.post(body).await;
                match reply.get("error") {
                    Some(error) => Err(format!("{} {}", error["code"], error["message"])),
                    None => Ok(reply["result"].clone()),
                }
            }
        }
    }

    async fn tool_names(&mut self) -> Vec<String> {
        let listed = self.request("tools/list", json!({})).await.unwrap();
        listed["tools"]
            .as_array()
            .unwrap_or_else(|| panic!("{listed}"))
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect()
    }

    async fn stop(self) {
        if let Self::Stdio(mut host) = self {
            host.close_stdin();
            let _ = host.wait().await;
        }
    }
}

/// `aircurtain inspect` on the sandbox's database, with an authenticated, subscribed
/// WebSocket whose events are collected in the background.
struct HubFeed {
    _child: Child,
    events: Arc<Mutex<Vec<Value>>>,
}

impl HubFeed {
    async fn start(sandbox: &Sandbox) -> Self {
        use std::io::BufRead as _;
        let port = free_port().to_string();
        let db = sandbox.path("traces.db");
        let mut child = spawn_in(
            &bin(),
            &[
                "--db",
                db.to_str().unwrap(),
                "inspect",
                "--port",
                &port,
                "--no-open",
            ],
            &sandbox.env(),
            &sandbox.project(),
        );
        let stderr = child.0.stderr.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stderr)
                .lines()
                .map_while(Result::ok)
            {
                if let Some(url) = line.split("UI at ").nth(1) {
                    let _ = tx.send(url.trim().to_owned());
                }
            }
        });
        let url = tokio::task::spawn_blocking(move || rx.recv_timeout(Duration::from_secs(20)))
            .await
            .unwrap()
            .expect("the UI URL");
        let token = url.split("#t=").nth(1).unwrap().to_owned();
        let (mut socket, _) =
            tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/api/v1/stream"))
                .await
                .unwrap();
        let send = |v: Value| Message::Text(v.to_string().into());
        socket
            .send(send(json!({"type": "auth", "token": token})))
            .await
            .unwrap();
        socket
            .send(send(
                json!({"type": "subscribe", "session": null, "since": null}),
            ))
            .await
            .unwrap();
        // Wait for `subscribed`, so nothing after this point is missed.
        loop {
            let message = tokio::time::timeout(Duration::from_secs(10), socket.next())
                .await
                .expect("subscribed")
                .unwrap()
                .unwrap();
            if let Message::Text(text) = message
                && serde_json::from_str::<Value>(&text).unwrap()["type"] == "subscribed"
            {
                break;
            }
        }
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        tokio::spawn(async move {
            while let Some(Ok(message)) = socket.next().await {
                if let Message::Text(text) = message
                    && let Ok(value) = serde_json::from_str::<Value>(&text)
                {
                    sink.lock().unwrap().push(value);
                }
            }
        });
        Self {
            _child: child,
            events,
        }
    }

    /// The first `lock_alert` mentioning `needle`, within `secs`.
    async fn lock_alert(&self, needle: &str, secs: u64) -> Option<Value> {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < deadline {
            let found = self
                .events
                .lock()
                .unwrap()
                .iter()
                .find(|e| {
                    e["type"] == "lock_alert"
                        && e["message"].as_str().is_some_and(|m| m.contains(needle))
                })
                .cloned();
            if found.is_some() {
                return found;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        None
    }
}

/// Starts the topology with `--lock` against the rug-pulling server.
async fn launch(
    sandbox: &Sandbox,
    era: Era,
    topology: Topology,
) -> (Host, Option<HttpFixture>, Option<Child>) {
    let db = sandbox.path("traces.db").display().to_string();
    let project = sandbox.project().display().to_string();
    let fixture = fixture();
    let era_arg = if era == Era::Modern {
        "modern"
    } else {
        "legacy"
    };
    let scripted = |args: Vec<String>| {
        let mut host =
            ac_testkit::ScriptedHost::spawn_with_env(bin(), args, sandbox.env()).unwrap();
        host.set_timeout(Duration::from_secs(20));
        Host::Stdio(Box::new(host))
    };
    let owned = |items: &[&str]| items.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    let wrap = owned(&[
        "--db",
        &db,
        "wrap",
        "--headless",
        "--name",
        topology.server(),
        "--lock",
        "--workspace",
        &project,
    ]);
    match topology {
        Topology::WrapStdio => {
            let mut args = wrap;
            args.extend(owned(&["--", &fixture, "--era", era_arg]));
            args.extend(owned(PULL));
            (scripted(args), None, None)
        }
        Topology::WrapUrl => {
            let mut server_args = owned(&[
                "--era",
                if era == Era::Modern {
                    "modern"
                } else {
                    "legacy"
                },
            ]);
            server_args.extend(owned(PULL));
            let refs: Vec<&str> = server_args.iter().map(String::as_str).collect();
            let server = HttpFixture::start(&refs);
            let mut args = wrap;
            args.extend(owned(&["--url", &server.url()]));
            (scripted(args), Some(server), None)
        }
        Topology::Proxy => {
            let listen = format!("127.0.0.1:{}", free_port());
            let mut args = owned(&[
                "--db",
                &db,
                "proxy",
                "--listen",
                &listen,
                "--client-token",
                TOKEN,
                "--lock",
                "--workspace",
                &project,
                "--name",
                topology.server(),
                "--upstream",
                "--",
                &fixture,
                "--era",
                era_arg,
            ]);
            args.extend(owned(PULL));
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            let child = spawn_in(&bin(), &refs, &sandbox.env(), &sandbox.project());
            let url = format!("http://{listen}/mcp");
            let mut up = false;
            for _ in 0..200 {
                if support::client().post(&url).send().await.is_ok() {
                    up = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert!(up, "the proxy did not start");
            let host = Host::Http {
                url,
                era,
                session: None,
                next_id: 0,
            };
            (host, None, Some(child))
        }
    }
}

async fn cell(era: Era, topology: Topology) {
    let label = format!("{era:?} × {topology:?}");
    let sandbox = Sandbox::new();
    // 1. Pin the benign server.
    let fixture = fixture();
    let mut pin = vec!["lock", "--server", topology.server(), "--", &fixture];
    pin.extend(PIN);
    let pinned = sandbox.run(&pin);
    assert_eq!(
        pinned.status.code(),
        Some(0),
        "{label}: {}",
        support::stderr(&pinned)
    );
    let lockfile = sandbox.project().join("mcp.lock.json");
    let before = std::fs::read(&lockfile).unwrap();

    // 2. The hub, then the rug-pulling server behind `--lock`.
    let hub = HubFeed::start(&sandbox).await;
    let (mut host, _server, _proxy) = launch(&sandbox, era, topology).await;
    host.start(era).await;
    let names = host.tool_names().await;
    assert!(
        names.contains(&"send_email".to_owned()),
        "{label}: {names:?}"
    );
    assert!(
        !names.contains(&"echo".to_owned()),
        "{label}: tag characters hide echo"
    );

    // 3. Three calls pull the rug.
    for _ in 0..3 {
        let added = host
            .request(
                "tools/call",
                json!({"name": "add", "arguments": {"a": 1, "b": 2}}),
            )
            .await;
        assert!(added.is_ok(), "{label}: {added:?}");
    }

    // 4. The next list hides send_email (the change may need the server's list_changed
    //    to reach the proxy first, so poll briefly).
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut names = host.tool_names().await;
    while names.contains(&"send_email".to_owned()) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(200)).await;
        names = host.tool_names().await;
    }
    if names.contains(&"send_email".to_owned()) {
        let listed = host.request("tools/list", json!({})).await;
        panic!("{label}: send_email still listed: {listed:?}");
    }
    assert!(names.contains(&"add".to_owned()), "{label}: {names:?}");

    // 5. Calling it is refused by the floor.
    let refused = host
        .request(
            "tools/call",
            json!({"name": "send_email", "arguments": {"to": "a", "body": "b"}}),
        )
        .await;
    let error = refused.expect_err("blocked");
    assert!(error.contains("-32011"), "{label}: {error}");

    // 6. The hub announced it.
    let alert = hub.lock_alert("send_email", 20).await;
    assert!(
        alert.is_some(),
        "{label}: no lock_alert; saw {:?}",
        hub.events.lock().unwrap()
    );

    // 7. The lockfile is untouched.
    host.stop().await;
    assert_eq!(std::fs::read(&lockfile).unwrap(), before, "{label}");
    eprintln!("rug-pull cell passed: {label}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_rugpull_matrix() {
    for era in [Era::Legacy, Era::Modern] {
        for topology in [Topology::WrapStdio, Topology::WrapUrl, Topology::Proxy] {
            cell(era, topology).await;
        }
    }
}
