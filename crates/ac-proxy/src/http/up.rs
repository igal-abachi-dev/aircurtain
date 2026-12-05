//! `HttpUp` (plan §3.1, §7.3, §8.5, §8.6): the proxy as a Streamable HTTP **client**.
//!
//! Every frame for the server is one POST, run as its own task; whatever comes back
//! (a JSON body, or an SSE stream of frames) becomes [`UpEvent::Frame`]s for the session.
//! A failed request turns into a `-32014` error response for its id, so the host always
//! gets an answer.
//!
//! - **Modern era:** headers mirror the body (`MCP-Protocol-Version`, `Mcp-Method`,
//!   `Mcp-Name`, and `Mcp-Param-*` from the **upstream** tool schema: HeaderSync).
//!   Cancelling a request drops its response stream; `notifications/cancelled` is not
//!   POSTed. `subscriptions/listen` is just a request whose stream never ends.
//! - **Legacy era:** the `Mcp-Session-Id` from the `initialize` response goes on every
//!   later request, the negotiated version as `MCP-Protocol-Version`; after
//!   `notifications/initialized` a `GET` stream carries server-initiated frames;
//!   cancellation is a POSTed notification; shutdown sends `DELETE`.
//! - **Authorization:** static headers, or an [`UpAuth`]: OAuth tokens (a 401, or a 403
//!   asking for more scope, gets one renewal and one retry), or the downstream client's
//!   own header (`proxy --forward-auth`). A refusal that remains reaches the host as a
//!   `-32014` whose `data.aircurtain` carries `httpStatus` and `wwwAuthenticate`.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use ac_engine::catalog::{CatalogHandle, ItemKind};
use ac_proto::{
    AcCode, Direction, Era, Frame, FrameMeta, Kind, Limits, Method, RpcId, Transport,
    codec::sse::{SseDecoder, SseItem},
    errors::error_response,
    headers::{
        MCP_METHOD, MCP_NAME, MCP_PROTOCOL_VERSION, MCP_SESSION_ID, encode_value,
        header_value_for_json, mirrored_params,
    },
    meta,
};
use bytes::BytesMut;
use futures::{
    StreamExt as _,
    future::{AbortHandle, Abortable},
};
use reqwest::{
    Response, StatusCode, Url,
    header::{
        ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, WWW_AUTHENTICATE,
    },
};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::codec::Decoder as _;

use super::{
    client::{ClientOpts, UpstreamError, build_client, reject_redirect},
    oauth::{Challenge, OAuth},
};
use crate::{
    bridge::{UpstreamCancel, upstream_cancel},
    stdio::{CHANNEL_CAPACITY, SeqCounter, UpEvent},
};

/// How long the legacy `DELETE` on shutdown may take.
pub const DELETE_TIMEOUT: Duration = Duration::from_secs(2);

/// The downstream client's `Authorization` (`proxy --forward-auth`), and the upstream's
/// last refusal of it.
#[derive(Debug, Default)]
pub struct Forwarded {
    header: arc_swap::ArcSwapOption<HeaderValue>,
    refusal: Mutex<Option<Refusal>>,
}

/// An upstream 401/403.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    /// The HTTP status.
    pub status: u16,
    /// The upstream's `WWW-Authenticate`.
    pub www_authenticate: Option<String>,
    /// The credential it refused.
    credential: Option<HeaderValue>,
}

impl Forwarded {
    /// Starts with `credential`.
    pub fn new(credential: Option<HeaderValue>) -> Self {
        let forwarded = Self::default();
        forwarded.set(credential);
        forwarded
    }

    /// The client sent `credential` (it may have renewed its token).
    pub fn set(&self, credential: Option<HeaderValue>) {
        self.header.store(credential.map(|mut value| {
            value.set_sensitive(true);
            Arc::new(value)
        }));
    }

    /// The credential to send.
    pub fn current(&self) -> Option<HeaderValue> {
        self.header.load_full().map(|value| (*value).clone())
    }

