//! `CelRules` (plan §9.3 `when`, §15.3): an allowed tool's CEL conditions, in order.
//! The first `false` denies with the rule's message; an evaluation error denies too and
//! records a `High` `cel_error` finding (fail closed).

use std::{sync::Arc, time::Duration};

use ac_proto::{Era, Method, event::ClientRequest};
use serde_json::{Value, json};

use super::{
    cel::{Activation, ActivationInput, DEFAULT_DEADLINE},
    tool_access::policy_deny,
};
use crate::{
    FrameCtx, Hook, Interceptor, Interest, Stage, Verdict,
    catalog::ItemKind,
    finding::{Action, Finding, Layer, Severity},
};

/// The finding for a rule that errored.
pub const RULE_CEL_ERROR: &str = "cel_error";

type EnvLookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Evaluates `when` rules.
#[derive(Clone)]
pub struct CelRules {
    env: EnvLookup,
}

impl std::fmt::Debug for CelRules {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CelRules")
    }
}

impl Default for CelRules {
    fn default() -> Self {
        Self::new()
    }
}

impl CelRules {
    /// Reads `env.*` from the process environment (only `env_allow` names).
    pub fn new() -> Self {
        Self::with_env(Arc::new(|name| std::env::var(name).ok()))
    }

    /// With an injected environment (tests).
    pub fn with_env(env: EnvLookup) -> Self {
        Self { env }
    }
}

/// `"legacy"`, `"modern"` or `"unknown"`.
pub fn era_name(era: &Era) -> &'static str {
    match era {
        Era::Legacy(_) => "legacy",
        Era::Modern(_) => "modern",
        Era::Unknown | Era::Probing => "unknown",
    }
}

impl Interceptor for CelRules {
    fn name(&self) -> &'static str {
        "cel_rules"
    }

    fn stage(&self) -> Stage {
        Stage::Policy
    }

    fn interest(&self) -> Interest {
        Interest::hooks(Hook::ClientRequest).methods([Method::ToolsCall])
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
            return Verdict::Allow;
        };
        let server = cx.session.name.clone();
        let Some(rule) = policy.allowed_rule(&server, name) else {
            // ToolAccess denies it.
            return Verdict::Allow;
        };
        if rule.when.is_empty() {
            return Verdict::Allow;
        }
        let mut tool = cx
            .catalog
            .read()
            .upstream
            .get(ItemKind::Tool, name)
            .map(|item| item.definition.clone())
            .unwrap_or_else(|| json!({"name": name}));
        if let Some(object) = tool.as_object_mut() {
            object.insert("tags".to_owned(), json!(rule.tags));
        }
        let args = ev
            .params
            .and_then(|p| p.get("arguments"))
            .cloned()
            .unwrap_or_else(|| json!({}));
        let act = Activation::new(
            ActivationInput {
                server: &server,
                tool,
                args,
                client: cx.session.client_info.clone().unwrap_or(Value::Null),
                era: era_name(&cx.session.era),
                env_allow: &policy.env_allow,
                ctx: &policy.ctx,
            },
            &*self.env,
        );
        let deadline = policy
            .floor
            .as_ref()
            .and_then(|floor| floor.cel_deadline_ms)
            .map_or(DEFAULT_DEADLINE, |ms| {
                DEFAULT_DEADLINE.min(Duration::from_millis(ms))
            });
        for cel in &rule.when {
            let id = cel.program.id();
            match cel.program.evaluate(&act, deadline) {
                Ok(true) => {}
                Ok(false) => {
                    let message = cel
                        .message
                        .clone()
                        .unwrap_or_else(|| format!("rule {id} failed"));
                    return policy_deny(&policy, ev.method, id, message);
                }
                Err(error) => {
                    cx.add(
                        Finding::new(
                            Layer::Policy,
                            RULE_CEL_ERROR,
                            Severity::High,
                            Action::Denied,
                            format!("rule {id} could not be evaluated: {error}"),
                        )
                        .with_detail(json!({"rule": id, "tool": name})),
                    );
                    return policy_deny(
                        &policy,
                        ev.method,
                        id,
                        format!("rule {id} could not be evaluated, so the call is denied"),
                    );
                }
            }
        }
        Verdict::Allow
    }
}
