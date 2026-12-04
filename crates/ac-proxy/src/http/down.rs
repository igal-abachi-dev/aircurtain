//! `HttpDown` (plan §3.1, §7.3, §9.6): the proxy as a Streamable HTTP **server** in
//! front of a [`Session`](crate::Session) (`ac proxy`).
//!
//! The session actor is unchanged: a router sits between HTTP and its channels.
//!
//! - Every POSTed request gets a **reply route**. Its id is rewritten to an internal
//!   `d~N` (independent clients reuse ids; one modern session serves them all) and
//!   restored on the way out.
//! - A dispatcher drains the session's output: responses go to their route (which then
//!   closes), progress to the route that minted the token, listen notifications to the
//!   listen's route, and everything else to the legacy `GET` stream (or the newest route).
//! - Reply type: a stdio upstream always gets SSE; an HTTP upstream's reply type is
//!   mirrored (a lone final response is JSON, anything streamed is SSE).
//! - A client dropping its reply early cancels upstream in the modern era
//!   ([`bridge::stream_closed`]) and is quiet in the legacy era.
//! - Legacy: `initialize` mints **our own** session id (a ULID) and a session of its own;
//!   later requests need it (missing → 400, unknown → 404); `GET` opens the server
//!   stream; `DELETE` ends the session. Modern: one shared session; `GET`/`DELETE` → 405.

use std::{
    collections::HashMap,
    convert::Infallible,
    net::SocketAddr,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use ac_proto::{
    Direction, Era, Frame, FrameMeta, Kind, Limits, ProtocolVersion, RpcId, Transport,
    errors::{INVALID_REQUEST, PARSE_ERROR, error_response},
    headers::MCP_SESSION_ID,
    meta,
};
use axum::{
    Router,
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::Value;
use tokio::sync::mpsc;

use super::guard::HostOriginGuard;
use crate::{
    DownLink, SessionHandle, bridge,
    stdio::{CHANNEL_CAPACITY, Inbound, SeqCounter},
};

/// Starts a session behind a fresh [`DownLink`]: builds the upstream (a new child for a
/// stdio upstream, a new client for an HTTP one) and spawns the actor.
pub type SessionFactory =
    Arc<dyn Fn(DownLink, SeqCounter) -> Result<SessionHandle, String> + Send + Sync>;

/// `HttpDown` settings.
#[derive(Clone, Debug)]
pub struct HttpDownConfig {
    /// The `host:port` values the `Host` header may carry.
    pub allowed_hosts: Vec<String>,
    /// Frame limits (the body cap).
    pub limits: Limits,
    /// Whether the upstream is HTTP (mirror its reply type) or stdio (always SSE).
    pub upstream_http: bool,
    /// SSE keep-alive comment interval (also how fast a dropped client is noticed).
    pub keepalive: Duration,
    /// Clients must present this token (`--client-token`).
    pub client_token: Option<ClientToken>,
}

/// `--client-token` (plan §9.6): the bearer token clients must send.
#[derive(Clone)]
pub struct ClientToken {
    /// The secret.
    pub token: Arc<str>,
    /// `--forward-auth`: `Authorization` belongs to the upstream, so the token is read
    /// from `X-Aircurtain-Token` instead.
    pub forward_auth: bool,
}

impl std::fmt::Debug for ClientToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientToken")
            .field("forward_auth", &self.forward_auth)
            .finish_non_exhaustive()
    }
}

/// The header carrying the client token under `--forward-auth`.
pub const TOKEN_HEADER: &str = "x-aircurtain-token";

/// 401 unless the request carries the client token (compared in constant time).
async fn client_auth(
    State(token): State<Option<ClientToken>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    use subtle::ConstantTimeEq as _;
    let Some(token) = token else {
        return next.run(request).await;
    };
    let presented = if token.forward_auth {
        request
            .headers()
            .get(TOKEN_HEADER)
            .and_then(|v| v.to_str().ok())
    } else {
        request
            .headers()
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
    };
    let ok = presented.is_some_and(|p| bool::from(p.as_bytes().ct_eq(token.token.as_bytes())));
    if ok {
        next.run(request).await
    } else {
        (
            StatusCode::UNAUTHORIZED,
            [(axum::http::header::WWW_AUTHENTICATE, "Bearer")],
            "missing or wrong client token",
        )
            .into_response()
    }
}