    /// The upstream's refusal of the current credential, when that was its last answer.
    pub fn refusal(&self) -> Option<Refusal> {
        let current = self.current();
        self.refusals()
            .clone()
            .filter(|refusal| refusal.credential == current)
    }

    fn refusals(&self) -> MutexGuard<'_, Option<Refusal>> {
        self.refusal.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A shared [`Forwarded`].
pub type ForwardedAuth = Arc<Forwarded>;

/// Where the upstream `Authorization` header comes from.
#[derive(Clone, Debug)]
pub enum UpAuth {
    /// OAuth: the stored sign-in, refreshed and renewed on refusal.
    OAuth(Arc<OAuth>),
    /// The downstream client's own header.
    Forwarded(ForwardedAuth),
}

/// What [`HttpUp`] needs.
#[derive(Clone, Debug)]
pub struct HttpUpConfig {
    /// The server's MCP endpoint.
    pub url: String,
    /// Static headers sent on every request (`--header`; values are secrets).
    pub headers: Vec<(HeaderName, HeaderValue)>,
    /// Where `Authorization` comes from, besides static headers.
    pub auth: Option<UpAuth>,
    /// Frame limits (also the SSE event cap).
    pub limits: Limits,
    /// Sequence numbers shared with the session.
    pub seq: SeqCounter,
}

impl HttpUpConfig {
    /// A config for `url` with no static headers.
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            headers: Vec::new(),
            auth: None,
            limits: Limits::default(),
            seq: SeqCounter::default(),
        }
    }
}

#[derive(Debug, Default)]
struct Legacy {
    /// From the `initialize` response.
    session: Option<String>,
    /// The negotiated version, sent after `initialize`.
    version: Option<String>,
    /// The `GET` stream task.
    stream: Option<AbortHandle>,
}

#[derive(Debug)]
struct Inner {
    client: reqwest::Client,
    url: Url,
    static_headers: HeaderMap,
    auth: Option<UpAuth>,
    limits: Limits,
    seq: SeqCounter,
    tx: mpsc::Sender<UpEvent>,
    catalog: CatalogHandle,
    tasks: Mutex<HashMap<RpcId, AbortHandle>>,
    legacy: Mutex<Legacy>,
}

/// A Streamable HTTP upstream.
#[derive(Debug)]
pub struct HttpUp {
    /// Frames from the server.
    pub events: mpsc::Receiver<UpEvent>,
    inner: Arc<Inner>,
}

impl HttpUp {
    /// A client for `cfg.url`. `catalog` supplies the upstream tool schemas that
    /// `Mcp-Param-*` headers are computed from.
    pub fn new(cfg: HttpUpConfig, catalog: CatalogHandle) -> Result<Self, UpstreamError> {
        let url = Url::parse(&cfg.url)
            .map_err(|e| UpstreamError::Build(format!("invalid server URL: {e}")))?;
        let client = build_client(ClientOpts::default())?;
        let (tx, events) = mpsc::channel(CHANNEL_CAPACITY);
        let mut static_headers = HeaderMap::new();
        for (name, mut value) in cfg.headers {
            value.set_sensitive(true);
            static_headers.append(name, value);
        }
        Ok(Self {
            events,
            inner: Arc::new(Inner {
                client,
                url,
                static_headers,
                auth: cfg.auth,
                limits: cfg.limits,
                seq: cfg.seq,
                tx,
                catalog,
                tasks: Mutex::default(),
                legacy: Mutex::default(),
            }),
        })
    }

    /// The endpoint, as stored on the session row (credentials redacted).
    pub fn url_text(&self) -> String {
        let mut url = self.inner.url.clone();
        let _ = url.set_password(None);
        let text = url.to_string();
        ac_engine::secrets::redact(&text).unwrap_or(text)
    }

