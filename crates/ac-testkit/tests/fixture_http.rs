//! `ac-fixture --transport http`: legacy sessions, modern header checks, stream-close
//! cancellation, redirects.
#![allow(clippy::disallowed_methods)] // tests spawn the fixture directly

use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use serde_json::{Value, json};

struct Fixture {
    child: Child,
    stdin: Option<ChildStdin>,
    port: u16,
    stderr: mpsc::Receiver<String>,
    seen: Vec<String>,
}

impl Fixture {
    fn start(args: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_ac-fixture"))
            .args(["--transport", "http"])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stderr = child.stderr.take().unwrap();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                let _ = tx.send(line);
            }
        });
        let stdin = child.stdin.take();
        let mut fixture = Self {
            child,
            stdin,
            port: 0,
            stderr: rx,
            seen: Vec::new(),
        };
        let line = fixture.wait_for("LISTENING=");
        fixture.port = line.trim_start_matches("LISTENING=").parse().unwrap();
        fixture
    }

    /// The first stderr line (seen or new) starting with `prefix`.
    fn wait_for(&mut self, prefix: &str) -> String {
        if let Some(line) = self.seen.iter().find(|l| l.starts_with(prefix)) {
            return line.clone();
        }
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = self
                .stderr
                .recv_timeout(left)
                .unwrap_or_else(|_| panic!("no {prefix} on stderr; saw {:?}", self.seen));
            self.seen.push(line.clone());
            if line.starts_with(prefix) {
                return line;
            }
        }
    }

    /// Closes stdin and collects the remaining stderr.
    fn stop(mut self) -> Vec<String> {
        drop(self.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(15);
        while let Ok(line) = self
            .stderr
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            self.seen.push(line);
        }
        let _ = self.child.wait();
        std::mem::take(&mut self.seen)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

struct Reply {
    status: u16,
    headers: HashMap<String, String>,
    body: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|e| panic!("{e}: {}", self.body))
    }

    /// The JSON-RPC response, from a JSON body or the last SSE event.
    fn message(&self) -> Value {
        if self
            .headers
            .get("content-type")
            .is_some_and(|c| c.starts_with("text/event-stream"))
        {
            return self.events().pop().unwrap_or(Value::Null);
        }
        self.json()
    }

    /// The `data:` payloads of an SSE body, in order.
    fn events(&self) -> Vec<Value> {
        self.body
            .lines()
            .filter_map(|l| l.strip_prefix("data: "))
            .map(|d| serde_json::from_str(d).unwrap())
            .collect()
    }
}

fn request_text(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&Value>,
) -> String {
    let body = body.map(Value::to_string).unwrap_or_default();
    let mut text = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    if !body.is_empty() {
        text.push_str(
            "Content-Type: application/json\r\nAccept: application/json, text/event-stream\r\n",
        );
    }
    for (name, value) in headers {
        text.push_str(&format!("{name}: {value}\r\n"));
    }
    text.push_str("\r\n");
    text.push_str(&body);
    text
}