impl HttpDownConfig {
    /// Settings for a listener on `addr`: loopback addresses allow `127.0.0.1:P`,
    /// `localhost:P` and `[::1]:P`; others must list their hosts in `extra`.
    pub fn for_listen(addr: SocketAddr, extra: &[String], upstream_http: bool) -> Self {
        let port = addr.port();
        let mut allowed_hosts = extra.to_vec();
        if addr.ip().is_loopback() {
            allowed_hosts.extend([
                format!("127.0.0.1:{port}"),
                format!("localhost:{port}"),
                format!("[::1]:{port}"),
            ]);
        }
        Self {
            allowed_hosts,
            limits: Limits::default(),
            upstream_http,
            keepalive: Duration::from_secs(15),
            client_token: None,
        }
    }
}

struct Route {
    client_id: Value,
    tx: mpsc::Sender<Value>,
}

#[derive(Default)]
struct Routes {
    /// Internal id (as JSON text) → route.
    by_id: HashMap<String, Route>,
    /// Progress token (as JSON text) → internal id.
    by_token: HashMap<String, String>,
    /// Registration order, for frames tied to no route.
    order: Vec<String>,
    /// The legacy `GET` stream.
    stream: Option<mpsc::Sender<Value>>,
}

/// One session behind the router.
struct Link {
    inbox: mpsc::Sender<Inbound>,
    handle: Mutex<Option<SessionHandle>>,
    routes: Mutex<Routes>,
    seq: SeqCounter,
    next: AtomicU64,
    modern: bool,
}

impl Link {
    fn routes(&self) -> MutexGuard<'_, Routes> {
        self.routes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn meta(&self) -> FrameMeta {
        FrameMeta::new(self.seq.fetch_add(1, Ordering::Relaxed), Transport::Http)
    }

    fn remove_route(&self, key: &str) {
        let mut routes = self.routes();
        routes.by_id.remove(key);
        routes.by_token.retain(|_, id| id != key);
        routes.order.retain(|id| id != key);
    }

    /// The internal id of the open request the client calls `client_id`.
    fn internal_for(&self, client_id: &Value) -> Option<String> {
        self.routes()
            .by_id
            .iter()
            .find(|(_, route)| &route.client_id == client_id)
            .map(|(key, _)| key.clone())
    }
}

struct DownState {
    cfg: HttpDownConfig,
    factory: SessionFactory,
    modern: Mutex<Option<Arc<Link>>>,
    legacy: Mutex<HashMap<String, Arc<Link>>>,
}

impl DownState {
    fn legacy(&self) -> MutexGuard<'_, HashMap<String, Arc<Link>>> {
        self.legacy.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn open_link(&self, modern: bool) -> Result<Arc<Link>, String> {
        let (inbox, inbox_rx) = mpsc::channel(CHANNEL_CAPACITY);
        let (out, out_rx) = mpsc::channel(CHANNEL_CAPACITY);
        let seq = SeqCounter::default();
        let handle = (self.factory)(
            DownLink::Http {
                inbox: inbox_rx,
                out,
            },
            seq.clone(),
        )?;
        let link = Arc::new(Link {
            inbox,
            handle: Mutex::new(Some(handle)),
            routes: Mutex::default(),
            seq,
            next: AtomicU64::new(1),
            modern,
        });
        tokio::spawn(dispatch(out_rx, link.clone()));
        Ok(link)
    }

    fn modern_link(&self) -> Result<Arc<Link>, String> {
        let mut slot = self.modern.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(link) = slot.as_ref() {
            return Ok(link.clone());
        }
        let link = self.open_link(true)?;
        *slot = Some(link.clone());
        Ok(link)
    }
}

/// The `HttpDown` router (`/mcp`), with the Host/Origin guard applied.
pub fn router(cfg: HttpDownConfig, factory: SessionFactory) -> Router {
    let body_cap = cfg.limits.max_frame_bytes;
    let guard = HostOriginGuard::new(cfg.allowed_hosts.clone());
    let client_token = cfg.client_token.clone();
    let state = Arc::new(DownState {
        cfg,
        factory,
        modern: Mutex::default(),
        legacy: Mutex::default(),
    });
    Router::new()
        .route("/mcp", post(post_mcp).get(get_mcp).delete(delete_mcp))
        .layer(DefaultBodyLimit::max(body_cap))
        .layer(axum::middleware::from_fn_with_state(
            body_cap,
            declared_length_cap,
        ))
        .layer(axum::middleware::from_fn_with_state(
            client_token,
            client_auth,
        ))
        .layer(guard)
        .with_state(state)
}

