//! `HoldCallout` (plan §15.6): a `tools/call` whose policy rule has `hold:` waits for a
//! human decision through the [`ApprovalBroker`].
//!
//! - policy and locked mode: the call is held for `hold.timeout`; on timeout
//!   `hold.on_timeout` applies (default deny);
//! - monitor mode: a `hold_would_apply` finding, the call goes on;
//! - an edited request re-running after edit-and-approve (`FrameCtx::hold_approved`)
//!   is not held again.

use std::sync::Arc;

use ac_proto::{AcCode, Method, event::ClientRequest};
use serde_json::{Value, json};

use crate::{
    FrameCtx, Hook, Interceptor, Interest, PolicyMode, Stage, Verdict,
    approvals::{ApprovalBroker, ApprovalRequest, RULE_TIMEOUT},
    finding::{Action, Finding, Layer, Severity},
    policy::{compiled::ToolLookup, doc::AllowDeny},
    verdict::Deny,
};

/// The monitor-mode rule.
pub const RULE_WOULD_HOLD: &str = "hold_would_apply";

/// Holds calls whose rule asks for approval.
pub struct HoldCallout {
    broker: Arc<dyn ApprovalBroker>,
}

impl std::fmt::Debug for HoldCallout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HoldCallout").finish_non_exhaustive()
    }
}

impl HoldCallout {
    /// Holds through `broker`.
    pub fn new(broker: Arc<dyn ApprovalBroker>) -> Self {
        Self { broker }
    }
}

impl Interceptor for HoldCallout {
    fn name(&self) -> &'static str {
        "hold"
    }

    fn stage(&self) -> Stage {
        Stage::Callout
    }

    fn interest(&self) -> Interest {
        Interest::hooks(Hook::ClientRequest).methods([Method::ToolsCall])
    }

    fn on_client_request(&self, cx: &mut FrameCtx, ev: &ClientRequest<'_>) -> Verdict {
        let Some(params) = ev.params else {
            return Verdict::Allow;
        };
        let Some(tool) = params.get("name").and_then(Value::as_str) else {
            return Verdict::Allow;
        };
        let (hold, pattern) = match cx.policy.tool_rule(&cx.session.name, tool) {
            ToolLookup::Rule { rule, .. } => match rule.hold {
                Some(hold) => (hold, rule.pattern.clone()),
                None => return Verdict::Allow,
            },
            ToolLookup::Unlisted | ToolLookup::NoServer => return Verdict::Allow,
        };
        if cx.hold_approved {
            return Verdict::Allow;
        }
        match cx.policy.mode {
            PolicyMode::Dev => return Verdict::Allow,
            PolicyMode::Monitor => {
                cx.add(Finding::new(
                    Layer::Callout,
                    RULE_WOULD_HOLD,
                    Severity::Medium,
                    Action::WouldDeny,
                    format!("{tool} would be held for approval (rule {pattern})"),
                ));
                return Verdict::Allow;
            }
            PolicyMode::Policy | PolicyMode::Locked => {}
        }
        let deny_style = cx.policy.deny_style;
        let on_timeout = match hold.on_timeout {
            AllowDeny::Allow => Verdict::Allow,
            AllowDeny::Deny => Verdict::Deny(
                Deny::new(
                    AcCode::PolicyDenied,
                    RULE_TIMEOUT,
                    format!("approval timed out after {:?}", hold.timeout),
                )
                .style(deny_style),
            ),
        };
        let args = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let request = json!({
            "jsonrpc": "2.0",
            "id": ev.id,
            "method": ev.method.as_str(),
            "params": params,
        });
        let held = self.broker.request(ApprovalRequest {
            session_id: cx.session.id.to_string(),
            server: cx.session.name.to_string(),
            tool: tool.to_owned(),
            args,
            request,
            rule: pattern.as_str().into(),
            timeout: hold.timeout,
            on_timeout,
            deny_style,
        });
        cx.add(Finding::new(
            Layer::Callout,
            "hold",
            Severity::Info,
            Action::Held,
            format!("{tool} is waiting for approval (hold {})", held.id),
        ));
        Verdict::Hold(held)
    }
}