fn dechunk(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut rest = body;
    while let Some(end) = rest.windows(2).position(|w| {
        w == b"
"
    }) {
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

fn send(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&Value>,
) -> Reply {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    stream
        .write_all(request_text(port, method, path, headers, body).as_bytes())
        .unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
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

fn post(port: u16, headers: &[(&str, &str)], body: &Value) -> Reply {
    send(port, "POST", "/mcp", headers, Some(body))
}

fn initialize(port: u16) -> String {
    let reply = post(
        port,
        &[],
        &json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}),
    );
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(reply.message()["result"]["protocolVersion"], "2025-11-25");
    reply.headers["mcp-session-id"].clone()
}

#[test]
fn fixture_http_legacy_session_flow() {
    let mut fixture = Fixture::start(&["--era", "legacy", "--behaviour", "server-ping"]);
    let port = fixture.port;
    let session = initialize(port);
    let list = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"});
    assert_eq!(post(port, &[], &list).status, 400, "missing session id");
    assert_eq!(
        post(port, &[("Mcp-Session-Id", "nope")], &list).status,
        404,
        "unknown session id"
    );
    let sid = [
        ("Mcp-Session-Id", session.as_str()),
        ("MCP-Protocol-Version", "2025-11-25"),
    ];
    assert_eq!(
        post(
            port,
            &sid,
            &json!({"jsonrpc":"2.0","method":"notifications/initialized"})
        )
        .status,
        202
    );
    let tools = post(port, &sid, &list);
    assert_eq!(tools.status, 200);
    assert!(
        tools.json()["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "echo")
    );
    // GET opens the server stream; with server-ping its first event is a ping request.
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    stream
        .write_all(
            request_text(
                port,
                "GET",
                "/mcp",
                &[
                    ("Mcp-Session-Id", &session),
                    ("Accept", "text/event-stream"),
                ],
                None,
            )
            .as_bytes(),
        )
        .unwrap();
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    while !String::from_utf8_lossy(&buffer).contains("srv-ping-1") {
        let n = stream.read(&mut chunk).unwrap();
        assert!(n > 0, "the GET stream closed");
        buffer.extend_from_slice(&chunk[..n]);
    }
    let text = String::from_utf8_lossy(&buffer);
    assert!(text.starts_with("HTTP/1.1 200"), "{text}");
    assert!(
        text.to_ascii_lowercase()
            .contains("content-type: text/event-stream")
    );
    // The answer to the server's ping is accepted.
    assert_eq!(
        post(
            port,
            &sid,
            &json!({"jsonrpc":"2.0","id":"srv-ping-1","result":{}})
        )
        .status,
        202
    );
    fixture.wait_for("PONG=\"srv-ping-1\"");
    drop(stream);
    // DELETE ends the session.
    assert_eq!(send(port, "DELETE", "/mcp", &sid, None).status, 200);
    assert_eq!(post(port, &sid, &list).status, 404);
    fixture.wait_for(&format!("SESSION_DELETED={session}"));
}

#[test]
fn fixture_http_legacy_sse_replies_and_cancel() {
    let mut fixture = Fixture::start(&["--era", "legacy", "--behaviour", "sse-replies"]);
    let port = fixture.port;
    let session = initialize(port);
    let sid = [("Mcp-Session-Id", session.as_str())];
    let reply = post(
        port,
        &sid,
        &json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"echo","arguments":{"text":"hi"},"_meta":{"progressToken":"p1"}}}),
    );
    assert!(reply.headers["content-type"].starts_with("text/event-stream"));
    let events = reply.events();
    assert_eq!(events[0]["method"], "notifications/progress");
    assert_eq!(events[0]["params"]["progressToken"], "p1");
    assert_eq!(events[1]["result"]["content"][0]["text"], "hi");
    // notifications/cancelled aborts slow work.
    let slow = thread::spawn({
        let session = session.clone();
        move || {
            post(
                port,
                &[("Mcp-Session-Id", &session)],
                &json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"slow","arguments":{"ms":10000}}}),
            )
        }
    });
    thread::sleep(Duration::from_millis(300));
    let cancel = post(
        port,
        &sid,
        &json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":3}}),
    );
    assert_eq!(cancel.status, 202);
    fixture.wait_for("CANCELLED=3");
    let slow = slow.join().unwrap();
    assert!(
        slow.events().is_empty(),
        "no reply after a cancel: {}",
        slow.body
    );
}

fn modern(method: &str, name: Option<&str>) -> Vec<(String, String)> {
    let mut headers = vec![
        ("MCP-Protocol-Version".to_owned(), "2026-07-28".to_owned()),
        ("Mcp-Method".to_owned(), method.to_owned()),
    ];
    if let Some(name) = name {
        headers.push(("Mcp-Name".to_owned(), name.to_owned()));
    }
    headers
}

fn post_modern(port: u16, headers: &[(String, String)], body: &Value) -> Reply {
    let headers: Vec<(&str, &str)> = headers
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    post(port, &headers, body)
}

fn call(id: i64, tool: &str, arguments: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":tool,"arguments":arguments,"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}}})
}

