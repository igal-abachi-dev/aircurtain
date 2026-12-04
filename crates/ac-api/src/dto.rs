//! The API's wire types (plan §7.6, §12.2). `cargo xtask gen-ts` turns them into
//! `ui/src/lib/api/types.ts`; the UI never hand-writes these shapes.
//!
//! Store rows are converted here, so the API controls what leaves the process: a
//! session's `control_token` never does.

use ac_store::{FindingRow, FrameDetail, FrameRow, Page, SessionRow};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

/// Parses stored JSON text; text that isn't JSON is kept as a string.
fn json_text(text: Option<String>) -> Option<Value> {
    text.map(|t| serde_json::from_str(&t).unwrap_or(Value::String(t)))
}

/// One session (`GET /api/v1/sessions`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionDto {
    /// ULID.
    pub id: String,
    /// The server name.
    pub name: Option<String>,
    /// `wrap`, `bridge`, `proxy` or `bench`.
    pub mode: String,
    /// `dev`, `policy`, `locked` or `monitor`.
    pub policy_mode: String,
    /// Downstream transport.
    pub down_transport: Option<String>,
    /// Upstream transport.
    pub up_transport: Option<String>,
    /// The upstream command or URL, redacted.
    pub upstream: Option<String>,
    /// `legacy` or `modern`.
    pub era: Option<String>,
    /// The negotiated version.
    pub protocol_version: Option<String>,
    /// The client's `clientInfo`.
    #[ts(type = "unknown")]
    pub client_info: Option<Value>,
    /// The server's `serverInfo`.
    #[ts(type = "unknown")]
    pub server_info: Option<Value>,
    /// The proxy's process id.
    pub pid: Option<i64>,
    /// Still running.
    pub live: bool,
    /// Live and reachable for live replay (it registered a control endpoint).
    pub replayable: bool,
    /// `--unsafe-*` flags in effect.
    #[ts(type = "unknown")]
    pub unsafe_flags: Option<Value>,
    /// Microseconds since the epoch.
    pub started_at: i64,
    /// Microseconds since the epoch; `null` while live.
    pub ended_at: Option<i64>,
    /// The upstream's exit code.
    pub exit_code: Option<i64>,
}

impl From<SessionRow> for SessionDto {
    fn from(row: SessionRow) -> Self {
        let live = row.ended_at.is_none();
        Self {
            replayable: live && row.control_addr.is_some(),
            live,
            id: row.id,
            name: row.name,
            mode: row.mode,
            policy_mode: row.policy_mode,
            down_transport: row.down_transport,
            up_transport: row.up_transport,
            upstream: row.upstream,
            era: row.era,
            protocol_version: row.protocol_version,
            client_info: json_text(row.client_info),
            server_info: json_text(row.server_info),
            pid: row.pid,
            unsafe_flags: json_text(row.unsafe_flags),
            started_at: row.started_at,
            ended_at: row.ended_at,
            exit_code: row.exit_code,
        }
    }
}

/// One frame in a listing (no payloads).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FrameRowDto {
    /// Monotonic id.
    pub id: i64,
    /// The session.
    pub session_id: String,
    /// Per-session sequence number.
    pub seq: i64,
    /// Microseconds since the epoch.
    pub ts_us: i64,
    /// `host_to_server` or `server_to_host`.
    pub direction: String,
    /// `request`, `notification`, `response`, `error_response`, `batch` or `invalid`.
    pub kind: String,
    /// The method.
    pub method: Option<String>,
    /// The JSON-RPC id, as JSON text.
    pub rpc_id: Option<String>,
    /// Tool, prompt or URI.
    pub name: Option<String>,
    /// What happened.
    pub status: String,
    /// `live`, `replay`, `mock`, …
    pub origin: String,
    /// The linked request or response.
    pub pair_id: Option<i64>,
    /// Response latency in microseconds.
    pub latency_us: Option<i64>,
    /// The original payload size in bytes.
    pub size: i64,
}

