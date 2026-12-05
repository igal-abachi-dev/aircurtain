//! `--transport http`: Streamable HTTP on `/mcp`, in both eras.
//!
//! - **Legacy:** `initialize` mints an `Mcp-Session-Id` that every later request must
//!   carry (missing → 400, unknown → 404); `GET /mcp` opens the server's notification
//!   stream; `DELETE /mcp` ends the session; `notifications/cancelled` aborts work.
//! - **Modern:** `MCP-Protocol-Version`, `Mcp-Method`, `Mcp-Name` and `Mcp-Param-*` are
//!   checked against the body (mismatch → 400 + `-32020`); `subscriptions/listen` is a
//!   long-lived SSE response; closing a response stream cancels its work; GET and DELETE
//!   are 405.
//! - `redirect=STATUS`: every POST answers STATUS with `Location: …/elsewhere`, and hits
//!   on `/elsewhere` are counted (`ELSEWHERE_HITS=<n>`).

use std::{
    collections::HashMap,
    convert::Infallible,
    future::Future,
    pin::Pin,
    process::ExitCode,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use axum::{
    Router,
    body::{Body, Bytes},
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{any, post},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures::future::{AbortHandle, Abortable};
use serde_json::{Value, json};
use tokio::{
    io::AsyncReadExt as _,
    sync::{broadcast, mpsc},
};

use super::{
    Behaviours, Era,
    io::Out,
    server::{Handled, Server, error_frame},
};

const HEADER_MISMATCH: i64 = -32020;
const INVALID_REQUEST: i64 = -32600;
const PARSE_ERROR: i64 = -32700;
const SESSION_HEADER: &str = "mcp-session-id";
const META_PROTOCOL_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const META_SUBSCRIPTION_ID: &str = "io.modelcontextprotocol/subscriptionId";
const KEEPALIVE: Duration = Duration::from_millis(200);

type Work = Pin<Box<dyn Future<Output = Value> + Send + 'static>>;

/// One server instance (a legacy session, or the stateless modern server) and the
/// fan-out of its out-of-band frames.
#[derive(Clone)]
struct Peer {
    server: Arc<Server>,
    events: broadcast::Sender<Value>,
    inflight: Arc<Mutex<HashMap<String, AbortHandle>>>,
}

impl Peer {
    fn new(era: Era, page_size: usize, behaviours: &Behaviours) -> Self {
        let (tx, mut rx) = mpsc::channel::<Out>(256);
        let server = Arc::new(Server::new(era, page_size, behaviours.clone(), tx, true));
        let (events, _) = broadcast::channel(256);
        let fan = events.clone();
        tokio::spawn(async move {
            while let Some(Out(frame)) = rx.recv().await {
                let _ = fan.send(frame);
            }
        });
        Self {
            server,
            events,
            inflight: Arc::default(),
        }
    }

    fn inflight(&self) -> std::sync::MutexGuard<'_, HashMap<String, AbortHandle>> {
        self.inflight.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

struct Http {
    era: Era,
    page_size: usize,
    behaviours: Behaviours,
    port: u16,
    modern: Peer,
    sessions: Mutex<HashMap<String, Peer>>,
    next_session: AtomicU64,
    elsewhere: AtomicU64,
}

impl Http {
    fn sessions(&self) -> std::sync::MutexGuard<'_, HashMap<String, Peer>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Serves `/mcp` on `127.0.0.1:port` until stdin closes.
pub(crate) async fn serve(
    era: Era,
    page_size: usize,
    behaviours: Behaviours,
    port: u16,
) -> ExitCode {
    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
        Ok(listener) => listener,
        Err(error) => {
            log!("ac-fixture: cannot bind 127.0.0.1:{port}: {error}");
            return ExitCode::FAILURE;
        }
    };
    let port = listener.local_addr().map_or(port, |a| a.port());
    let http = Arc::new(Http {
        era,
        page_size,
        modern: Peer::new(era, page_size, &behaviours),
        behaviours,
        port,
        sessions: Mutex::default(),
        next_session: AtomicU64::new(1),
        elsewhere: AtomicU64::new(0),
    });
    let mut mcp = Router::new()
        .route("/mcp", post(post_mcp).get(get_mcp).delete(delete_mcp))
        .with_state(http.clone());
    let auth = super::auth::Auth::new(&http.behaviours, port);
    if let Some(auth) = &auth {
        mcp = mcp.layer(axum::middleware::from_fn_with_state(
            auth.clone(),
            super::auth::gate,
        ));
    }
    let mut router = Router::new()
        .route("/elsewhere", any(elsewhere))
        .with_state(http.clone())
        .merge(mcp);
    if let Some(auth) = auth.filter(|_| http.behaviours.oauth) {
        router = router.merge(super::auth::routes(&auth));
    }
    log!("LISTENING={port}");
    let ignore_eof = http.behaviours.ignore_eof;
    tokio::select! {
        result = axum::serve(listener, router) => {
            if let Err(error) = result {
                log!("ac-fixture: http server failed: {error}");
            }
        }
        () = stdin_closed(ignore_eof) => log!("ac-fixture: stdin closed"),
    }
    log!("ELSEWHERE_HITS={}", http.elsewhere.load(Ordering::SeqCst));
    ExitCode::SUCCESS
}

async fn stdin_closed(ignore_eof: bool) {
    let mut stdin = tokio::io::stdin();
    let mut buffer = [0u8; 1024];
    while matches!(stdin.read(&mut buffer).await, Ok(n) if n > 0) {}
    if ignore_eof {
        std::future::pending::<()>().await;
    }
}

fn json_response(status: StatusCode, body: &Value) -> Response {
    let mut response = (status, body.to_string()).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

fn rpc_error(status: StatusCode, id: Option<&Value>, code: i64, message: &str) -> Response {
    json_response(
        status,
        &error_frame(id.unwrap_or(&Value::Null), code, message, None),
    )
}

fn sse_event(frame: &Value) -> Bytes {
    Bytes::from(format!("event: message\ndata: {frame}\n\n"))
}

fn sse_response(rx: mpsc::Receiver<Bytes>) -> Response {
    let stream = futures::stream::unfold(rx, |mut rx| async move {
        rx.recv()
            .await
            .map(|chunk| (Ok::<_, Infallible>(chunk), rx))
    });
    let mut response = Response::new(Body::from_stream(stream));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
}

/// Logs `CANCELLED=<id>` when dropped before the work finished (modern: the client
/// closed the response stream).
struct CancelGuard {
    id: Value,
    done: bool,
    armed: bool,
}

impl Drop for CancelGuard {
    fn drop(&mut self) {
        if self.armed && !self.done {
            log!("CANCELLED={}", self.id);
        }
    }
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

/// The inverse of the spec's header encoding: `=?base64?…?=` sentinels are decoded.
fn decode_header(value: &str) -> Option<String> {
    match value
        .strip_prefix("=?base64?")
        .and_then(|rest| rest.strip_suffix("?="))
    {
        Some(inner) => STANDARD
            .decode(inner)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok()),
        None => Some(value.to_owned()),
    }
}

fn header_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Bool(flag) => Some(flag.to_string()),
        Value::Number(number) => number.as_i64().map(|n| n.to_string()),
        _ => None,
    }
}

/// Checks the modern-era mirror headers against the body.
fn validate_modern(headers: &HeaderMap, message: &Value, server: &Server) -> Result<(), String> {
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        return Ok(());
    };
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    let version =
        header_str(headers, "mcp-protocol-version").ok_or("missing MCP-Protocol-Version")?;
    if let Some(body_version) = params
        .pointer("/_meta")
        .and_then(|meta| meta.get(META_PROTOCOL_VERSION))
        .and_then(Value::as_str)
        && body_version != version
    {
        return Err(format!(
            "MCP-Protocol-Version {version} != _meta {body_version}"
        ));
    }
    if header_str(headers, "mcp-method") != Some(method) {
        return Err(format!("Mcp-Method does not match {method}"));
    }
    let name_field = match method {
        "tools/call" | "prompts/get" => Some("name"),
        "resources/read" => Some("uri"),
        _ => None,
    };
    if let Some(field) = name_field {
        let body_name = params
            .get(field)
            .and_then(Value::as_str)
            .unwrap_or_default();
        let header_name = header_str(headers, "mcp-name").and_then(decode_header);
        if header_name.as_deref() != Some(body_name) {
            return Err(format!("Mcp-Name does not match {field} {body_name:?}"));
        }
    }
    if method == "tools/call" {
        let tool = params
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let schema = server.tool_schema(tool).unwrap_or(Value::Null);
        let properties = schema.get("properties").and_then(Value::as_object);
        for (param, property) in properties.into_iter().flatten() {
            let Some(header_name) = property.get("x-mcp-header").and_then(Value::as_str) else {
                continue;
            };
            let expected = params
                .pointer(&format!("/arguments/{param}"))
                .and_then(header_text);
            let got =
                header_str(headers, &format!("mcp-param-{header_name}")).and_then(decode_header);
            if expected != got {
                return Err(format!(
                    "Mcp-Param-{header_name} {got:?} does not match arguments.{param} {expected:?}"
                ));
            }
        }
    }
    Ok(())
}

async fn post_mcp(State(http): State<Arc<Http>>, headers: HeaderMap, body: Bytes) -> Response {
    if let Some(status) = http.behaviours.redirect {
        let status = StatusCode::from_u16(status).unwrap_or(StatusCode::TEMPORARY_REDIRECT);
        let location = format!("http://127.0.0.1:{}/elsewhere", http.port);
        return (status, [(header::LOCATION, location)]).into_response();
    }
    let message: Value = match serde_json::from_slice(&body) {
        Ok(message) => message,
        Err(error) => {
            return rpc_error(
                StatusCode::BAD_REQUEST,
                None,
                PARSE_ERROR,
                &error.to_string(),
            );
        }
    };
    let id = message.get("id").cloned();
    let method = message.get("method").and_then(Value::as_str);
    match http.era {
        Era::Modern => {
            if let Err(reason) = validate_modern(&headers, &message, &http.modern.server) {
                log!("ac-fixture: header mismatch: {reason}");
                return rpc_error(
                    StatusCode::BAD_REQUEST,
                    id.as_ref(),
                    HEADER_MISMATCH,
                    &reason,
                );
            }
            respond(&http, &http.modern, &message, None)
        }
        Era::Legacy if method == Some("initialize") => {
            let n = http.next_session.fetch_add(1, Ordering::SeqCst);
            let session = format!("fx-session-{n}");
            let peer = Peer::new(http.era, http.page_size, &http.behaviours);
            http.sessions().insert(session.clone(), peer.clone());
            log!("SESSION={session}");
            respond(&http, &peer, &message, Some(&session))
        }
        Era::Legacy => {
            let Some(session) = header_str(&headers, SESSION_HEADER) else {
                return rpc_error(
                    StatusCode::BAD_REQUEST,
                    id.as_ref(),
                    INVALID_REQUEST,
                    "missing Mcp-Session-Id",
                );
            };
            let Some(peer) = http.sessions().get(session).cloned() else {
                return rpc_error(
                    StatusCode::NOT_FOUND,
                    id.as_ref(),
                    INVALID_REQUEST,
                    "unknown session",
                );
            };
            if method == Some("notifications/cancelled")
                && let Some(request) = message.pointer("/params/requestId")
                && let Some(handle) = peer.inflight().remove(&request.to_string())
            {
                handle.abort();
                log!("CANCELLED={request}");
            }
            respond(&http, &peer, &message, None)
        }
    }
}

/// Runs one message through `peer` and shapes the HTTP reply.
fn respond(http: &Http, peer: &Peer, message: &Value, session: Option<&str>) -> Response {
    let id = message.get("id").cloned().unwrap_or(Value::Null);
    // Subscribe before handling so a listen's acknowledgement isn't missed.
    let events = peer.events.subscribe();
    let legacy = http.era == Era::Legacy;
    let progress = message
        .pointer("/params/_meta/progressToken")
        .cloned()
        .filter(|_| http.behaviours.sse_replies);
    let mut response = match peer.server.handle(message) {
        Handled::Ignored => StatusCode::ACCEPTED.into_response(),
        Handled::Listen => listen_stream(peer.server.clone(), id, events),
        Handled::Now(frame) if !http.behaviours.sse_replies => {
            peer.server.flush_list_changed();
            json_response(StatusCode::OK, &frame)
        }
        Handled::Now(frame) => {
            work_stream(peer, id, Box::pin(async move { frame }), progress, legacy)
        }
        Handled::Later(work) => work_stream(peer, id, work, progress, legacy),
    };
    if let Some(session) = session
        && let Ok(value) = HeaderValue::from_str(session)
    {
        response.headers_mut().insert(SESSION_HEADER, value);
    }
    response
}

/// An SSE reply: optional progress, keep-alive comments while the work runs, then the
/// reply. Legacy work is abortable via `notifications/cancelled`; modern work is
/// cancelled by the client closing the stream.
fn work_stream(
    peer: &Peer,
    id: Value,
    work: Work,
    progress: Option<Value>,
    legacy: bool,
) -> Response {
    let (tx, rx) = mpsc::channel::<Bytes>(16);
    let (abort, registration) = AbortHandle::new_pair();
    if legacy {
        peer.inflight().insert(id.to_string(), abort);
    }
    let peer = peer.clone();
    tokio::spawn(async move {
        let mut guard = CancelGuard {
            id: id.clone(),
            done: false,
            armed: !legacy,
        };
        if let Some(token) = progress {
            let note = json!({
                "jsonrpc": "2.0",
                "method": "notifications/progress",
                "params": {"progressToken": token, "progress": 1, "total": 2},
            });
            if tx.send(sse_event(&note)).await.is_err() {
                return;
            }
        }
        let mut work = Abortable::new(work, registration);
        let mut tick = tokio::time::interval(KEEPALIVE);
        let outcome = loop {
            tokio::select! {
                outcome = &mut work => break outcome,
                _ = tick.tick() => {
                    if tx.send(Bytes::from_static(b": keepalive\n\n")).await.is_err() {
                        return;
                    }
                }
            }
        };
        guard.done = true;
        peer.inflight().remove(&id.to_string());
        if let Ok(frame) = outcome {
            let _ = tx.send(sse_event(&frame)).await;
            peer.server.flush_list_changed();
        }
    });
    sse_response(rx)
}

/// A `subscriptions/listen` response: every notification tagged with this request's
/// subscription id, until the client closes the stream.
fn listen_stream(
    server: Arc<Server>,
    id: Value,
    mut events: broadcast::Receiver<Value>,
) -> Response {
    let (tx, rx) = mpsc::channel::<Bytes>(64);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(KEEPALIVE);
        loop {
            let chunk = tokio::select! {
                event = events.recv() => match event {
                    Ok(frame) if frame.pointer("/params/_meta").and_then(|m| m.get(META_SUBSCRIPTION_ID)) == Some(&id) => sse_event(&frame),
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                },
                _ = tick.tick() => Bytes::from_static(b": keepalive\n\n"),
            };
            if tx.send(chunk).await.is_err() {
                break;
            }
        }
        server.end_listen(&id);
        log!("LISTEN_CLOSED={id}");
    });
    sse_response(rx)
}