#[test]
fn fixture_http_modern_header_validation() {
    let fixture = Fixture::start(&["--era", "modern"]);
    let port = fixture.port;
    let list = json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28"}}});
    let ok = post_modern(port, &modern("tools/list", None), &list);
    assert_eq!(ok.status, 200, "{}", ok.body);
    let tools = ok.json();
    let locate = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "locate")
        .unwrap()
        .clone();
    assert_eq!(
        locate["inputSchema"]["properties"]["region"]["x-mcp-header"],
        "Region"
    );
    let mismatch = |reply: Reply| {
        assert_eq!(reply.status, 400, "{}", reply.body);
        assert_eq!(reply.json()["error"]["code"], -32020);
    };
    mismatch(post_modern(port, &modern("tools/call", None), &list));
    mismatch(post_modern(
        port,
        &[("Mcp-Method".into(), "tools/list".into())],
        &list,
    ));
    let mut wrong_version = modern("tools/list", None);
    wrong_version[0].1 = "2025-11-25".into();
    mismatch(post_modern(port, &wrong_version, &list));
    // Mcp-Name: required for tools/call, plain or Base64-encoded.
    mismatch(post_modern(
        port,
        &modern("tools/call", None),
        &call(2, "echo", json!({"text":"x"})),
    ));
    mismatch(post_modern(
        port,
        &modern("tools/call", Some("add")),
        &call(2, "echo", json!({"text":"x"})),
    ));
    let echo = post_modern(
        port,
        &modern("tools/call", Some("=?base64?ZWNobw==?=")),
        &call(2, "echo", json!({"text":"x"})),
    );
    assert_eq!(echo.json()["result"]["content"][0]["text"], "x");
    // Mcp-Param-Region mirrors arguments.region.
    let mut headers = modern("tools/call", Some("locate"));
    mismatch(post_modern(
        port,
        &headers,
        &call(3, "locate", json!({"region":"eu"})),
    ));
    headers.push(("Mcp-Param-Region".into(), "us".into()));
    mismatch(post_modern(
        port,
        &headers,
        &call(3, "locate", json!({"region":"eu"})),
    ));
    headers.last_mut().unwrap().1 = "eu".into();
    let found = post_modern(port, &headers, &call(3, "locate", json!({"region":"eu"})));
    assert_eq!(found.json()["result"]["content"][0]["text"], "found in eu");
    // No GET stream or DELETE in the modern era.
    assert_eq!(send(port, "GET", "/mcp", &[], None).status, 405);
    assert_eq!(send(port, "DELETE", "/mcp", &[], None).status, 405);
}

#[test]
fn fixture_http_modern_stream_close_cancels() {
    let mut fixture = Fixture::start(&["--era", "modern"]);
    let port = fixture.port;
    let headers: Vec<(String, String)> = modern("tools/call", Some("slow"));
    let headers: Vec<(&str, &str)> = headers
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    stream
        .write_all(
            request_text(
                port,
                "POST",
                "/mcp",
                &headers,
                Some(&call(7, "slow", json!({"ms":30000}))),
            )
            .as_bytes(),
        )
        .unwrap();
    let mut buffer = [0u8; 512];
    let n = stream.read(&mut buffer).unwrap();
    let head = String::from_utf8_lossy(&buffer[..n]).to_ascii_lowercase();
    assert!(
        head.starts_with("http/1.1 200") && head.contains("text/event-stream"),
        "{head}"
    );
    drop(stream);
    fixture.wait_for("CANCELLED=7");
}

#[test]
fn fixture_http_redirect_behaviour() {
    let fixture = Fixture::start(&["--era", "modern", "--behaviour", "redirect=307"]);
    let port = fixture.port;
    let reply = post_modern(
        port,
        &modern("tools/list", None),
        &json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
    );
    assert_eq!(reply.status, 307);
    assert_eq!(
        reply.headers["location"],
        format!("http://127.0.0.1:{port}/elsewhere")
    );
    let stderr = fixture.stop();
    assert!(stderr.iter().any(|l| l == "ELSEWHERE_HITS=0"), "{stderr:?}");
    let fixture = Fixture::start(&["--behaviour", "redirect=308"]);
    assert_eq!(
        send(fixture.port, "POST", "/elsewhere", &[], Some(&json!({}))).status,
        200
    );
    let stderr = fixture.stop();
    assert!(stderr.iter().any(|l| l == "ELSEWHERE_HITS=1"), "{stderr:?}");
}
