//! `ChaosCallout` (plan §11.1, the `wrap --chaos` column): message-level faults toward
//! the host, so a host's (agent's) resilience can be tested against a real server.
//!
//! Faults, on `tools/call`, `resources/read` and `prompts/get` requests:
//! - `error_rate { p, kind }`: answer the host with an error instead of forwarding
//!   (`rpc_error`, `tool_error`, or `http_429`, which over stdio is an RPC error naming
//!   the 429 and its `Retry-After`);
//! - `latency { p, ms: [min, max] }`: hold the request for a seeded delay;
//! - `timeout { p }`: forward the request but never deliver its answer;
//! - `reorder { p }`: hold the request for a seeded delay of up to
//!   [`REORDER_WINDOW_MS`], so answers come back in another order;
//!
//! and on server notifications: `drop_notification { p }`.
//!
//! Every decision is `sha256("{seed}:{key}:{fault}")` → a number in `[0, 1)`, where the
//! key is the request's method and id (or the notification's ordinal), so a run is
//! repeatable per seed. Duplicated responses and byte-level faults live in the stdout
//! writer (they need the bytes).

use std::{
    collections::HashSet,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use ac_proto::{
    Direction, Method, RpcId,
    event::{ClientRequest, Notification, ServerResult},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::oneshot;

use crate::{
    FrameCtx, Hook, HookSet, Interceptor, Interest, Stage, Verdict,
    finding::{Action, Finding, Layer, Severity},
    verdict::{Deny, DenyStyle, Hold, HoldReason, Resolution},
};

/// The rule id of every chaos finding.
pub const RULE_CHAOS: &str = "chaos";
/// The JSON-RPC code of an injected error.
pub const CHAOS_ERROR_CODE: i32 = -32603;
/// The JSON-RPC code standing in for an HTTP 429 on a stdio downstream.
pub const CHAOS_429_CODE: i32 = -32029;
/// The longest `reorder` delay.
pub const REORDER_WINDOW_MS: u64 = 50;

/// `error_rate.kind`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChaosErrorKind {
    /// A JSON-RPC error response.
    #[default]
    RpcError,
    /// A result with `isError: true`.
    ToolError,
    /// HTTP 429 with `Retry-After` (an RPC error naming it over stdio).
    Http429,
}

/// A fault with a probability and parameters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ErrorRate {
    /// Probability per request.
    pub p: f64,
    /// What to answer.
    #[serde(default)]
    pub kind: ChaosErrorKind,
}

/// `latency { p, ms: [min, max] }`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LatencyFault {
    /// Probability per request.
    pub p: f64,
    /// The delay range in milliseconds.
    pub ms: [u64; 2],
}

/// The host-directed faults of one profile.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ChaosProfile {
    /// `error_rate`.
    pub error_rate: Option<ErrorRate>,
    /// `latency`.
    pub latency: Option<LatencyFault>,
    /// `timeout`: probability per request.
    pub timeout: Option<f64>,
    /// `drop_notification`: probability per server notification.
    pub drop_notification: Option<f64>,
    /// `reorder`: probability per request.
    pub reorder: Option<f64>,
}

/// `sha256("{seed}:{key}:{fault}")` as a number in `[0, 1)` and its raw 64 bits.
pub fn draw(seed: u64, key: &str, fault: &str) -> (f64, u64) {
    let digest = Sha256::digest(format!("{seed}:{key}:{fault}").as_bytes());
    let mut bytes = [0_u8; 8];
    for (to, from) in bytes.iter_mut().zip(digest.iter()) {
        *to = *from;
    }
    let raw = u64::from_le_bytes(bytes);
    // 53 bits of mantissa.
    ((raw >> 11) as f64 / (1_u64 << 53) as f64, raw)
}

fn hit(seed: u64, key: &str, fault: &str, p: f64) -> bool {
    draw(seed, key, fault).0 < p
}

fn between(seed: u64, key: &str, fault: &str, [lo, hi]: [u64; 2]) -> u64 {
    if hi <= lo {
        return lo;
    }
    let (_, raw) = draw(seed, key, &format!("{fault}.ms"));
    lo + raw % (hi - lo + 1)
}

/// Injects the profile's faults toward the host.
pub struct ChaosCallout {
    profile: ChaosProfile,
    seed: u64,
    /// Requests whose answer is swallowed (`timeout`).
    swallow: Mutex<HashSet<RpcId>>,
    /// Senders of pending latency holds (kept so the hold runs to its timer).
    timers: Mutex<Vec<oneshot::Sender<Resolution>>>,
    notifications: AtomicU64,
}

impl std::fmt::Debug for ChaosCallout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChaosCallout")
            .field("profile", &self.profile)
            .field("seed", &self.seed)
            .finish_non_exhaustive()
    }
}

fn finding(action: Action, message: String) -> Finding {
    Finding::new(Layer::Callout, RULE_CHAOS, Severity::Info, action, message)
}

