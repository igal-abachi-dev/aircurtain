//! Request handling for both protocol eras.

use std::{
    collections::HashSet,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

use super::{Behaviours, Era, io::Out};

/// Legacy protocol versions the fixture negotiates.
const LEGACY_VERSIONS: [&str; 2] = ["2025-06-18", "2025-11-25"];
/// The version answered when the requested one isn't supported.
const LEGACY_DEFAULT: &str = "2025-11-25";

const PARSE_ERROR: i64 = -32700;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const NOT_INITIALIZED: i64 = -32002;
const UNSUPPORTED_PROTOCOL_VERSION: i64 = -32022;

/// The only modern protocol version.
const MODERN_VERSION: &str = "2026-07-28";
/// `_meta` key carrying the protocol version on every modern request.
const META_PROTOCOL_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
/// `_meta` key tagging notifications that belong to a `subscriptions/listen` stream.
const META_SUBSCRIPTION_ID: &str = "io.modelcontextprotocol/subscriptionId";
/// `ttlMs` on modern list and discover results.
const TTL_MS: u64 = 60_000;

/// The outcome of [`Server::handle`].
pub(crate) enum Handled {
    /// A notification or a response: nothing to answer.
    Ignored,
    /// The reply frame.
    Now(Value),
    /// Slow work; the future yields the reply frame.
    Later(Pin<Box<dyn Future<Output = Value> + Send + 'static>>),
    /// A `subscriptions/listen` request: no reply, the stream stays open.
    Listen,
}

/// What the reader loop should do after dispatching one line.
pub(crate) enum Dispatch {
    /// The line was handled inline.
    Done,
    /// Run this future concurrently (slow work that must not block the reader).
    Spawn(Pin<Box<dyn Future<Output = ()> + Send + 'static>>),
}

#[derive(Default)]
struct State {
    initialized: bool,
    /// `tools/call` requests seen so far (for `notify-after`).
    calls: u64,
    /// A `list_changed` notification is due after the current reply.
    list_changed_due: bool,
    /// Counter for minted MRTR `requestState` values.
    next_request_state: u64,
    /// Issued, not yet consumed `requestState` values.
    request_states: HashSet<String>,
    /// Ids of open `subscriptions/listen` requests (their subscription ids).
    listens: Vec<Value>,
    /// `*/list` requests seen so far (for `count-lists`).
    lists: u64,
}

/// The fixture server state.
pub(crate) struct Server {
    era: Era,
    page_size: usize,
    behaviours: Behaviours,
    out: mpsc::Sender<Out>,
    state: Mutex<State>,
    /// Served over HTTP (adds the `locate` tool, which mirrors a header).
    http: bool,
}

/// A handler's answer: a result or a JSON-RPC error.
enum Reply {
    Result(Value),
    Error(i64, String, Option<Value>),
    /// Slow work whose reply is produced later.
    Deferred(Pin<Box<dyn Future<Output = Reply> + Send + 'static>>),
    /// No reply (a long-lived `subscriptions/listen` request).
    Silent,
}

impl Server {
    pub(crate) fn new(
        era: Era,
        page_size: usize,
        behaviours: Behaviours,
        out: mpsc::Sender<Out>,
        http: bool,
    ) -> Self {
        Self {
            era,
            page_size,
            behaviours,
            out,
            state: Mutex::new(State::default()),
            http,
        }
    }

    /// The `inputSchema` of tool `name`.
    pub(crate) fn tool_schema(&self, name: &str) -> Option<Value> {
        self.tools()
            .into_iter()
            .find(|tool| tool.get("name").and_then(Value::as_str) == Some(name))
            .and_then(|tool| tool.get("inputSchema").cloned())
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Handles one raw stdin line.
    pub(crate) fn dispatch(self: &Arc<Self>, line: &[u8]) -> Dispatch {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.iter().all(u8::is_ascii_whitespace) {
            return Dispatch::Done;
        }
        let message: Value = match serde_json::from_slice(line) {
            Ok(message) => message,
            Err(error) => {
                self.send(error_frame(
                    &Value::Null,
                    PARSE_ERROR,
                    &error.to_string(),
                    None,
                ));
                return Dispatch::Done;
            }
        };
        match self.handle(&message) {
            Handled::Ignored | Handled::Listen => Dispatch::Done,
            Handled::Now(frame) => {
                self.send(frame);
                self.flush_list_changed();
                Dispatch::Done
            }
            Handled::Later(future) => {
                let server = Arc::clone(self);
                Dispatch::Spawn(Box::pin(async move {
                    let frame = future.await;
                    server.send(frame);
                    server.flush_list_changed();
                }))
            }
        }
    }

    /// Handles one parsed message and returns its reply frame (if any). Out-of-band
    /// frames (listen acknowledgements) still go to the output channel; the caller sends
    /// the reply, then calls [`Self::flush_list_changed`].
    pub(crate) fn handle(self: &Arc<Self>, message: &Value) -> Handled {
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            // A response to something we asked, or garbage: nothing to answer.
            if let Some(id) = message.get("id") {
                log!("PONG={id}");
            }
            return Handled::Ignored;
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let Some(id) = message.get("id").cloned() else {
            self.notification(method, &params);
            return Handled::Ignored;
        };
        let reply = match self.era {
            Era::Legacy => self.legacy_request(method, &params),
            Era::Modern => self.modern_request(method, &id, &params),
        };
        if self.behaviours.count_lists && method.ends_with("/list") {
            let count = {
                let mut state = self.state();
                state.lists += 1;
                state.lists
            };
            log!("LIST_COUNT={count}");
        }
        match reply {
            Reply::Deferred(future) => Handled::Later(Box::pin(async move {
                let reply = future.await;
                reply_frame(&id, reply)
            })),
            Reply::Silent => Handled::Listen,
            reply => Handled::Now(reply_frame(&id, reply)),
        }
    }

    /// Forgets a closed `subscriptions/listen` stream.
    pub(crate) fn end_listen(&self, id: &Value) {
        self.state().listens.retain(|listen| listen != id);
    }

    /// Sends `notifications/tools/list_changed` if `notify-after` made one due: once per
    /// open listen stream (tagged with its subscription id), or untagged when none is open.
    pub(crate) fn flush_list_changed(&self) {
        let listens = {
            let mut state = self.state();
            if !std::mem::take(&mut state.list_changed_due) {
                return;
            }
            state.listens.clone()
        };
        if listens.is_empty() || self.era == Era::Legacy {
            self.send(json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"}));
            return;
        }
        for subscription in listens {
            self.send(json!({
                "jsonrpc": "2.0",
                "method": "notifications/tools/list_changed",
                "params": {"_meta": {META_SUBSCRIPTION_ID: subscription}},
            }));
        }
    }

    pub(crate) fn send(&self, frame: Value) {
        if self.out.try_send(Out(frame)).is_err() {
            log!("ac-fixture: output queue full or closed; frame dropped");
        }
    }

    fn notification(&self, method: &str, _params: &Value) {
        match method {
            "notifications/initialized" => log!("ac-fixture: initialized"),
            other => log!("ac-fixture: notification {other}"),
        }
    }

    /// Legacy era: `initialize` first; `server/discover` is unknown (so an era probe falls
    /// back to `initialize`).
    fn legacy_request(&self, method: &str, params: &Value) -> Reply {
        if method == "initialize" {
            return self.initialize(params);
        }
        if method != "ping" && !is_common(method) {
            return not_found(method);
        }
        if method != "ping" && !self.state().initialized {
            return Reply::Error(NOT_INITIALIZED, "not initialized".into(), None);
        }
        if method == "ping" {
            return Reply::Result(json!({}));
        }
        self.common(method, params)
    }

    /// Modern era (2026-07-28): no handshake, `_meta` version on every request, and
    /// `resultType` on every result.
    fn modern_request(&self, method: &str, id: &Value, params: &Value) -> Reply {
        let version = params
            .pointer("/_meta")
            .and_then(|meta| meta.get(META_PROTOCOL_VERSION))
            .and_then(Value::as_str);
        if version != Some(MODERN_VERSION) {
            return Reply::Error(
                UNSUPPORTED_PROTOCOL_VERSION,
                "UnsupportedProtocolVersion".into(),
                Some(json!({"supported": [MODERN_VERSION]})),
            );
        }
        let reply = match method {
            "server/discover" => Reply::Result(json!({
                "supportedVersions": [MODERN_VERSION],
                "capabilities": capabilities(),
                "serverInfo": server_info(),
                "instructions": "fixture server",
            })),
            "subscriptions/listen" => {
                self.state().listens.push(id.clone());
                self.send(json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/subscriptions/acknowledged",
                    "params": {"_meta": {META_SUBSCRIPTION_ID: id}},
                }));
                return Reply::Silent;
            }
            "tools/call" if params.get("name").and_then(Value::as_str) == Some("ask") => {
                self.ask(params)
            }
            method if is_common(method) => self.common(method, params),
            _ => return not_found(method),
        };
        let cacheable = method.ends_with("/list") || method == "server/discover";
        modern_result(reply, cacheable)
    }

    /// Methods served identically in both eras.
    fn common(&self, method: &str, params: &Value) -> Reply {
        match method {
            "tools/list" => self.tools_list(params),
            "tools/call" => self.tools_call(params),
            "prompts/list" => Reply::Result(json!({"prompts": [greet_prompt()]})),
            "prompts/get" => prompts_get(params),
            "resources/list" => Reply::Result(json!({"resources": [readme_resource()]})),
            "resources/read" => resources_read(params),
            _ => not_found(method),
        }
    }

    /// The MRTR `ask` tool: the first call asks for a name; a retry carrying the answer
    /// and the same `requestState` greets.
    fn ask(&self, params: &Value) -> Reply {
        self.count_call();
        let Some(responses) = params.get("inputResponses") else {
            let request_state = {
                let mut state = self.state();
                state.next_request_state += 1;
                let request_state = format!("rs-{}", state.next_request_state);
                state.request_states.insert(request_state.clone());
                request_state
            };
            return Reply::Result(json!({
                "resultType": "input_required",
                "inputRequests": {
                    "name": {
                        "method": "elicitation/create",
                        "params": {
                            "mode": "form",
                            "message": "Your name?",
                            "requestedSchema": {
                                "type": "object",
                                "properties": {"name": {"type": "string"}},
                                "required": ["name"],
                            },
                        },
                    },
                },
                "requestState": request_state,
            }));
        };
        let issued = params
            .get("requestState")
            .and_then(Value::as_str)
            .is_some_and(|rs| self.state().request_states.remove(rs));
        if !issued {
            return Reply::Error(INVALID_PARAMS, "unknown requestState".into(), None);
        }
        let answer = responses.get("name");
        let name = answer
            .and_then(|a| a.pointer("/content/name"))
            .or(answer)
            .and_then(Value::as_str);
        match name {
            Some(name) => Reply::Result(text_result(&format!("hello {name}"))),
            None => Reply::Error(INVALID_PARAMS, "inputResponses.name missing".into(), None),
        }
    }

    /// Counts a `tools/call`; marks a `list_changed` notification due after `notify-after`.
    fn count_call(&self) {
        let mut state = self.state();
        state.calls += 1;
        if self.behaviours.notify_after == Some(state.calls) {
            state.list_changed_due = true;
        }
    }

    fn initialize(&self, params: &Value) -> Reply {
        let requested = params.get("protocolVersion").and_then(Value::as_str);
        let version = requested
            .filter(|v| LEGACY_VERSIONS.contains(v))
            .unwrap_or(LEGACY_DEFAULT);
        self.state().initialized = true;
        Reply::Result(json!({
            "protocolVersion": version,
            "capabilities": capabilities(),
            "serverInfo": server_info(),
            "instructions": "fixture server",
        }))
    }

    fn tools(&self) -> Vec<Value> {
        let mut tools = vec![
            tool(
                "echo",
                "Echo the text back",
                json!({"text": {"type": "string"}}),
                &["text"],
            ),
            tool(
                "add",
                "Add two integers",
                json!({"a": {"type": "integer"}, "b": {"type": "integer"}}),
                &["a", "b"],
            ),
            tool(
                "slow",
                "Sleep, then answer",
                json!({"ms": {"type": "integer"}}),
                &["ms"],
            ),
            tool("fail", "Always fails", json!({}), &[]),
        ];
        if self.era == Era::Modern {
            tools.push(tool("ask", "Ask for a name (MRTR)", json!({}), &[]));
            if self.http {
                tools.push(tool(
                    "locate",
                    "Find something in a region (mirrors Mcp-Param-Region)",
                    json!({
                        "region": {"type": "string", "x-mcp-header": "Region"},
                        "query": {"type": "string"},
                    }),
                    &["region"],
                ));
            }
        }
        tools
    }

    fn tools_list(&self, params: &Value) -> Reply {
        let tools = self.tools();
        if self.page_size == 0 {
            return Reply::Result(json!({"tools": tools}));
        }
        let start = match params.get("cursor") {
            None | Some(Value::Null) => 0,
            Some(Value::String(cursor)) => match cursor.parse::<usize>() {
                Ok(start) if start < tools.len() => start,
                _ => return Reply::Error(INVALID_PARAMS, "invalid cursor".into(), None),
            },
            Some(_) => return Reply::Error(INVALID_PARAMS, "invalid cursor".into(), None),
        };
        let end = start.saturating_add(self.page_size).min(tools.len());
        let page: Vec<Value> = tools.get(start..end).unwrap_or_default().to_vec();
        let mut result = Map::new();
        result.insert("tools".into(), Value::Array(page));
        if end < tools.len() {
            result.insert("nextCursor".into(), Value::String(end.to_string()));
        }
        Reply::Result(Value::Object(result))
    }

    fn tools_call(&self, params: &Value) -> Reply {
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return Reply::Error(INVALID_PARAMS, "missing tool name".into(), None);
        };
        let args = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        self.count_call();
        if self.behaviours.crash_on.as_deref() == Some(name) {
            log!("ac-fixture: crash-on={name}");
            std::process::exit(3);
        }
        match name {
            "echo" => {
                let text = match self.behaviours.oversize {
                    Some(bytes) => "x".repeat(bytes),
                    None => match args.get("text").and_then(Value::as_str) {
                        Some(text) => text.to_owned(),
                        None => {
                            return Reply::Error(INVALID_PARAMS, "echo needs text".into(), None);
                        }
                    },
                };
                Reply::Result(text_result(&text))
            }
            "add" => match (
                args.get("a").and_then(Value::as_i64),
                args.get("b").and_then(Value::as_i64),
            ) {
                (Some(a), Some(b)) => match a.checked_add(b) {
                    Some(sum) => Reply::Result(text_result(&sum.to_string())),
                    None => Reply::Error(INVALID_PARAMS, "integer overflow".into(), None),
                },
                _ => Reply::Error(INVALID_PARAMS, "add needs integers a and b".into(), None),
            },
            "slow" => {
                let Some(ms) = args.get("ms").and_then(Value::as_u64) else {
                    return Reply::Error(INVALID_PARAMS, "slow needs ms".into(), None);
                };
                Reply::Deferred(Box::pin(async move {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                    Reply::Result(text_result("done"))
                }))
            }
            "locate" => match args.get("region").and_then(Value::as_str) {
                Some(region) => Reply::Result(text_result(&format!("found in {region}"))),
                None => Reply::Error(INVALID_PARAMS, "locate needs region".into(), None),
            },
            "fail" => Reply::Result(json!({
                "content": [{"type": "text", "text": "tool failed"}],
                "isError": true,
            })),
            other => Reply::Error(INVALID_PARAMS, format!("unknown tool: {other}"), None),
        }
    }
}

fn is_common(method: &str) -> bool {
    matches!(
        method,
        "tools/list"
            | "tools/call"
            | "prompts/list"
            | "prompts/get"
            | "resources/list"
            | "resources/read"
    )
}

fn not_found(method: &str) -> Reply {
    Reply::Error(
        METHOD_NOT_FOUND,
        format!("method not found: {method}"),
        None,
    )
}

/// Adds `resultType: "complete"` (unless set) and, for cacheable results, `ttlMs` and
/// `cacheScope`.
fn modern_result(reply: Reply, cacheable: bool) -> Reply {
    match reply {
        Reply::Result(Value::Object(mut result)) => {
            result
                .entry("resultType")
                .or_insert_with(|| json!("complete"));
            if cacheable {
                result.insert("ttlMs".into(), json!(TTL_MS));
                result.insert("cacheScope".into(), json!("public"));
            }
            Reply::Result(Value::Object(result))
        }
        Reply::Deferred(future) => {
            Reply::Deferred(Box::pin(
                async move { modern_result(future.await, cacheable) },
            ))
        }
        other => other,
    }
}

fn reply_frame(id: &Value, reply: Reply) -> Value {
    match reply {
        Reply::Result(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Reply::Error(code, message, data) => error_frame(id, code, &message, data),
        Reply::Deferred(_) | Reply::Silent => {
            error_frame(id, -32603, "nested deferred reply", None)
        }
    }
}

pub(crate) fn error_frame(id: &Value, code: i64, message: &str, data: Option<Value>) -> Value {
    let mut error = json!({"code": code, "message": message});
    if let (Some(data), Some(object)) = (data, error.as_object_mut()) {
        object.insert("data".into(), data);
    }
    json!({"jsonrpc": "2.0", "id": id, "error": error})
}

fn capabilities() -> Value {
    json!({"tools": {"listChanged": true}, "prompts": {}, "resources": {}})
}

fn server_info() -> Value {
    json!({"name": "ac-fixture", "version": env!("CARGO_PKG_VERSION")})
}

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": {"type": "object", "properties": properties, "required": required},
    })
}

fn text_result(text: &str) -> Value {
    json!({"content": [{"type": "text", "text": text}]})
}

fn greet_prompt() -> Value {
    json!({
        "name": "greet",
        "description": "Greet someone",
        "arguments": [{"name": "name", "required": false}],
    })
}

fn prompts_get(params: &Value) -> Reply {
    match params.get("name").and_then(Value::as_str) {
        Some("greet") => {
            let who = params
                .pointer("/arguments/name")
                .and_then(Value::as_str)
                .unwrap_or("world");
            Reply::Result(json!({
                "messages": [{"role": "user", "content": {"type": "text", "text": format!("Say hello to {who}")}}],
            }))
        }
        _ => Reply::Error(INVALID_PARAMS, "unknown prompt".into(), None),
    }
}

fn readme_resource() -> Value {
    json!({"uri": "fixture://readme", "name": "readme", "mimeType": "text/plain"})
}

fn resources_read(params: &Value) -> Reply {
    match params.get("uri").and_then(Value::as_str) {
        Some("fixture://readme") => Reply::Result(json!({
            "contents": [{"uri": "fixture://readme", "mimeType": "text/plain", "text": "fixture readme"}],
        })),
        _ => Reply::Error(INVALID_PARAMS, "unknown resource".into(), None),
    }
}