impl From<FrameRow> for FrameRowDto {
    fn from(row: FrameRow) -> Self {
        Self {
            id: row.id,
            session_id: row.session_id,
            seq: row.seq,
            ts_us: row.ts_us,
            direction: row.direction,
            kind: row.kind,
            method: row.method,
            rpc_id: row.rpc_id,
            name: row.name,
            status: row.status,
            origin: row.origin,
            pair_id: row.pair_id,
            latency_us: row.latency_us,
            size: row.size,
        }
    }
}

/// A page of frames, newest first (`GET /api/v1/frames`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FramePageDto {
    /// The frames.
    pub items: Vec<FrameRowDto>,
    /// Pass as `before` for the next page; `null` on the last page.
    pub next_before: Option<i64>,
}

impl From<Page<FrameRow>> for FramePageDto {
    fn from(page: Page<FrameRow>) -> Self {
        Self {
            items: page.items.into_iter().map(Into::into).collect(),
            next_before: page.next_before,
        }
    }
}

/// One finding.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FindingDto {
    /// ULID.
    pub id: String,
    /// The frame.
    pub frame_id: Option<i64>,
    /// The session.
    pub session_id: String,
    /// `floor`, `policy`, `callout` or `internal`.
    pub layer: String,
    /// The rule.
    pub rule: String,
    /// `info` … `critical`.
    pub severity: String,
    /// What happened.
    pub action: String,
    /// Human-readable text.
    pub message: String,
    /// Rule-specific detail.
    #[ts(type = "unknown")]
    pub detail: Option<Value>,
}

impl From<FindingRow> for FindingDto {
    fn from(row: FindingRow) -> Self {
        Self {
            id: row.id,
            frame_id: row.frame_id,
            session_id: row.session_id,
            layer: row.layer,
            rule: row.rule,
            severity: row.severity,
            action: row.action,
            message: row.message,
            detail: json_text(row.detail),
        }
    }
}

/// One frame with its payloads, its pair and its findings (`GET /api/v1/frames/{id}`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct FrameDetailDto {
    /// The listing columns.
    pub frame: FrameRowDto,
    /// The redacted (possibly truncated) ingress bytes, as text.
    pub raw: String,
    /// `raw` parsed, when it is complete JSON.
    #[ts(type = "unknown")]
    pub body: Option<Value>,
    /// The redacted bytes actually sent, when they differed.
    #[serde(rename = "final")]
    #[ts(rename = "final")]
    pub final_: Option<String>,
    /// The linked request or response.
    pub pair: Option<FrameRowDto>,
    /// Findings, in insertion order.
    pub findings: Vec<FindingDto>,
}

impl From<FrameDetail> for FrameDetailDto {
    fn from(detail: FrameDetail) -> Self {
        Self {
            frame: detail.row.into(),
            body: serde_json::from_slice(&detail.raw).ok(),
            raw: String::from_utf8_lossy(&detail.raw).into_owned(),
            final_: detail
                .final_
                .map(|bytes| String::from_utf8_lossy(&bytes).into_owned()),
            pair: detail.pair.map(Into::into),
            findings: detail.findings.into_iter().map(Into::into).collect(),
        }
    }
}

/// Where a replay runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ReplayTarget {
    /// Through the live session (`ControlEndpoint`).
    #[default]
    Live,
    /// In a fresh sandboxed upstream.
    Sandbox,
}

/// `POST /api/v1/sessions/{id}/replay`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ReplayRequestDto {
    /// The recorded frame this replays (linked in the trace).
    #[serde(default)]
    pub frame_id: Option<i64>,
    /// The (possibly edited) JSON-RPC request.
    #[ts(type = "unknown")]
    pub request: Value,
    /// Where it runs.
    #[serde(default)]
    pub target: ReplayTarget,
}

/// The replay's answer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ReplayResponseDto {
    /// The id the replayed request carried upstream.
    #[ts(type = "string | number | null")]
    pub synthetic_id: Option<Value>,
    /// The upstream's response frame.
    #[ts(type = "unknown")]
    pub response: Value,
    /// The process that answered (sandbox replays).
    pub pid: Option<u32>,
}

/// Every API error body.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ApiError {
    /// Human-readable text.
    pub error: String,
    /// A stable machine code.
    pub code: String,
}

