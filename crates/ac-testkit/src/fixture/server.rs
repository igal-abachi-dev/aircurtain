//! Request handling for both protocol eras.

use std::{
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
}

/// The fixture server state.
pub(crate) struct Server {
    era: Era,
    page_size: usize,
    behaviours: Behaviours,
    out: mpsc::Sender<Out>,
    state: Mutex<State>,
}

/// A handler's answer: a result or a JSON-RPC error.
enum Reply {
    Result(Value),
    Error(i64, String, Option<Value>),
    /// Slow work whose reply is produced later.
    Deferred(Pin<Box<dyn Future<Output = Reply> + Send + 'static>>),
}

impl Server {
    pub(crate) fn new(
        era: Era,
        page_size: usize,
        behaviours: Behaviours,
        out: mpsc::Sender<Out>,
    ) -> Self {
        Self {
            era,
            page_size,
            behaviours,
            out,
            state: Mutex::new(State::default()),
        }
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
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            // A response to something we asked, or garbage: nothing to answer.
            return Dispatch::Done;
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let Some(id) = message.get("id").cloned() else {
            self.notification(method, &params);
            return Dispatch::Done;
        };
        match self.request(method, &params) {
            Reply::Deferred(future) => {
                let server = Arc::clone(self);
                Dispatch::Spawn(Box::pin(async move {
                    let reply = future.await;
                    server.answer(&id, reply);
                }))
            }
            reply => {
                self.answer(&id, reply);
                Dispatch::Done
            }
        }
    }

    fn answer(&self, id: &Value, reply: Reply) {
        match reply {
            Reply::Result(result) => {
                self.send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
            }
            Reply::Error(code, message, data) => {
                self.send(error_frame(id, code, &message, data));
            }
            Reply::Deferred(_) => {
                self.send(error_frame(id, -32603, "nested deferred reply", None));
            }
        }
    }

    fn send(&self, frame: Value) {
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

    fn request(&self, method: &str, params: &Value) -> Reply {
        if self.era == Era::Modern {
            return Reply::Error(METHOD_NOT_FOUND, "modern era not served yet".into(), None);
        }
        if method == "initialize" {
            return self.initialize(params);
        }
        let known = matches!(
            method,
            "ping"
                | "tools/list"
                | "tools/call"
                | "prompts/list"
                | "prompts/get"
                | "resources/list"
                | "resources/read"
        );
        if !known {
            return Reply::Error(
                METHOD_NOT_FOUND,
                format!("method not found: {method}"),
                None,
            );
        }
        if method != "ping" && !self.state().initialized {
            return Reply::Error(NOT_INITIALIZED, "not initialized".into(), None);
        }
        match method {
            "ping" => Reply::Result(json!({})),
            "tools/list" => self.tools_list(params),
            "tools/call" => self.tools_call(params),
            "prompts/list" => Reply::Result(json!({"prompts": [greet_prompt()]})),
            "prompts/get" => prompts_get(params),
            "resources/list" => Reply::Result(json!({"resources": [readme_resource()]})),
            "resources/read" => resources_read(params),
            _ => Reply::Error(
                METHOD_NOT_FOUND,
                format!("method not found: {method}"),
                None,
            ),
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
        vec![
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
        ]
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
            "fail" => Reply::Result(json!({
                "content": [{"type": "text", "text": "tool failed"}],
                "isError": true,
            })),
            other => Reply::Error(INVALID_PARAMS, format!("unknown tool: {other}"), None),
        }
    }
}

fn error_frame(id: &Value, code: i64, message: &str, data: Option<Value>) -> Value {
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
