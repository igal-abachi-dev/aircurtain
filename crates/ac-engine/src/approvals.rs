//! Approvals (plan §15.6, §8.5 held rows, §20 HITL seam): a held `tools/call` waits for a
//! human decision.
//!
//! [`ApprovalBroker`] is the seam: v1 ships [`LocalUiBroker`] (decisions from the local
//! UI and CLI through the session's control endpoint); Slack or webhook brokers plug in
//! behind the same trait later. The broker owns the pending holds, writes their `holds`
//! rows through [`StoreControl`] and broadcasts [`HoldEvent`]s.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ac_proto::AcCode;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{broadcast, oneshot};

use crate::{
    finding::{Action, Finding, Layer, RuleId, Severity},
    telemetry::{HoldRow, StoreControl, StoreRecord},
    verdict::{Deny, DenyStyle, Hold, HoldReason, Resolution, Verdict},
};

/// The rule of an approval.
pub const RULE_APPROVED: &str = "hold_approved";
/// The rule of a user deny.
pub const RULE_DENIED: &str = "hold_denied";
/// The rule of a timeout deny.
pub const RULE_TIMEOUT: &str = "hold_timeout";

/// Extra time the broker waits past a hold's timeout before it marks the row
/// `timed_out`, so the pipeline's own timeout (which applies `on_timeout`) fires first.
const EXPIRY_GRACE: Duration = Duration::from_millis(100);

/// What a broker is asked to approve.
#[derive(Debug)]
pub struct ApprovalRequest {
    /// The session.
    pub session_id: String,
    /// The server name.
    pub server: String,
    /// The tool.
    pub tool: String,
    /// The call's arguments.
    pub args: Value,
    /// The whole request body, rebuilt with edited arguments on edit-and-approve.
    pub request: Value,
    /// The policy rule that asks for approval (the tool pattern).
    pub rule: RuleId,
    /// How long to wait.
    pub timeout: Duration,
    /// Applied on timeout (the policy's `on_timeout`, default deny).
    pub on_timeout: Verdict,
    /// How a deny is shaped (the policy's `deny_style`).
    pub deny_style: DenyStyle,
}

/// The HITL seam: turns a request into a [`Hold`] the pipeline parks on.
pub trait ApprovalBroker: Send + Sync {
    /// Registers the request and returns the hold to park on.
    fn request(&self, req: ApprovalRequest) -> Hold;
}

/// A human decision.
#[derive(Clone, Debug, PartialEq)]
pub enum Decision {
    /// Forward the call as it is.
    Approve,
    /// Answer with a policy deny.
    Deny,
    /// Forward with these arguments, after the whole pipeline checks them again.
    EditAndApprove(Value),
}

impl Decision {
    /// From the control endpoint's `{approve, edited_args}`.
    pub fn from_parts(approve: bool, edited_args: Option<Value>) -> Self {
        match (approve, edited_args) {
            (false, _) => Self::Deny,
            (true, Some(args)) => Self::EditAndApprove(args),
            (true, None) => Self::Approve,
        }
    }

    fn status(&self) -> &'static str {
        match self {
            Self::Approve => "approved",
            Self::Deny => "denied",
            Self::EditAndApprove(_) => "edited",
        }
    }
}

/// Why a decision couldn't be applied.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum DecideError {
    /// No pending hold has that id (decided, timed out, cancelled or never existed).
    #[error("no pending hold {0}")]
    Unknown(String),
    /// The edited arguments aren't a JSON object.
    #[error("edited arguments must be a JSON object")]
    BadArgs,
    /// The edited arguments still hold a redaction placeholder that can't be mapped back
    /// to the original value (text was changed around a redacted secret, or the value has
    /// no original at that place).
    #[error(
        "edited arguments still contain a redacted placeholder at {0}: leave it exactly as shown to keep the original value, or replace the whole value"
    )]
    Placeholder(String),
}

/// What redaction puts in place of a secret key's value (plan §9.6); secrets inside a
/// string become `[REDACTED:<kind>]` ([`crate::secrets::redact`]).
pub const REDACTED: &str = "[REDACTED]";

