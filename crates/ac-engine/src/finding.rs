//! Findings: what an interceptor observed or did to a frame (plan §7.2, §4.4 rule 7).

use std::{fmt, sync::Arc};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ulid::Ulid;

/// A rule identifier, for example `ac.internal` or `policy.deny_shell`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RuleId(pub Arc<str>);

impl RuleId {
    /// The rule for engine-internal failures, such as a panicking interceptor.
    pub const INTERNAL: &'static str = "ac.internal";

    /// The rule text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for RuleId {
    fn from(text: &str) -> Self {
        Self(Arc::from(text))
    }
}

impl From<String> for RuleId {
    fn from(text: String) -> Self {
        Self(Arc::from(text))
    }
}

impl fmt::Display for RuleId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Which layer produced a finding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layer {
    /// Sublayer 1: the immutable floor (FloorPre and FloorPost).
    Floor,
    /// Sublayer 2: the user's policy.
    Policy,
    /// Callouts (sanitizer, chaos, mocks, telemetry).
    Callout,
    /// The engine itself (for example a caught panic).
    Internal,
}

impl Layer {
    /// The snake_case name, as used in `error.data.aircurtain.layer`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Floor => "floor",
            Self::Policy => "policy",
            Self::Callout => "callout",
            Self::Internal => "internal",
        }
    }
}

/// How serious a finding is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Informational.
    Info,
    /// Low.
    Low,
    /// Medium.
    Medium,
    /// High.
    High,
    /// Critical.
    Critical,
}

/// What happened to the frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// Let through.
    Allowed,
    /// Body replaced.
    Mutated,
    /// Denied with a synthesized reply.
    Denied,
    /// Parked for an approval, a refresh or an async check.
    Held,
    /// Silently dropped.
    Dropped,
    /// Monitor mode: a policy deny that was only recorded.
    WouldDeny,
    /// Secrets removed.
    Redacted,
    /// Tagged or answered (for example a mock response).
    Annotated,
    /// Content removed (for example invisible Unicode).
    Stripped,
}

/// One observation attached to a frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Finding {
    /// A unique id, echoed in `error.data.aircurtain.finding`.
    pub id: Ulid,
    /// The producing layer.
    pub layer: Layer,
    /// The rule that fired.
    pub rule: RuleId,
    /// How serious it is.
    pub severity: Severity,
    /// What happened.
    pub action: Action,
    /// Human-readable text.
    pub message: String,
    /// Structured detail, when any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<Value>,
}

impl Finding {
    /// A finding with a fresh id and no detail.
    pub fn new(
        layer: Layer,
        rule: impl Into<RuleId>,
        severity: Severity,
        action: Action,
        message: impl Into<String>,
    ) -> Self {
        Self {
            id: Ulid::new(),
            layer,
            rule: rule.into(),
            severity,
            action,
            message: message.into(),
            detail: None,
        }
    }

    /// Attaches structured detail.
    #[must_use]
    pub fn with_detail(mut self, detail: Value) -> Self {
        self.detail = Some(detail);
        self
    }
}