/// Refuses a body whose declared `Content-Length` is over the cap before reading any
/// of it (413).
async fn declared_length_cap(
    State(cap): State<usize>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let declared = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok());
    if declared.is_some_and(|len| len > cap) {
        return rpc_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            PARSE_ERROR,
            &format!("the body is larger than the {cap}-byte frame limit"),
        );
    }
    next.run(request).await
}

/// Rewrites every JSON-RPC answer id the dispatcher sees back to the client's.
async fn dispatch(mut out: mpsc::Receiver<Bytes>, link: Arc<Link>) {
    while let Some(bytes) = out.recv().await {
        let Ok(mut value) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        let is_response = value.get("method").is_none() && value.get("id").is_some();
        if is_response {
            let key = value.get("id").map(Value::to_string).unwrap_or_default();
            let route = {
                let mut routes = link.routes();
                let route = routes.by_id.remove(&key);
                routes.by_token.retain(|_, id| *id != key);
                routes.order.retain(|id| *id != key);
                route
            };
            if let Some(route) = route {
                set(&mut value, "id", route.client_id);
                let _ = route.tx.send(value).await;
            }
            // No route: its client left (legacy), or it was never ours.
            continue;
        }
        let target = {
            let routes = link.routes();
            let by_token = value
                .pointer("/params/progressToken")
                .map(Value::to_string)
                .and_then(|token| routes.by_token.get(&token).cloned());
            let by_listen = value
                .pointer("/params/_meta")
                .and_then(|m| m.get(meta::SUBSCRIPTION_ID))
                .map(Value::to_string)
                .filter(|key| routes.by_id.contains_key(key));
            match by_token.or(by_listen) {
                Some(key) => routes
                    .by_id
                    .get(&key)
                    .map(|r| (r.tx.clone(), Some(r.client_id.clone()))),
                None => routes.stream.clone().map(|tx| (tx, None)).or_else(|| {
                    let newest = routes.order.last()?;
                    routes.by_id.get(newest).map(|r| (r.tx.clone(), None))
                }),
            }
        };
        if let Some((tx, listen_client_id)) = target {
            if let (Some(client_id), Some(meta_object)) = (
                listen_client_id,
                value
                    .pointer_mut("/params/_meta")
                    .and_then(Value::as_object_mut),
            ) && meta_object.contains_key(meta::SUBSCRIPTION_ID)
            {
                meta_object.insert(meta::SUBSCRIPTION_ID.into(), client_id);
            }
            let _ = tx.send(value).await;
        }
    }
}