/// The approver edits the stored copy of a held call's arguments, which is redacted, and
/// sends the whole object back. Every placeholder that is left as shown means "keep the
/// original value", so it is mapped back here; forwarding the placeholder text would
/// replace the real secret. A value the approver did replace is kept as typed.
fn restore_redacted(
    edited: Value,
    original: Option<&Value>,
    at: &str,
) -> Result<Value, DecideError> {
    match edited {
        Value::String(text) if text == REDACTED => original
            .cloned()
            .ok_or_else(|| DecideError::Placeholder(at.to_owned())),
        Value::String(text) if text.contains("[REDACTED:") => match original {
            Some(Value::String(was)) if crate::secrets::redact(was).as_deref() == Some(&text) => {
                Ok(Value::String(was.clone()))
            }
            _ => Err(DecideError::Placeholder(at.to_owned())),
        },
        Value::Object(map) => map
            .into_iter()
            .map(|(key, value)| {
                let child = original.and_then(|o| o.get(&key));
                let path = format!("{at}.{key}");
                restore_redacted(value, child, &path).map(|value| (key, value))
            })
            .collect::<Result<serde_json::Map<_, _>, _>>()
            .map(Value::Object),
        Value::Array(items) => items
            .into_iter()
            .enumerate()
            .map(|(index, value)| {
                let child = original.and_then(|o| o.get(index));
                restore_redacted(value, child, &format!("{at}[{index}]"))
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        other => Ok(other),
    }
}

/// A change to the pending holds.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HoldEvent {
    /// A call is waiting.
    HoldPending {
        /// The hold.
        hold_id: String,
        /// The session.
        session_id: String,
        /// The server.
        server: String,
        /// The tool.
        tool: String,
        /// The rule that asked.
        rule: String,
        /// Microseconds since the epoch.
        expires_at: i64,
    },
    /// A hold was decided.
    HoldResolved {
        /// The hold.
        hold_id: String,
        /// The session.
        session_id: String,
        /// `approved`, `edited`, `denied`, `timed_out` or `cancelled`.
        decision: String,
    },
}

struct Pending {
    row: HoldRow,
    request: Value,
    deny_style: DenyStyle,
    tx: oneshot::Sender<Resolution>,
}

struct Inner {
    pending: Mutex<HashMap<String, Pending>>,
    store: Arc<dyn StoreControl>,
    events: broadcast::Sender<HoldEvent>,
}

/// The local broker: decisions arrive through [`LocalUiBroker::decide`] (the session's
/// control endpoint, fed by the hub API and `aircurtain approve`/`deny`).
#[derive(Clone)]
pub struct LocalUiBroker {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for LocalUiBroker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalUiBroker")
            .field("pending", &self.pending_ids().len())
            .finish()
    }
}

impl LocalUiBroker {
    /// A broker that records holds through `store`.
    pub fn new(store: Arc<dyn StoreControl>) -> Self {
        let (events, _) = broadcast::channel(256);
        Self {
            inner: Arc::new(Inner {
                pending: Mutex::new(HashMap::new()),
                store,
                events,
            }),
        }
    }

    /// Hold events from now on.
    pub fn subscribe(&self) -> broadcast::Receiver<HoldEvent> {
        self.inner.events.subscribe()
    }

