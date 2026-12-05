//! `ToolAccess` (plan §9.3.0, §9.3.1 "Tool rule", D3): in policy mode a tool call or
//! prompt get must be allowed by `mcp-policy.yaml`. Resolution: exact name → longest
//! glob → the server's `"*"` rule → **deny**. A server with no entry has every tool
//! denied (with the AC-P002 warning once per server).

use std::{collections::HashSet, sync::Mutex};

use ac_proto::{AcCode, Method, event::ClientRequest};
use serde_json::Value;

use super::{CompiledPolicy, ToolLookup};
use crate::{
    Deny, FrameCtx, Hook, Interceptor, Interest, Stage, Verdict,
    finding::{Action, Finding, Layer, Severity},
    verdict::DenyStyle,
};

/// The rule id of tool and prompt denies.
pub const RULE: &str = "tool_not_allowed";
/// The warning for a server without an entry (plan §11.4).
pub const RULE_NO_SERVER: &str = "AC-P002";

/// A policy deny, delivered in the policy's style for `tools/call`.
pub(crate) fn policy_deny(
    policy: &CompiledPolicy,
    method: &Method,
    rule: &str,
    message: String,
) -> Verdict {
    let style = if *method == Method::ToolsCall {
        policy.deny_style
    } else {
        DenyStyle::RpcError
    };
    Verdict::Deny(Deny::new(AcCode::PolicyDenied, rule, message).style(style))
}

/// The policy's tool and prompt allowlist.
#[derive(Debug, Default)]
pub struct ToolAccess {
    warned: Mutex<HashSet<String>>,
}

impl ToolAccess {
    /// A fresh interceptor.
    pub fn new() -> Self {
        Self::default()
    }

    fn warn_once(&self, cx: &mut FrameCtx, server: &str) {
        let first = self
            .warned
            .lock()
            .map(|mut warned| warned.insert(server.to_owned()))
            .unwrap_or(false);
        if first {
            cx.add(Finding::new(
                Layer::Policy,
                RULE_NO_SERVER,
                Severity::Medium,
                Action::Annotated,
                format!(
                    "server '{server}' has no entry in mcp-policy.yaml, so every tool is denied; \
                     run `aircurtain policy scaffold --server {server}` to list its tools"
                ),
            ));
        }
    }
}

impl Interceptor for ToolAccess {
    fn name(&self) -> &'static str {
        "tool_access"
    }

    fn stage(&self) -> Stage {
        Stage::Policy
    }

    fn interest(&self) -> Interest {
        Interest::hooks(Hook::ClientRequest).methods([Method::ToolsCall, Method::PromptsGet])
    }

    fn on_client_request(&self, cx: &mut FrameCtx, ev: &ClientRequest<'_>) -> Verdict {
        let policy = cx.policy.clone();
        if !policy.enforcing() {
            return Verdict::Allow;
        }
        let Some(name) = ev
            .params
            .and_then(|p| p.get("name"))
            .and_then(Value::as_str)
        else {
            // A missing name is the floor's business (CallTargetGuard).
            return Verdict::Allow;
        };
        let server = cx.session.name.clone();
        if *ev.method == Method::PromptsGet {
            let allowed = policy
                .server(&server)
                .and_then(|s| s.prompts.as_ref())
                .is_some_and(|prompts| prompts.matches(name));
            if !policy.server_known(&server) {
                self.warn_once(cx, &server);
            }
            return if allowed {
                Verdict::Allow
            } else {
                policy_deny(
                    &policy,
                    ev.method,
                    RULE,
                    format!("prompt '{name}' is not allowed by mcp-policy.yaml (unlisted)"),
                )
            };
        }
        match policy.tool_rule(&server, name) {
            ToolLookup::Rule { rule, .. } if rule.allow => Verdict::Allow,
            ToolLookup::Rule { rule, .. } => policy_deny(
                &policy,
                ev.method,
                RULE,
                format!(
                    "tool '{name}' is denied by mcp-policy.yaml (rule '{}')",
                    rule.pattern
                ),
            ),
            ToolLookup::Unlisted => policy_deny(
                &policy,
                ev.method,
                RULE,
                format!("tool '{name}' is not allowed by mcp-policy.yaml (unlisted)"),
            ),
            ToolLookup::NoServer => {
                self.warn_once(cx, &server);
                policy_deny(
                    &policy,
                    ev.method,
                    RULE,
                    format!(
                        "tool '{name}' is not allowed: server '{server}' has no entry in mcp-policy.yaml"
                    ),
                )
            }
        }
    }
}