/// Sets `value[key]` when `value` is an object.
fn set(value: &mut Value, key: &str, field: Value) {
    if let Some(object) = value.as_object_mut() {
        object.insert(key.to_owned(), field);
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

fn rpc_error(status: StatusCode, code: i32, message: &str) -> Response {
    json_response(status, &error_response(None, code, message, None))
}

fn sse_event(frame: &Value) -> Bytes {
    Bytes::from(format!("event: message\ndata: {frame}\n\n"))
}

/// Cancels (modern) or forgets (legacy) a request whose client went away early.
struct ReplyGuard {
    link: Arc<Link>,
    key: String,
    internal: RpcId,
    done: bool,
}

impl Drop for ReplyGuard {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        self.link.remove_route(&self.key);
        let era = if self.link.modern {
            Era::Modern(ProtocolVersion::V2026_07_28)
        } else {
            Era::Legacy(ProtocolVersion::V2025_11_25)
        };
        if let Some(cancel) = bridge::stream_closed(&era, &self.internal) {
            let frame = Frame::from_value(cancel, Direction::HostToServer, self.link.meta());
            let _ = self.link.inbox.try_send(Inbound::Frame(frame));
        }
    }
}

fn is_final(value: &Value, client_id: &Value) -> bool {
    value.get("method").is_none() && value.get("id") == Some(client_id)
}

/// An SSE body: `first` (if any), then the route until its final response.
fn sse_reply(
    first: Option<Value>,
    rx: mpsc::Receiver<Value>,
    guard: ReplyGuard,
    client_id: Value,
    keepalive: Duration,
) -> Response {
    let (tx, body_rx) = mpsc::channel::<Bytes>(16);
    tokio::spawn(async move {
        // Move the whole guard in (a field-only capture would drop it right away).
        let mut guard = guard;
        let mut rx = rx;
        if let Some(first) = first {
            let last = is_final(&first, &client_id);
            if tx.send(sse_event(&first)).await.is_err() {
                return;
            }
            if last {
                guard.done = true;
                return;
            }
        }
        let mut tick = tokio::time::interval(keepalive);
        tick.tick().await;
        loop {
            tokio::select! {
                next = rx.recv() => match next {
                    Some(value) => {
                        let last = is_final(&value, &client_id);
                        if tx.send(sse_event(&value)).await.is_err() {
                            return;
                        }
                        if last {
                            guard.done = true;
                            return;
                        }
                    }
                    None => {
                        guard.done = true;
                        return;
                    }
                },
                _ = tick.tick() => {
                    if tx.send(Bytes::from_static(b": keepalive\n\n")).await.is_err() {
                        return;
                    }
                }
            }
        }
    });
    let stream = futures::stream::unfold(body_rx, |mut rx| async move {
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
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    response
}

fn session_header(headers: &HeaderMap) -> Option<&str> {
    headers.get(MCP_SESSION_ID).and_then(|v| v.to_str().ok())
}

async fn post_mcp(
    State(state): State<Arc<DownState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|c| {
            c.trim_start()
                .to_ascii_lowercase()
                .starts_with("application/json")
        });
    if !json {
        return rpc_error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            INVALID_REQUEST,
            "Content-Type must be application/json",
        );
    }
    let meta = FrameMeta::new(0, Transport::Http);
    let frame = match Frame::decode(body, Direction::HostToServer, meta, &state.cfg.limits) {
        Ok(frame) => frame,
        Err(error @ ac_proto::StrictError::TooLarge { .. }) => {
            return rpc_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                PARSE_ERROR,
                &error.to_string(),
            );
        }
        Err(error) => {
            return rpc_error(
                StatusCode::BAD_REQUEST,
                PARSE_ERROR,
                &format!("Parse error: {error}"),
            );
        }
    };
    let modern = frame.params().and_then(meta::protocol_version).is_some();
    let initialize = frame.method() == Some(&ac_proto::Method::Initialize);
    let mut minted = None;
    let link = if modern {
        state.modern_link()
    } else if initialize {
        let id = ulid::Ulid::new().to_string();
        let link = state.open_link(false);
        if let Ok(link) = &link {
            state.legacy().insert(id.clone(), link.clone());
        }
        minted = Some(id);
        link
    } else {
        match session_header(&headers) {
            None => {
                return rpc_error(
                    StatusCode::BAD_REQUEST,
                    INVALID_REQUEST,
                    "missing Mcp-Session-Id",
                );
            }
            Some(id) => match state.legacy().get(id).cloned() {
                Some(link) => Ok(link),
                None => {
                    return rpc_error(
                        StatusCode::NOT_FOUND,
                        INVALID_REQUEST,
                        "unknown Mcp-Session-Id",
                    );
                }
            },
        }
    };
    let link = match link {
        Ok(link) => link,
        Err(error) => {
            return rpc_error(
                StatusCode::BAD_GATEWAY,
                INVALID_REQUEST,
                &format!("upstream unavailable: {error}"),
            );
        }
    };
    let mut response = forward(&state, &link, frame).await;
    if let Some(id) = minted
        && let Ok(value) = HeaderValue::from_str(&id)
    {
        response.headers_mut().insert(MCP_SESSION_ID, value);
    }
    response
}

