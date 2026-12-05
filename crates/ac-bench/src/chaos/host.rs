//! The bench's host: an in-memory client on the session's downstream channels. Requests
//! run concurrently (bursts), responses are routed by id, and a response that arrives
//! after the host cancelled its request is recorded as a late message.

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use ac_proto::{Direction, Frame, FrameMeta, Transport};
use ac_proxy::stdio::Inbound;
use bytes::Bytes;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

/// The modern protocol version the bench speaks.
pub const MODERN_VERSION: &str = "2026-07-28";
/// The legacy protocol version the bench offers in `initialize`.
pub const LEGACY_VERSION: &str = "2025-11-25";
/// How long a health probe may take (plan §11.1).
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Why a request got no response.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CallError {
    /// No response in time.
    #[error("no response within {0} ms")]
    Timeout(u128),
    /// The session ended (the server exited or the pipeline closed).
    #[error("the session ended")]
    Ended,
}

#[derive(Default)]
struct Shared {
    waiters: HashMap<u64, oneshot::Sender<Value>>,
    cancelled: HashSet<u64>,
    late: HashSet<u64>,
}

fn lock(shared: &Mutex<Shared>) -> std::sync::MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The bench's host side of one session.
#[derive(Clone)]
pub struct HostClient {
    inbox: mpsc::Sender<Inbound>,
    shared: Arc<Mutex<Shared>>,
    next_id: Arc<AtomicU64>,
    modern: Arc<AtomicBool>,
    ended: Arc<AtomicBool>,
}

impl std::fmt::Debug for HostClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostClient").finish_non_exhaustive()
    }
}

fn frame(value: Value) -> Frame {
    Frame::from_value(
        value,
        Direction::HostToServer,
        FrameMeta::new(0, Transport::Stdio),
    )
}

impl HostClient {
    /// A client on the session's inbox and output channel (from `DownLink::channels`).
    pub fn spawn(inbox: mpsc::Sender<Inbound>, mut out: mpsc::Receiver<Bytes>) -> Self {
        let client = Self {
            inbox,
            shared: Arc::default(),
            next_id: Arc::new(AtomicU64::new(0)),
            modern: Arc::default(),
            ended: Arc::default(),
        };
        let dispatcher = client.clone();
        tokio::spawn(async move {
            while let Some(chunk) = out.recv().await {
                let Ok(value) = serde_json::from_slice::<Value>(&chunk) else {
                    continue;
                };
                dispatcher.dispatch(value).await;
            }
            dispatcher.ended.store(true, Ordering::SeqCst);
            // Dropping the waiters wakes every caller with `Ended`.
            lock(&dispatcher.shared).waiters.clear();
        });
        client
    }

    async fn dispatch(&self, value: Value) {
        let id = value.get("id");
        if let Some(method) = value.get("method").and_then(Value::as_str) {
            // A server request: the bench offers no client capabilities.
            if let Some(id) = id {
                let reply = json!({"jsonrpc": "2.0", "id": id,
                    "error": {"code": -32601, "message": format!("the bench host does not handle {method}")}});
                let _ = self.inbox.send(Inbound::Frame(frame(reply))).await;
            }
            return;
        }
        let Some(id) = id.and_then(Value::as_u64) else {
            return;
        };
        let mut shared = lock(&self.shared);
        if let Some(waiter) = shared.waiters.remove(&id) {
            let _ = waiter.send(value);
        } else if shared.cancelled.contains(&id) {
            shared.late.insert(id);
        }
    }

    /// Whether the server speaks the modern era (set by [`Self::handshake`]).
    pub fn modern(&self) -> bool {
        self.modern.load(Ordering::SeqCst)
    }

    /// Whether the session ended.
    pub fn ended(&self) -> bool {
        self.ended.load(Ordering::SeqCst)
    }

    fn meta() -> Value {
        json!({
            "io.modelcontextprotocol/protocolVersion": MODERN_VERSION,
            "io.modelcontextprotocol/clientInfo": {"name": "aircurtain-bench", "version": env!("CARGO_PKG_VERSION")},
            "io.modelcontextprotocol/clientCapabilities": {},
        })
    }