impl ChaosCallout {
    /// The faults of `profile`, decided from `seed`.
    pub fn new(profile: ChaosProfile, seed: u64) -> Self {
        Self {
            profile,
            seed,
            swallow: Mutex::default(),
            timers: Mutex::default(),
            notifications: AtomicU64::new(0),
        }
    }

    fn targeted(method: &Method) -> bool {
        matches!(
            method,
            Method::ToolsCall | Method::ResourcesRead | Method::PromptsGet
        )
    }

    fn delay(&self, ms: u64, why: &str) -> Verdict {
        let (hold, tx) = Hold::new(
            Duration::from_millis(ms),
            Verdict::Allow,
            HoldReason::Async(format!("chaos {why} {ms} ms")),
        );
        let mut timers = self.timers.lock().unwrap_or_else(PoisonError::into_inner);
        timers.retain(|t| !t.is_closed());
        timers.push(tx);
        Verdict::Hold(hold)
    }
}

impl Interceptor for ChaosCallout {
    fn name(&self) -> &'static str {
        "chaos"
    }

    fn stage(&self) -> Stage {
        Stage::Callout
    }

    fn interest(&self) -> Interest {
        Interest::hooks(
            HookSet::from(Hook::ClientRequest)
                .with(Hook::ServerResult)
                .with(Hook::Notification),
        )
    }

    fn on_client_request(&self, cx: &mut FrameCtx, ev: &ClientRequest<'_>) -> Verdict {
        if !Self::targeted(ev.method) {
            return Verdict::Allow;
        }
        let key = format!("{}:{}", ev.method, ev.id);
        let seed = self.seed;
        if let Some(rate) = &self.profile.error_rate
            && hit(seed, &key, "error_rate", rate.p)
        {
            let (deny, what) = match rate.kind {
                ChaosErrorKind::RpcError => (
                    Deny::new(
                        CHAOS_ERROR_CODE,
                        RULE_CHAOS,
                        "aircurtain chaos: injected error",
                    ),
                    "rpc_error",
                ),
                ChaosErrorKind::ToolError => (
                    Deny::new(
                        CHAOS_ERROR_CODE,
                        RULE_CHAOS,
                        "aircurtain chaos: injected tool error",
                    )
                    .style(DenyStyle::ToolError),
                    "tool_error",
                ),
                ChaosErrorKind::Http429 => (
                    Deny::new(
                        CHAOS_429_CODE,
                        RULE_CHAOS,
                        "aircurtain chaos: HTTP 429 Too Many Requests (Retry-After: 1)",
                    ),
                    "http_429",
                ),
            };
            cx.add(finding(Action::Denied, format!("error_rate: {what}")));
            return Verdict::Deny(deny);
        }
        if let Some(p) = self.profile.timeout
            && hit(seed, &key, "timeout", p)
        {
            self.swallow
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(ev.id.clone());
            cx.add(finding(
                Action::Annotated,
                "timeout: forwarded; the answer will not be delivered".into(),
            ));
            return Verdict::Allow;
        }
        if let Some(latency) = &self.profile.latency
            && hit(seed, &key, "latency", latency.p)
        {
            let ms = between(seed, &key, "latency", latency.ms);
            cx.add(finding(Action::Held, format!("latency: {ms} ms")));
            return self.delay(ms, "latency");
        }
        if let Some(p) = self.profile.reorder
            && hit(seed, &key, "reorder", p)
        {
            let ms = between(seed, &key, "reorder", [0, REORDER_WINDOW_MS]);
            cx.add(finding(Action::Held, format!("reorder: {ms} ms")));
            return self.delay(ms, "reorder");
        }
        Verdict::Allow
    }

    fn on_server_result(&self, cx: &mut FrameCtx, ev: &ServerResult<'_>) -> Verdict {
        let Some(id) = ev.id else {
            return Verdict::Allow;
        };
        let swallowed = self
            .swallow
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
        if !swallowed {
            return Verdict::Allow;
        }
        cx.add(finding(Action::Dropped, "timeout: answer dropped".into()));
        Verdict::Deny(
            Deny::new(CHAOS_ERROR_CODE, RULE_CHAOS, "aircurtain chaos: timeout")
                .style(DenyStyle::Drop),
        )
    }

    fn on_notification(&self, cx: &mut FrameCtx, ev: &Notification<'_>) -> Verdict {
        let Some(p) = self.profile.drop_notification else {
            return Verdict::Allow;
        };
        if ev.dir != Direction::ServerToHost {
            return Verdict::Allow;
        }
        let n = self.notifications.fetch_add(1, Ordering::SeqCst);
        if !hit(self.seed, &format!("note:{n}"), "drop_notification", p) {
            return Verdict::Allow;
        }
        cx.add(finding(
            Action::Dropped,
            format!("drop_notification: {}", ev.method),
        ));
        Verdict::Deny(
            Deny::new(
                CHAOS_ERROR_CODE,
                RULE_CHAOS,
                "aircurtain chaos: notification dropped",
            )
            .style(DenyStyle::Drop),
        )
    }
}