/// Client → hub WebSocket messages.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export)]
pub enum WsClientMessage {
    /// The first message: the API token.
    Auth {
        /// The token.
        token: String,
    },
    /// Which events to stream, and the backlog to send first.
    Subscribe {
        /// One session, or `null` for all.
        #[serde(default)]
        session: Option<String>,
        /// Send stored frames with ids above this first.
        #[serde(default)]
        since: Option<i64>,
    },
}

/// Hub → client WebSocket events.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export)]
pub enum WsEvent {
    /// Authenticated; send `subscribe`.
    Ready,
    /// The backlog has been sent; live events follow.
    Subscribed {
        /// The highest frame id considered so far.
        last: i64,
    },
    /// A stored frame.
    Frame {
        /// The frame.
        frame: FrameRowDto,
    },
    /// A finding.
    Finding {
        /// The finding.
        finding: FindingDto,
    },
    /// A session started (or changed).
    SessionUp {
        /// The session.
        session: Box<SessionDto>,
    },
    /// A session ended.
    SessionDown {
        /// The session.
        session_id: String,
        /// Microseconds since the epoch.
        ended_at: Option<i64>,
        /// The upstream's exit code.
        exit_code: Option<i64>,
    },
    /// A call waits for approval.
    HoldPending {
        /// The hold.
        hold_id: String,
        /// The session.
        session_id: String,
        /// The held frame.
        frame_id: Option<i64>,
        /// What is waiting.
        summary: String,
    },
    /// A hold was decided.
    HoldResolved {
        /// The hold.
        hold_id: String,
        /// The session.
        session_id: String,
        /// `approved`, `denied` or `expired`.
        decision: String,
    },
    /// A server's catalog changed.
    CatalogChanged {
        /// The server.
        server: String,
        /// `tools`, `prompts` or `resources`.
        kind: String,
    },
    /// Locked mode blocked a catalog drift.
    LockAlert {
        /// The session.
        session_id: String,
        /// What drifted.
        message: String,
    },
    /// The policy file was reloaded.
    PolicyReloaded {
        /// It compiled and is in effect.
        ok: bool,
        /// The error, when it didn't.
        message: Option<String>,
    },
    /// Events were lost; the stream continues after a DB re-read.
    Dropped {
        /// How many.
        n: u64,
    },
}

impl WsEvent {
    /// The session an event belongs to, for subscription filters (`None`: everyone's).
    pub fn session_id(&self) -> Option<&str> {
        match self {
            Self::Frame { frame } => Some(&frame.session_id),
            Self::Finding { finding } => Some(&finding.session_id),
            Self::SessionUp { session } => Some(&session.id),
            Self::SessionDown { session_id, .. }
            | Self::HoldPending { session_id, .. }
            | Self::HoldResolved { session_id, .. }
            | Self::LockAlert { session_id, .. } => Some(session_id),
            Self::Ready
            | Self::Subscribed { .. }
            | Self::CatalogChanged { .. }
            | Self::PolicyReloaded { .. }
            | Self::Dropped { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ws_event_wire_shape() {
        let event = WsEvent::Dropped { n: 3 };
        assert_eq!(
            serde_json::to_value(&event).unwrap(),
            serde_json::json!({"type":"dropped","n":3})
        );
        let message: WsClientMessage =
            serde_json::from_str(r#"{"type":"subscribe","session":null,"since":4}"#).unwrap();
        assert_eq!(
            message,
            WsClientMessage::Subscribe {
                session: None,
                since: Some(4)
            }
        );
    }

    #[test]
    fn session_dto_hides_control_token() {
        let row = SessionRow {
            id: "s".into(),
            mode: "wrap".into(),
            policy_mode: "dev".into(),
            control_addr: Some("127.0.0.1:1".into()),
            control_token: Some("secret".into()),
            client_info: Some(r#"{"name":"c"}"#.into()),
            ..SessionRow::default()
        };
        let dto = SessionDto::from(row);
        assert!(dto.live && dto.replayable);
        assert_eq!(dto.client_info, Some(serde_json::json!({"name":"c"})));
        assert!(!serde_json::to_string(&dto).unwrap().contains("secret"));
    }
}