    /// Sends a request and returns its id and a receiver for the response frame.
    pub async fn start(
        &self,
        method: &str,
        mut params: Value,
    ) -> Result<(u64, oneshot::Receiver<Value>), CallError> {
        if self.modern()
            && let Some(map) = params.as_object_mut()
        {
            map.insert("_meta".into(), Self::meta());
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        let (tx, rx) = oneshot::channel();
        lock(&self.shared).waiters.insert(id, tx);
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        if self.ended()
            || self
                .inbox
                .send(Inbound::Frame(frame(request)))
                .await
                .is_err()
        {
            lock(&self.shared).waiters.remove(&id);
            return Err(CallError::Ended);
        }
        Ok((id, rx))
    }

    /// Waits for a response started with [`Self::start`].
    pub async fn wait(
        &self,
        id: u64,
        rx: oneshot::Receiver<Value>,
        timeout: Duration,
    ) -> Result<Value, CallError> {
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(_)) => Err(CallError::Ended),
            Err(_) => {
                lock(&self.shared).waiters.remove(&id);
                Err(CallError::Timeout(timeout.as_millis()))
            }
        }
    }

    /// A request and its response frame.
    pub async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, CallError> {
        let (id, rx) = self.start(method, params).await?;
        self.wait(id, rx, timeout).await
    }

    /// Sends a notification.
    pub async fn notify(&self, method: &str, params: Value) -> Result<(), CallError> {
        let value = json!({"jsonrpc": "2.0", "method": method, "params": params});
        self.inbox
            .send(Inbound::Frame(frame(value)))
            .await
            .map_err(|_| CallError::Ended)
    }

    /// Cancels request `id` (`notifications/cancelled`); a response that still arrives
    /// counts as late.
    pub async fn cancel(&self, id: u64) -> Result<(), CallError> {
        {
            let mut shared = lock(&self.shared);
            shared.waiters.remove(&id);
            shared.cancelled.insert(id);
        }
        self.notify(
            "notifications/cancelled",
            json!({"requestId": id, "reason": "aircurtain bench chaos: cancel_midflight"}),
        )
        .await
    }

    /// Whether a response to cancelled request `id` arrived anyway.
    pub fn late(&self, id: u64) -> bool {
        lock(&self.shared).late.contains(&id)
    }

    /// `server/discover` (modern) or `initialize` + `notifications/initialized` (legacy).
    /// Returns the result.
    pub async fn handshake(&self, timeout: Duration) -> Result<Value, String> {
        self.modern.store(true, Ordering::SeqCst);
        let discover = self
            .request("server/discover", json!({}), timeout)
            .await
            .map_err(|e| format!("server/discover: {e}"))?;
        if let Some(result) = discover.get("result") {
            return Ok(result.clone());
        }
        self.modern.store(false, Ordering::SeqCst);
        let init = self
            .request(
                "initialize",
                json!({
                    "protocolVersion": LEGACY_VERSION,
                    "capabilities": {},
                    "clientInfo": {"name": "aircurtain-bench", "version": env!("CARGO_PKG_VERSION")},
                }),
                timeout,
            )
            .await
            .map_err(|e| format!("initialize: {e}"))?;
        let result = init.get("result").cloned().ok_or_else(|| {
            format!(
                "initialize failed: {}",
                init.get("error").unwrap_or(&Value::Null)
            )
        })?;
        self.notify("notifications/initialized", json!({}))
            .await
            .map_err(|e| e.to_string())?;
        Ok(result)
    }

    /// Every tool, following `nextCursor` (at most 100 pages).
    pub async fn list_tools(&self, timeout: Duration) -> Result<Vec<Value>, String> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..100 {
            let params = match &cursor {
                Some(cursor) => json!({"cursor": cursor}),
                None => json!({}),
            };
            let response = self
                .request("tools/list", params, timeout)
                .await
                .map_err(|e| format!("tools/list: {e}"))?;
            let result = response.get("result").ok_or_else(|| {
                format!(
                    "tools/list failed: {}",
                    response.get("error").unwrap_or(&Value::Null)
                )
            })?;
            if let Some(page) = result.get("tools").and_then(Value::as_array) {
                tools.extend(page.iter().cloned());
            }
            match result.get("nextCursor").and_then(Value::as_str) {
                Some(next) => cursor = Some(next.to_owned()),
                None => return Ok(tools),
            }
        }
        Err("tools/list: more than 100 pages".into())
    }

    /// The health probe: `server/discover` (modern) or `tools/list` (legacy) answered
    /// with a result within 5 s.
    pub async fn probe(&self) -> bool {
        let method = if self.modern() {
            "server/discover"
        } else {
            "tools/list"
        };
        matches!(
            self.request(method, json!({}), PROBE_TIMEOUT).await,
            Ok(response) if response.get("result").is_some()
        )
    }
}