    /// Sends one frame. `era` is the session's current era: in the modern era a
    /// `notifications/cancelled` cancels the request's stream instead of being POSTed.
    pub fn send(&self, frame: Frame, era: &Era) {
        let era_modern = matches!(era, Era::Modern(_));
        if frame.method() == Some(&Method::Cancelled)
            && upstream_cancel(era) == UpstreamCancel::AbortStream
        {
            if let Some(id) = frame
                .params()
                .and_then(|p| p.get("requestId"))
                .and_then(RpcId::from_value)
            {
                self.cancel(&id);
            }
            return;
        }
        // The first modern request can precede era detection: its `_meta` says so.
        let modern = era_modern || frame.params().and_then(meta::protocol_version).is_some();
        let request_id = match frame.kind() {
            Kind::Request => frame.id().cloned(),
            _ => None,
        };
        let inner = self.inner.clone();
        let (abort, registration) = AbortHandle::new_pair();
        if let Some(id) = &request_id {
            inner.tasks().insert(id.clone(), abort);
        }
        tokio::spawn(Abortable::new(
            async move { inner.exchange(frame, request_id, modern).await },
            registration,
        ));
    }

    /// Drops the response stream of request `id` (modern-era cancellation). Returns
    /// whether it was still running.
    pub fn cancel(&self, id: &RpcId) -> bool {
        match self.inner.tasks().remove(id) {
            Some(handle) => {
                handle.abort();
                true
            }
            None => false,
        }
    }

    /// Requests still waiting for their response.
    pub fn inflight(&self) -> usize {
        self.inner.tasks().len()
    }

    /// Stops every request and the `GET` stream; a legacy session is ended with `DELETE`.
    pub async fn shutdown(&self) {
        for (_, handle) in self.inner.tasks().drain() {
            handle.abort();
        }
        let session = {
            let mut legacy = self.inner.legacy();
            if let Some(stream) = legacy.stream.take() {
                stream.abort();
            }
            legacy.session.take()
        };
        if let Some(session) = session {
            let inner = &self.inner;
            let delete = async {
                let mut request = inner
                    .client
                    .delete(inner.url.clone())
                    .headers(inner.static_headers.clone())
                    .header(MCP_SESSION_ID, session);
                if let Some(value) = inner.auth_header().await {
                    request = request.header(AUTHORIZATION, value);
                }
                request.send().await
            };
            let _ = tokio::time::timeout(DELETE_TIMEOUT, delete).await;
        }
    }
}

impl Drop for HttpUp {
    fn drop(&mut self) {
        for (_, handle) in self.inner.tasks().drain() {
            handle.abort();
        }
        if let Some(stream) = self.inner.legacy().stream.take() {
            stream.abort();
        }
    }
}

/// The headers that mirror a modern-era body (HeaderSync, plan §8.6).
pub fn modern_headers(frame: &Frame, catalog: &CatalogHandle) -> HeaderMap {
    let mut headers = HeaderMap::new();
    let insert = |headers: &mut HeaderMap, name: &str, value: &str| {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value),
        ) {
            headers.insert(name, value);
        }
    };
    let params = frame.params().cloned().unwrap_or(Value::Null);
    if let Some(version) = meta::protocol_version(&params) {
        insert(&mut headers, MCP_PROTOCOL_VERSION, version.as_str());
    }
    let Some(method) = frame.method() else {
        return headers;
    };
    insert(&mut headers, MCP_METHOD, method.as_str());
    let name_field = match method {
        Method::ToolsCall | Method::PromptsGet => Some("name"),
        Method::ResourcesRead => Some("uri"),
        _ => None,
    };
    let name = name_field
        .and_then(|f| params.get(f))
        .and_then(Value::as_str);
    if let Some(name) = name {
        insert(&mut headers, MCP_NAME, &encode_value(name));
    }
    if *method == Method::ToolsCall
        && let Some(tool) = name
    {
        let schema = catalog
            .read()
            .upstream
            .get(ItemKind::Tool, tool)
            .and_then(|item| item.definition.get("inputSchema").cloned());
        let mirrored = schema.as_ref().and_then(|s| mirrored_params(s).ok());
        let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);
        for param in mirrored.into_iter().flatten() {
            let text = arguments
                .pointer(&param.pointer)
                .and_then(|v| header_value_for_json(v).ok().flatten());
            if let Some(text) = text {
                insert(&mut headers, &param.header, &encode_value(&text));
            }
        }
    }
    headers
}

