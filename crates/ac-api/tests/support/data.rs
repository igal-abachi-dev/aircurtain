//! A temporary trace store, a hub serving it, and helpers to fill it.

use std::{path::PathBuf, sync::Arc, time::Duration};

use ac_api::{AppState, dto::WsEvent};
use ac_engine::{FrameStatus, Origin, TraceEvent, telemetry::TelemetrySink};
use ac_proto::{Direction, Kind};
use ac_store::{SessionRow, Store, StoreMsg, StoreWriter, StoreWriterHandle};
use futures::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::Message;

use super::{Hub, Reply, request, request_body, start_state};

pub struct Db {
    pub _dir: tempfile::TempDir,
    pub path: PathBuf,
    pub writer: StoreWriterHandle,
    pub store: Arc<Store>,
}

pub fn db() -> Db {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("traces.db");
    let writer = StoreWriter::spawn(&path).unwrap();
    let store = Arc::new(Store::open(&path).unwrap());
    Db {
        _dir: dir,
        path,
        writer,
        store,
    }
}

impl Db {
    pub fn session(&self, id: &str, control: Option<(&str, &str)>) {
        let row = SessionRow {
            id: id.into(),
            name: Some("fixture".into()),
            mode: "wrap".into(),
            policy_mode: "dev".into(),
            control_addr: control.map(|(addr, _)| addr.into()),
            control_token: control.map(|(_, token)| token.into()),
            started_at: 1_000,
            ..SessionRow::default()
        };
        self.writer.control(StoreMsg::SessionUpsert(row)).unwrap();
    }

    /// A hold row (`status` pending, approved, ...) for `write_file` on `session`.
    pub fn hold(&self, id: &str, session: &str, status: &str) {
        let row = ac_store::HoldRow {
            id: id.into(),
            session_id: session.into(),
            status: status.into(),
            created_at: Some(1_500),
            expires_at: Some(121_500),
            detail: Some(
                serde_json::json!({"server": "fixture", "tool": "write_file",
                    "args": {"path": "/tmp/a"}, "rule": "write_file", "on_timeout": "deny"})
                .to_string(),
            ),
            ..ac_store::HoldRow::default()
        };
        self.writer.control(StoreMsg::HoldUpdate(row)).unwrap();
    }

    pub fn end(&self, id: &str) {
        self.writer
            .control(StoreMsg::SessionEnd {
                id: id.into(),
                ended_at: 2_000,
                exit_code: Some(0),
            })
            .unwrap();
    }

    pub fn frame(&self, session: &str, seq: u64, raw: &str) {
        self.writer.emit(trace(session, seq, raw));
    }

    pub fn flush(&self) {
        self.writer.flush(Duration::from_secs(10)).unwrap();
    }

    /// Stored frame ids, ascending.
    pub fn ids(&self) -> Vec<i64> {
        self.store
            .frames_since(0, 1000)
            .unwrap()
            .into_iter()
            .map(|f| f.id)
            .collect()
    }
}

pub fn trace(session: &str, seq: u64, raw: &str) -> TraceEvent {
    TraceEvent {
        session: Arc::from(session),
        seq,
        ts_us: 1_000 + i64::try_from(seq).unwrap(),
        dir: Direction::HostToServer,
        kind: Kind::Request,
        method: Some("tools/call".into()),
        rpc_id: Some(seq.to_string()),
        name: Some("query".into()),
        raw: bytes::Bytes::copy_from_slice(raw.as_bytes()),
        final_: None,
        status: FrameStatus::Allowed,
        origin: Origin::Live,
        findings: Vec::new(),
        latency_us: None,
        pair_hint: Some(seq.to_string()),
    }
}

/// A hub over `db` (the DB tail runs when `tail` is set).
pub async fn hub(db: &Db, tail: bool) -> Hub {
    let store = db.store.clone();
    let hub = start_state(|port| AppState::new(port).with_store(store)).await;
    if tail {
        hub.state
            .hub
            .spawn_tail(db.store.clone(), ac_api::ws::TAIL_PERIOD);
    }
    hub
}

impl Hub {
    pub fn host(&self) -> String {
        format!("127.0.0.1:{}", self.addr.port())
    }

    /// An authorized GET.
    pub async fn get(&self, path: &str) -> Reply {
        let auth = format!("Bearer {}", self.state.token);
        request(
            self.addr,
            "GET",
            path,
            &self.host(),
            &[("Authorization", &auth)],
        )
        .await
    }

    /// An authorized JSON POST.
    pub async fn post(&self, path: &str, body: &serde_json::Value) -> Reply {
        let auth = format!("Bearer {}", self.state.token);
        request_body(
            self.addr,
            "POST",
            path,
            &self.host(),
            &[
                ("Authorization", &auth),
                ("Content-Type", "application/json"),
            ],
            &body.to_string(),
        )
        .await
    }

    /// An authorized DELETE.
    pub async fn delete(&self, path: &str) -> Reply {
        let auth = format!("Bearer {}", self.state.token);
        request(
            self.addr,
            "DELETE",
            path,
            &self.host(),
            &[("Authorization", &auth)],
        )
        .await
    }

    /// An authenticated WebSocket, `ready` already read.
    pub async fn ws(&self) -> Ws {
        let url = format!("ws://127.0.0.1:{}/api/v1/stream", self.addr.port());
        let (mut socket, _) = tokio_tungstenite::connect_async(url).await.unwrap();
        let auth = serde_json::json!({"type":"auth","token":&*self.state.token});
        socket
            .send(Message::Text(auth.to_string().into()))
            .await
            .unwrap();
        let mut ws = Ws { socket };
        assert_eq!(ws.next().await, WsEvent::Ready);
        ws
    }
}

pub struct Ws {
    socket: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
}

impl Ws {
    /// Subscribes and waits for `subscribed`; returns the events before it (the backlog).
    pub async fn subscribe(&mut self, session: Option<&str>, since: Option<i64>) -> Vec<WsEvent> {
        let message = serde_json::json!({"type":"subscribe","session":session,"since":since});
        self.socket
            .send(Message::Text(message.to_string().into()))
            .await
            .unwrap();
        let mut backlog = Vec::new();
        loop {
            match self.next().await {
                WsEvent::Subscribed { .. } => return backlog,
                event => backlog.push(event),
            }
        }
    }

    pub async fn next(&mut self) -> WsEvent {
        loop {
            let message = tokio::time::timeout(Duration::from_secs(10), self.socket.next())
                .await
                .expect("no WebSocket event within 10 s")
                .unwrap()
                .unwrap();
            if let Message::Text(text) = message {
                return serde_json::from_str(&text).unwrap();
            }
        }
    }

    /// The next frame event's frame (other events are skipped).
    pub async fn next_frame(&mut self) -> ac_api::dto::FrameRowDto {
        loop {
            if let WsEvent::Frame { frame } = self.next().await {
                return frame;
            }
        }
    }

    /// No event within `wait`.
    pub async fn quiet(&mut self, wait: Duration) {
        let got = tokio::time::timeout(wait, self.socket.next()).await;
        assert!(got.is_err(), "unexpected event: {got:?}");
    }
}