async fn get_mcp(State(http): State<Arc<Http>>, headers: HeaderMap) -> Response {
    if http.era == Era::Modern {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let Some(session) = header_str(&headers, SESSION_HEADER) else {
        return rpc_error(
            StatusCode::BAD_REQUEST,
            None,
            INVALID_REQUEST,
            "missing Mcp-Session-Id",
        );
    };
    let Some(peer) = http.sessions().get(session).cloned() else {
        return rpc_error(
            StatusCode::NOT_FOUND,
            None,
            INVALID_REQUEST,
            "unknown session",
        );
    };
    let mut events = peer.events.subscribe();
    let (tx, rx) = mpsc::channel::<Bytes>(64);
    let ping = http.behaviours.server_ping;
    tokio::spawn(async move {
        if ping {
            let request = json!({"jsonrpc": "2.0", "id": "srv-ping-1", "method": "ping"});
            if tx.send(sse_event(&request)).await.is_err() {
                return;
            }
        }
        let mut tick = tokio::time::interval(KEEPALIVE);
        loop {
            let chunk = tokio::select! {
                event = events.recv() => match event {
                    Ok(frame) => sse_event(&frame),
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                },
                _ = tick.tick() => Bytes::from_static(b": keepalive\n\n"),
            };
            if tx.send(chunk).await.is_err() {
                break;
            }
        }
    });
    log!("GET_STREAM_OPEN");
    sse_response(rx)
}

async fn delete_mcp(State(http): State<Arc<Http>>, headers: HeaderMap) -> Response {
    if http.era == Era::Modern {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let Some(session) = header_str(&headers, SESSION_HEADER) else {
        return rpc_error(
            StatusCode::BAD_REQUEST,
            None,
            INVALID_REQUEST,
            "missing Mcp-Session-Id",
        );
    };
    match http.sessions().remove(session) {
        Some(_) => {
            log!("SESSION_DELETED={session}");
            StatusCode::OK.into_response()
        }
        None => rpc_error(
            StatusCode::NOT_FOUND,
            None,
            INVALID_REQUEST,
            "unknown session",
        ),
    }
}

async fn elsewhere(State(http): State<Arc<Http>>) -> Response {
    let hits = http.elsewhere.fetch_add(1, Ordering::SeqCst) + 1;
    log!("ELSEWHERE_HITS={hits}");
    json_response(StatusCode::OK, &json!({}))
}