    /// The pending hold ids.
    pub fn pending_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.lock().keys().cloned().collect();
        ids.sort();
        ids
    }

    /// Applies a decision. `by` names who decided (`ui`, `cli`).
    pub fn decide(&self, id: &str, decision: Decision, by: &str) -> Result<(), DecideError> {
        if let Decision::EditAndApprove(args) = &decision
            && !args.is_object()
        {
            return Err(DecideError::BadArgs);
        }
        let decision = match decision {
            Decision::EditAndApprove(args) => {
                let original = self
                    .lock()
                    .get(id)
                    .map(|p| p.request.pointer("/params/arguments").cloned())
                    .ok_or_else(|| DecideError::Unknown(id.to_owned()))?;
                Decision::EditAndApprove(restore_redacted(args, original.as_ref(), "arguments")?)
            }
            other => other,
        };
        let edited = match &decision {
            Decision::EditAndApprove(args) => Some(args.to_string()),
            _ => None,
        };
        let pending = self
            .finish(id, decision.status(), Some(by), edited)
            .ok_or_else(|| DecideError::Unknown(id.to_owned()))?;
        let resolution = match decision {
            Decision::Approve => Resolution {
                verdict: Verdict::Allow,
                findings: vec![approved(by, false)],
                restart: None,
            },
            Decision::Deny => Verdict::Deny(
                Deny::new(AcCode::PolicyDenied, RULE_DENIED, "denied by user")
                    .style(pending.deny_style),
            )
            .into(),
            Decision::EditAndApprove(args) => {
                let mut body = pending.request.clone();
                if let Some(params) = body.get_mut("params").and_then(Value::as_object_mut) {
                    params.insert("arguments".to_owned(), args);
                }
                Resolution {
                    verdict: Verdict::Allow,
                    findings: vec![approved(by, true)],
                    restart: Some(body),
                }
            }
        };
        pending
            .tx
            .send(resolution)
            .map_err(|_| DecideError::Unknown(id.to_owned()))
    }

    /// The host cancelled the held request: forget it and mark the row `cancelled`.
    /// True when it was pending.
    pub fn cancel(&self, id: &str) -> bool {
        self.finish(id, "cancelled", None, None).is_some()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Pending>> {
        self.inner
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Removes a pending hold, writes its final row and emits `hold_resolved`.
    fn finish(
        &self,
        id: &str,
        status: &str,
        by: Option<&str>,
        edited_args: Option<String>,
    ) -> Option<Pending> {
        let mut pending = self.lock().remove(id)?;
        pending.row.status = status.to_owned();
        pending.row.decided_by = by.map(str::to_owned);
        pending.row.decided_at = Some(now_us());
        pending.row.edited_args = edited_args;
        self.write(pending.row.clone());
        let _ = self.inner.events.send(HoldEvent::HoldResolved {
            hold_id: id.to_owned(),
            session_id: pending.row.session_id.clone(),
            decision: status.to_owned(),
        });
        Some(pending)
    }

    /// Records a row: without waiting when there is room, else off the async runtime.
    fn write(&self, row: HoldRow) {
        let store = self.inner.store.clone();
        let rec = StoreRecord::Hold(Box::new(row));
        if store.try_record(rec.clone()) {
            return;
        }
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                handle.spawn_blocking(move || store.record(rec));
            }
            Err(_) => {
                store.record(rec);
            }
        }
    }
}

fn approved(by: &str, edited: bool) -> Finding {
    let what = if edited {
        "approved with edited arguments"
    } else {
        "approved"
    };
    Finding::new(
        Layer::Callout,
        RULE_APPROVED,
        Severity::Info,
        Action::Allowed,
        format!("{what} by {by}"),
    )
}

impl ApprovalBroker for LocalUiBroker {
    fn request(&self, req: ApprovalRequest) -> Hold {
        let ApprovalRequest {
            session_id,
            server,
            tool,
            args,
            request,
            rule,
            timeout,
            on_timeout,
            deny_style,
        } = req;
        let on_timeout_label = if matches!(on_timeout, Verdict::Allow) {
            "allow"
        } else {
            "deny"
        };
        let (hold, tx) = Hold::new(
            timeout,
            on_timeout,
            HoldReason::Approval { rule: rule.clone() },
        );
        let id = hold.id.to_string();
        let created_at = now_us();
        let expires_at =
            created_at.saturating_add(i64::try_from(timeout.as_micros()).unwrap_or(i64::MAX));
        let row = HoldRow {
            id: id.clone(),
            frame_id: None,
            session_id: session_id.clone(),
            status: "pending".to_owned(),
            decided_by: None,
            decided_at: None,
            edited_args: None,
            created_at: Some(created_at),
            expires_at: Some(expires_at),
            detail: Some(
                json!({
                    "server": server,
                    "tool": tool,
                    "args": args,
                    "rule": rule.to_string(),
                    "on_timeout": on_timeout_label,
                })
                .to_string(),
            ),
        };
        self.write(row.clone());
        self.lock().insert(
            id.clone(),
            Pending {
                row,
                request,
                deny_style,
                tx,
            },
        );
        let _ = self.inner.events.send(HoldEvent::HoldPending {
            hold_id: id.clone(),
            session_id,
            server,
            tool,
            rule: rule.to_string(),
            expires_at,
        });
        // Mark the row once the pipeline has applied its timeout verdict.
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let broker = self.clone();
            handle.spawn(async move {
                tokio::time::sleep(timeout.saturating_add(EXPIRY_GRACE)).await;
                broker.finish(&id, "timed_out", None, None);
            });
        }
        hold
    }
}

fn now_us() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_micros()).unwrap_or(i64::MAX))
}