/// Sends one client frame into the session; shapes the reply.
async fn forward(state: &DownState, link: &Arc<Link>, frame: Frame) -> Response {
    let mut value = frame.value().clone();
    if frame.kind() != &Kind::Request {
        // A cancel names the client's id: translate it to ours.
        if frame.method() == Some(&ac_proto::Method::Cancelled)
            && let Some(request) = value.pointer("/params/requestId").cloned()
            && let Some(internal) = link.internal_for(&request)
            && let Ok(internal) = serde_json::from_str::<Value>(&internal)
            && let Some(params) = value.get_mut("params")
        {
            set(params, "requestId", internal);
        }
        let frame = Frame::from_value(value, Direction::HostToServer, link.meta());
        if link.inbox.send(Inbound::Frame(frame)).await.is_err() {
            return rpc_error(
                StatusCode::SERVICE_UNAVAILABLE,
                INVALID_REQUEST,
                "the session has ended",
            );
        }
        return StatusCode::ACCEPTED.into_response();
    }
    let client_id = value.get("id").cloned().unwrap_or(Value::Null);
    let internal = Value::String(format!("d~{}", link.next.fetch_add(1, Ordering::Relaxed)));
    let key = internal.to_string();
    let (tx, mut rx) = mpsc::channel(64);
    {
        let mut routes = link.routes();
        routes.by_id.insert(
            key.clone(),
            Route {
                client_id: client_id.clone(),
                tx,
            },
        );
        routes.order.push(key.clone());
        if let Some(token) = value.pointer("/params/_meta/progressToken") {
            routes.by_token.insert(token.to_string(), key.clone());
        }
    }
    let guard = ReplyGuard {
        link: link.clone(),
        key,
        internal: RpcId::from_value(&internal).unwrap_or(RpcId::Num(0)),
        done: false,
    };
    set(&mut value, "id", internal);
    let frame = Frame::from_value(value, Direction::HostToServer, link.meta());
    if link.inbox.send(Inbound::Frame(frame)).await.is_err() {
        return rpc_error(
            StatusCode::SERVICE_UNAVAILABLE,
            INVALID_REQUEST,
            "the session has ended",
        );
    }
    if !state.cfg.upstream_http {
        return sse_reply(None, rx, guard, client_id, state.cfg.keepalive);
    }
    // Mirror an HTTP upstream: a lone final response is JSON; anything else streams.
    let mut guard = guard;
    match rx.recv().await {
        Some(first) if is_final(&first, &client_id) => {
            guard.done = true;
            json_response(StatusCode::OK, &first)
        }
        Some(first) => sse_reply(Some(first), rx, guard, client_id, state.cfg.keepalive),
        None => {
            guard.done = true;
            rpc_error(
                StatusCode::BAD_GATEWAY,
                INVALID_REQUEST,
                "the session ended before answering",
            )
        }
    }
}

async fn get_mcp(State(state): State<Arc<DownState>>, headers: HeaderMap) -> Response {
    let Some(id) = session_header(&headers) else {
        // A modern client (or a legacy one without a session): no GET stream.
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    };
    let Some(link) = state.legacy().get(id).cloned() else {
        return rpc_error(
            StatusCode::NOT_FOUND,
            INVALID_REQUEST,
            "unknown Mcp-Session-Id",
        );
    };
    let (tx, rx) = mpsc::channel(64);
    link.routes().stream = Some(tx);
    let (body_tx, body_rx) = mpsc::channel::<Bytes>(16);
    let keepalive = state.cfg.keepalive;
    tokio::spawn(async move {
        let mut rx = rx;
        let mut tick = tokio::time::interval(keepalive);
        tick.tick().await;
        loop {
            let chunk = tokio::select! {
                next = rx.recv() => match next {
                    Some(value) => sse_event(&value),
                    None => break,
                },
                _ = tick.tick() => Bytes::from_static(b": keepalive\n\n"),
            };
            if body_tx.send(chunk).await.is_err() {
                break;
            }
        }
        link.routes().stream = None;
    });
    let stream = futures::stream::unfold(body_rx, |mut rx| async move {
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
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    response
}

async fn delete_mcp(State(state): State<Arc<DownState>>, headers: HeaderMap) -> Response {
    let Some(id) = session_header(&headers) else {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    };
    let Some(link) = state.legacy().remove(id) else {
        return rpc_error(
            StatusCode::NOT_FOUND,
            INVALID_REQUEST,
            "unknown Mcp-Session-Id",
        );
    };
    let handle = link
        .handle
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    if let Some(handle) = handle {
        handle.shutdown().await;
    }
    StatusCode::NO_CONTENT.into_response()
}
