//! Verdicts: what an interceptor decides about a frame (plan §7.2).

use std::{fmt, time::Duration};

use serde_json::Value;
use tokio::sync::oneshot;
use ulid::Ulid;

use crate::finding::{Finding, RuleId};

/// An interceptor's decision.
#[derive(Debug)]
pub enum Verdict {
    /// Continue unchanged.
    Allow,
    /// Replace the body; later interceptors see the new body and FloorPost re-validates it.
    Mutate(Value),
    /// Stop and answer the sender with an error (notifications are dropped).
    Deny(Deny),
    /// Stop and answer the sender with this `result` (mocks).
    Respond(Value),
    /// Park the frame until the hold resolves (requests only, plan §4.4 rule 4).
    Hold(Hold),
}

impl Verdict {
    /// A JSON-RPC error deny (`DenyStyle::RpcError`).
    pub fn deny(code: impl Into<i32>, rule: impl Into<RuleId>, message: impl Into<String>) -> Self {
        Self::Deny(Deny::new(code, rule, message))
    }

    /// True for `Allow`.
    pub fn is_allow(&self) -> bool {
        matches!(self, Self::Allow)
    }

    /// A short name for logs and findings.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Mutate(_) => "mutate",
            Self::Deny(_) => "deny",
            Self::Respond(_) => "respond",
            Self::Hold(_) => "hold",
        }
    }
}

/// How a deny is delivered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum DenyStyle {
    /// For `tools/call`: a successful result with `isError: true`, so the LLM can read the
    /// reason and self-correct. Other frames fall back to `RpcError`.
    ToolError,
    /// A JSON-RPC error response.
    #[default]
    RpcError,
    /// No reply at all; the frame is dropped (unsolicited responses, id-less invalid
    /// frames). An addition to plan §7.2.
    Drop,
}

/// A deny. `code` is an `i32` rather than `AcCode` (a refinement of plan §7.2) so the floor
/// can also use the JSON-RPC codes `-32600` and `-32603`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Deny {
    /// The JSON-RPC error code.
    pub code: i32,
    /// Shown to the host (and to the LLM for tool errors).
    pub message: String,
    /// The rule that denied.
    pub rule: RuleId,
    /// How the deny is delivered.
    pub style: DenyStyle,
}

impl Deny {
    /// A `RpcError`-style deny.
    pub fn new(code: impl Into<i32>, rule: impl Into<RuleId>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            rule: rule.into(),
            style: DenyStyle::RpcError,
        }
    }

    /// The same deny with another delivery style.
    #[must_use]
    pub fn style(mut self, style: DenyStyle) -> Self {
        self.style = style;
        self
    }
}

impl From<Deny> for Verdict {
    fn from(deny: Deny) -> Self {
        Self::Deny(deny)
    }
}

/// A hold's identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HoldId(pub Ulid);

impl fmt::Display for HoldId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Why a frame is held.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HoldReason {
    /// Waiting for a human approval.
    Approval {
        /// The rule that requires approval.
        rule: RuleId,
    },
    /// Waiting for a cold or stale catalog to refresh (plan §8.9).
    CatalogRefresh,
    /// Waiting for an async check.
    Async(String),
}

/// How a hold resolves: the verdict to apply, plus findings the resolver wants recorded
/// (for example the dev-mode `unknown_target` finding after a refresh). Carrying findings
/// is a refinement of plan §7.2, whose hold channel carries a bare `Verdict`.
#[derive(Debug)]
pub struct Resolution {
    /// Applied as if the holding interceptor had returned it.
    pub verdict: Verdict,
    /// Appended to the frame's findings.
    pub findings: Vec<Finding>,
    /// Edit-and-approve (plan §15.6): replace the frame with this body and run the
    /// **whole** pipeline again, so the edited request passes every floor and policy check;
    /// the approval hold is skipped once (`FrameCtx::hold_approved`). `verdict` is then
    /// ignored.
    pub restart: Option<Value>,
}

impl From<Verdict> for Resolution {
    fn from(verdict: Verdict) -> Self {
        Self {
            verdict,
            findings: Vec::new(),
            restart: None,
        }
    }
}

/// A parked decision.
#[derive(Debug)]
pub struct Hold {
    /// Identity, for the approval UI.
    pub id: HoldId,
    /// Resolves the hold.
    pub rx: oneshot::Receiver<Resolution>,
    /// How long to wait.
    pub timeout: Duration,
    /// Applied when the timeout passes or the sender is dropped.
    pub on_timeout: Box<Verdict>,
    /// Why the frame is held.
    pub reason: HoldReason,
}

impl Hold {
    /// A hold plus the sender that resolves it.
    pub fn new(
        timeout: Duration,
        on_timeout: Verdict,
        reason: HoldReason,
    ) -> (Self, oneshot::Sender<Resolution>) {
        let (tx, rx) = oneshot::channel();
        let hold = Self::from_receiver(rx, timeout, on_timeout, reason);
        (hold, tx)
    }

    /// A hold around an existing receiver.
    pub fn from_receiver(
        rx: oneshot::Receiver<Resolution>,
        timeout: Duration,
        on_timeout: Verdict,
        reason: HoldReason,
    ) -> Self {
        Self {
            id: HoldId(Ulid::new()),
            rx,
            timeout,
            on_timeout: Box::new(on_timeout),
            reason,
        }
    }
}