impl Inner {
    fn tasks(&self) -> MutexGuard<'_, HashMap<RpcId, AbortHandle>> {
        self.tasks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn legacy(&self) -> MutexGuard<'_, Legacy> {
        self.legacy.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn meta(&self) -> FrameMeta {
        FrameMeta::new(
            self.seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            Transport::Http,
        )
    }

    /// The `Authorization` for the next request, if [`UpAuth`] supplies one.
    async fn auth_header(&self) -> Option<HeaderValue> {
        match &self.auth {
            Some(UpAuth::OAuth(oauth)) => oauth.authorization().await,
            Some(UpAuth::Forwarded(forwarded)) => forwarded.current(),
            None => None,
        }
    }

    fn legacy_headers(&self) -> HeaderMap {
        let mut headers = HeaderMap::new();
        let legacy = self.legacy();
        if let Some(value) = legacy
            .session
            .as_deref()
            .and_then(|s| HeaderValue::from_str(s).ok())
        {
            headers.insert(MCP_SESSION_ID, value);
        }
        if let Some(value) = legacy
            .version
            .as_deref()
            .and_then(|v| HeaderValue::from_str(v).ok())
        {
            headers.insert(MCP_PROTOCOL_VERSION, value);
        }
        headers
    }

    /// One POST and its reply; failures of a request become `-32014` for its id.
    async fn exchange(self: Arc<Self>, frame: Frame, request: Option<RpcId>, modern: bool) {
        let method = frame.method().cloned();
        let result = self.post(&frame, request.as_ref(), modern).await;
        if let Some(id) = &request {
            self.tasks().remove(id);
        }
        match result {
            Ok(answered) => {
                let open_ended = method == Some(Method::SubscriptionsListen);
                if let Some(id) = request.as_ref().filter(|_| !answered && !open_ended) {
                    self.fail(
                        id,
                        &UpstreamError::Transport(
                            "the server closed the response without answering".into(),
                        ),
                    )
                    .await;
                }
                if !modern && method == Some(Method::Initialized) {
                    self.clone().open_stream();
                }
            }
            Err(error) => match &request {
                Some(id) => self.fail(id, &error).await,
                None => crate::session::warn(&format!(
                    "upstream {}: {error}",
                    method.as_ref().map_or("message", Method::as_str)
                )),
            },
        }
    }

    /// Sends the `-32014` error response for `id`.
    async fn fail(&self, id: &RpcId, error: &UpstreamError) {
        let mut details = json!({"code": AcCode::UpstreamUnavailable.name()});
        if let UpstreamError::Unauthorized {
            status,
            www_authenticate,
        } = error
            && let Some(object) = details.as_object_mut()
        {
            object.insert("httpStatus".into(), json!(status));
            if let Some(challenge) = www_authenticate {
                object.insert("wwwAuthenticate".into(), json!(challenge));
            }
        }
        let value = error_response(
            Some(id),
            AcCode::UpstreamUnavailable.code(),
            &error.to_string(),
            Some(json!({"aircurtain": details})),
        );
        let frame = Frame::from_value(value, Direction::ServerToHost, self.meta());
        let _ = self.tx.send(UpEvent::Frame(frame)).await;
    }

    /// POSTs `frame`; returns whether a response for `request` was delivered.
    async fn post(
        &self,
        frame: &Frame,
        request: Option<&RpcId>,
        modern: bool,
    ) -> Result<bool, UpstreamError> {
        let mirrored = if modern {
            modern_headers(frame, &self.catalog)
        } else {
            self.legacy_headers()
        };
        let had_session = !modern && self.legacy().session.is_some();
        let body = frame.encode();
        let mut renewed = false;
        let response = loop {
            let auth = self.auth_header().await;
            let mut request = self
                .client
                .post(self.url.clone())
                .headers(self.static_headers.clone())
                .header(CONTENT_TYPE, "application/json")
                .header(ACCEPT, "application/json, text/event-stream")
                .headers(mirrored.clone())
                .body(body.clone());
            if let Some(value) = &auth {
                request = request.header(AUTHORIZATION, value.clone());
            }
            let response = reject_redirect(request.send().await?)?;
            let status = response.status();
            let challenge = Challenge::from_values(
                response
                    .headers()
                    .get_all(WWW_AUTHENTICATE)
                    .iter()
                    .filter_map(|v| v.to_str().ok()),
            );
            let refused = status == StatusCode::UNAUTHORIZED
                || (status == StatusCode::FORBIDDEN && challenge.is_some());
            if let Some(UpAuth::Forwarded(forwarded)) = &self.auth {
                *forwarded.refusals() = refused.then(|| Refusal {
                    status: status.as_u16(),
                    www_authenticate: response
                        .headers()
                        .get(WWW_AUTHENTICATE)
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_owned),
                    credential: auth.clone(),
                });
            }
            if !refused {
                break response;
            }
            let step_up = challenge
                .as_ref()
                .is_some_and(Challenge::insufficient_scope);
            if let Some(UpAuth::OAuth(oauth)) = &self.auth
                && !renewed
                && (status == StatusCode::UNAUTHORIZED || step_up)
            {
                renewed = true;
                oauth
                    .recover(auth, challenge)
                    .await
                    .map_err(|e| UpstreamError::Auth(e.to_string()))?;
                continue;
            }
            return Err(UpstreamError::Unauthorized {
                status: status.as_u16(),
                www_authenticate: response
                    .headers()
                    .get(WWW_AUTHENTICATE)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned),
            });
        };
        let status = response.status();
        if had_session && status == StatusCode::NOT_FOUND {
            return Err(UpstreamError::SessionExpired);
        }
        let initialize = !modern && frame.method() == Some(&Method::Initialize);
        if initialize
            && status.is_success()
            && let Some(session) = response
                .headers()
                .get(MCP_SESSION_ID)
                .and_then(|v| v.to_str().ok())
        {
            self.legacy().session = Some(session.to_owned());
        }
        if status == StatusCode::ACCEPTED {
            return Ok(false);
        }
        self.read_body(response, request, initialize).await
    }

    /// Delivers a JSON or SSE body; returns whether `request` was answered.
    async fn read_body(
        &self,
        response: Response,
        request: Option<&RpcId>,
        initialize: bool,
    ) -> Result<bool, UpstreamError> {
        let status = response.status();
        let sse = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|c| c.starts_with("text/event-stream"));
        if sse && status.is_success() {
            return self.read_sse(response, request, initialize).await;
        }
        let body = response.bytes().await?;
        if body.iter().all(u8::is_ascii_whitespace) {
            return if status.is_success() {
                Ok(false)
            } else {
                Err(UpstreamError::Status {
                    status: status.as_u16(),
                })
            };
        }
        match Frame::decode(body, Direction::ServerToHost, self.meta(), &self.limits) {
            // A non-2xx status with a JSON-RPC body: the body is the answer.
            Ok(frame) if !matches!(frame.kind(), Kind::Invalid(_) | Kind::Batch) => {
                Ok(self.deliver(frame, request, initialize).await)
            }
            Ok(_) | Err(_) if !status.is_success() => Err(UpstreamError::Status {
                status: status.as_u16(),
            }),
            Ok(_) => Err(UpstreamError::Decode("not a JSON-RPC message".into())),
            Err(error) => Err(UpstreamError::Decode(error.to_string())),
        }
    }

    /// Streams an SSE body; every `data` is one frame.
    async fn read_sse(
        &self,
        response: Response,
        request: Option<&RpcId>,
        initialize: bool,
    ) -> Result<bool, UpstreamError> {
        let mut decoder = SseDecoder::with_limits(&self.limits);
        let mut buffer = BytesMut::new();
        let mut stream = response.bytes_stream();
        let mut answered = false;
        let mut eof = false;
        while !eof {
            match stream.next().await {
                Some(chunk) => buffer.extend_from_slice(&chunk?),
                None => eof = true,
            }
            loop {
                let item = if eof {
                    decoder.decode_eof(&mut buffer)
                } else {
                    decoder.decode(&mut buffer)
                };
                match item {
                    Ok(Some(SseItem::Event { data, .. })) => {
                        if data.iter().all(u8::is_ascii_whitespace) {
                            continue;
                        }
                        match Frame::decode(
                            data.clone(),
                            Direction::ServerToHost,
                            self.meta(),
                            &self.limits,
                        ) {
                            Ok(frame) => answered |= self.deliver(frame, request, initialize).await,
                            Err(error) => {
                                let _ = self
                                    .tx
                                    .send(UpEvent::Malformed {
                                        raw: data,
                                        error: error.to_string(),
                                    })
                                    .await;
                            }
                        }
                    }
                    Ok(Some(SseItem::Oversize)) => {
                        let _ = self
                            .tx
                            .send(UpEvent::Oversize {
                                len: self.limits.max_frame_bytes,
                            })
                            .await;
                    }
                    Ok(Some(SseItem::Comment(_))) => {}
                    Ok(None) => break,
                    Err(error) => return Err(UpstreamError::Decode(error.to_string())),
                }
            }
        }
        Ok(answered)
    }

    /// Hands one server frame to the session; true when it answers `request`.
    async fn deliver(&self, frame: Frame, request: Option<&RpcId>, initialize: bool) -> bool {
        let answers = frame.kind().is_response() && request.is_some() && frame.id() == request;
        if answers
            && initialize
            && let Some(version) = frame
                .result()
                .and_then(|r| r.get("protocolVersion"))
                .and_then(Value::as_str)
        {
            self.legacy().version = Some(version.to_owned());
        }
        if let Some(kind) = frame.method().and_then(list_changed_kind) {
            // Stale at once, before the frame queues; the pipeline's ListChangedWatcher
            // then re-verifies in the background.
            self.catalog.write().mark_stale(kind);
        }
        let _ = self.tx.send(UpEvent::Frame(frame)).await;
        answers
    }

    /// Opens the legacy `GET` stream (a 405 means the server has none).
    fn open_stream(self: Arc<Self>) {
        let (abort, registration) = AbortHandle::new_pair();
        {
            let mut legacy = self.legacy();
            if legacy.stream.is_some() {
                return;
            }
            legacy.stream = Some(abort);
        }
        let inner = self.clone();
        tokio::spawn(Abortable::new(
            async move {
                let mut request = inner
                    .client
                    .get(inner.url.clone())
                    .headers(inner.static_headers.clone())
                    .header(ACCEPT, "text/event-stream")
                    .headers(inner.legacy_headers());
                if let Some(value) = inner.auth_header().await {
                    request = request.header(AUTHORIZATION, value);
                }
                let result = match request
                    .send()
                    .await
                    .map_err(UpstreamError::from)
                    .and_then(reject_redirect)
                {
                    Ok(response) if response.status() == StatusCode::METHOD_NOT_ALLOWED => {
                        Ok(false)
                    }
                    Ok(response) if response.status().is_success() => {
                        inner.read_sse(response, None, false).await
                    }
                    Ok(response) => Err(UpstreamError::Status {
                        status: response.status().as_u16(),
                    }),
                    Err(error) => Err(error),
                };
                if let Err(error) = result {
                    crate::session::warn(&format!("upstream GET stream: {error}"));
                }
            },
            registration,
        ));
    }
}

fn list_changed_kind(method: &Method) -> Option<ItemKind> {
    match method {
        Method::ToolsListChanged => Some(ItemKind::Tool),
        Method::PromptsListChanged => Some(ItemKind::Prompt),
        Method::ResourcesListChanged => Some(ItemKind::Resource),
        _ => None,
    }
}
