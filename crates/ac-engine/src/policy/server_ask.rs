//! `ServerAskPolicy` (plan §8.3 deny semantics for asks, §9.4): what a server may ask
//! the host for.
//!
//! - **sampling:** denied by default. When allowed, `maxTokens` is capped (to the
//!   configured `max_tokens`), `includeContext` is forced to `"none"`, and `tools` /
//!   `toolChoice` are removed.
//! - **elicitation:** `form` follows the config (allowed by default for a server with an
//!   entry); `url` is denied unless allowed outright or its host is in `allow_hosts`.
//!   Credential-like field names in `requestedSchema` raise a `High` finding.
//! - **roots** and other asks pass (the `RootsFilter` shapes the answer).
//!
//! A legacy ask is denied by answering the server with `error(-32010)`. A modern
//! (MRTR) ask is denied by removing its key from the `InputRequiredResult`; when no key
//! remains and there is no `requestState` to continue from, the result becomes a tool
//! error (`tools/call`) or a JSON-RPC error. MRTR results are handled whole on the
//! `ServerResult` hook, so removing a key never shifts the per-entry events later
//! interceptors see.

use ac_proto::{
    AcCode, Method, ResultType,
    errors::{error_response, tool_error_result},
    event::{AskVia, ServerAsk, ServerResult},
};
use serde_json::{Map, Value, json};

use super::{
    capability_filter::{form_allowed, sampling_allowed},
    doc::{AllowDeny, ClientFeatures, SamplingRule, UrlRule},
};
use crate::{
    FrameCtx, Hook, Interceptor, Interest, Stage, Verdict,
    finding::{Action, Finding, Layer, Severity},
    interceptor::HookSet,
};

/// Sampling denied.
pub const RULE_SAMPLING: &str = "sampling_denied";
/// Elicitation denied (form mode off, or URL mode to a host not allowed).
pub const RULE_ELICITATION: &str = "elicitation_denied";
/// A requested schema asks for something credential-like.
pub const RULE_CREDENTIAL: &str = "elicitation_credential_field";
/// Sampling request rewritten to the policy's limits.
pub const RULE_SAMPLING_CAPPED: &str = "sampling_capped";

const CREDENTIAL_WORDS: [&str; 6] = ["password", "passwd", "token", "api_key", "apikey", "secret"];

/// What the policy does with one ask.
#[derive(Debug)]
enum Decision {
    Allow,
    Rewrite(Value),
    Deny(&'static str, String),
}

fn sampling(features: Option<&ClientFeatures>, params: Option<&Value>) -> Decision {
    if !sampling_allowed(features) {
        return Decision::Deny(
            RULE_SAMPLING,
            "sampling is denied by mcp-policy.yaml".to_owned(),
        );
    }
    let cap = match features.and_then(|f| f.sampling.as_ref()) {
        Some(SamplingRule::Capped { max_tokens }) => Some(*max_tokens),
        _ => None,
    };
    let mut out = params.cloned().unwrap_or_else(|| json!({}));
    let Some(object) = out.as_object_mut() else {
        return Decision::Deny(RULE_SAMPLING, "malformed sampling request".to_owned());
    };
    if let Some(cap) = cap {
        let asked = object.get("maxTokens").and_then(Value::as_u64);
        if asked.is_none_or(|asked| asked > cap) {
            object.insert("maxTokens".to_owned(), json!(cap));
        }
    }
    object.insert("includeContext".to_owned(), json!("none"));
    object.remove("tools");
    object.remove("toolChoice");
    if Some(&out) == params {
        Decision::Allow
    } else {
        Decision::Rewrite(out)
    }
}

fn host_of(url: &str) -> Option<String> {
    url::Url::parse(url)
        .ok()?
        .host_str()
        .map(|h| h.trim_end_matches('.').to_ascii_lowercase())
}

fn elicitation(features: Option<&ClientFeatures>, params: Option<&Value>) -> Decision {
    let mode = params
        .and_then(|p| p.get("mode"))
        .and_then(Value::as_str)
        .unwrap_or("form");
    match mode {
        "url" => {
            let rule = features
                .and_then(|f| f.elicitation.as_ref())
                .and_then(|e| e.url.as_ref());
            let url = params
                .and_then(|p| p.get("url"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let allowed = match rule {
                Some(UrlRule::Simple(AllowDeny::Allow)) => true,
                Some(UrlRule::Hosts { allow_hosts }) => host_of(url).is_some_and(|host| {
                    allow_hosts
                        .iter()
                        .any(|allowed| allowed.trim_end_matches('.').eq_ignore_ascii_case(&host))
                }),
                _ => false,
            };
            if allowed {
                Decision::Allow
            } else {
                Decision::Deny(
                    RULE_ELICITATION,
                    format!("URL-mode elicitation to '{url}' is denied by mcp-policy.yaml"),
                )
            }
        }
        _ if form_allowed(features) => Decision::Allow,
        _ => Decision::Deny(
            RULE_ELICITATION,
            "elicitation is denied by mcp-policy.yaml".to_owned(),
        ),
    }
}

/// Credential-like property names in an elicitation's `requestedSchema`.
pub fn credential_fields(params: Option<&Value>) -> Vec<String> {
    let Some(properties) = params
        .and_then(|p| p.get("requestedSchema"))
        .and_then(|s| s.get("properties"))
        .and_then(Value::as_object)
    else {
        return Vec::new();
    };
    properties
        .keys()
        .filter(|name| {
            let folded = name.to_lowercase().replace('-', "_");
            CREDENTIAL_WORDS.iter().any(|word| folded.contains(word))
        })
        .cloned()
        .collect()
}

fn decide(
    cx: &mut FrameCtx,
    features: Option<&ClientFeatures>,
    method: &Method,
    params: Option<&Value>,
) -> Decision {
    match method {
        Method::SamplingCreateMessage => sampling(features, params),
        Method::ElicitationCreate => {
            let fields = credential_fields(params);
            if !fields.is_empty() {
                cx.add(Finding::new(
                    Layer::Policy,
                    RULE_CREDENTIAL,
                    Severity::High,
                    Action::Allowed,
                    format!(
                        "the server asks the user for credential-like fields: {}",
                        fields.join(", ")
                    ),
                ));
            }
            elicitation(features, params)
        }
        _ => Decision::Allow,
    }
}

/// Polices server→host asks.
#[derive(Clone, Copy, Debug, Default)]
pub struct ServerAskPolicy;

impl ServerAskPolicy {
    /// The interceptor.
    pub fn new() -> Self {
        Self
    }
}

impl Interceptor for ServerAskPolicy {
    fn name(&self) -> &'static str {
        "server_ask_policy"
    }

    fn stage(&self) -> Stage {
        Stage::Policy
    }

    fn interest(&self) -> Interest {
        Interest::hooks(HookSet::of(&[Hook::ServerRequest, Hook::ServerResult]))
    }

    fn on_server_request(&self, cx: &mut FrameCtx, ev: &ServerAsk<'_>) -> Verdict {
        let AskVia::Legacy { id } = ev.via else {
            return Verdict::Allow; // MRTR entries: handled on the whole result
        };
        let policy = cx.policy.clone();
        if !policy.enforcing() {
            return Verdict::Allow;
        }
        let features = policy.client_features(&cx.session.name);
        match decide(cx, features, &ev.method, ev.params) {
            Decision::Allow => Verdict::Allow,
            Decision::Rewrite(params) => {
                cx.add(capped_finding());
                Verdict::Mutate(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": ev.method.as_str(),
                    "params": params,
                }))
            }
            Decision::Deny(rule, message) => Verdict::deny(AcCode::PolicyDenied, rule, message),
        }
    }

    fn on_server_result(&self, cx: &mut FrameCtx, ev: &ServerResult<'_>) -> Verdict {
        if ev.result_type != ResultType::InputRequired {
            return Verdict::Allow;
        }
        let (Some(id), Some(result)) = (ev.id, ev.result) else {
            return Verdict::Allow;
        };
        let policy = cx.policy.clone();
        if !policy.enforcing() {
            return Verdict::Allow;
        }
        let Some(asks) = result.get("inputRequests").and_then(Value::as_object) else {
            return Verdict::Allow;
        };
        let features = policy.client_features(&cx.session.name);
        let mut kept = Map::new();
        let mut denied: Vec<(&'static str, String)> = Vec::new();
        let mut changed = false;
        for (key, ask) in asks {
            let method = Method::parse(ask.get("method").and_then(Value::as_str).unwrap_or(""));
            match decide(cx, features, &method, ask.get("params")) {
                Decision::Allow => {
                    kept.insert(key.clone(), ask.clone());
                }
                Decision::Rewrite(params) => {
                    cx.add(capped_finding());
                    let mut ask = ask.clone();
                    if let Some(object) = ask.as_object_mut() {
                        object.insert("params".to_owned(), params);
                    }
                    kept.insert(key.clone(), ask);
                    changed = true;
                }
                Decision::Deny(rule, message) => {
                    cx.add(Finding::new(
                        Layer::Policy,
                        rule,
                        Severity::Medium,
                        Action::Stripped,
                        format!("{message} (input request '{key}' removed)"),
                    ));
                    denied.push((rule, message));
                    changed = true;
                }
            }
        }
        if !changed {
            return Verdict::Allow;
        }
        let has_state = result.get("requestState").is_some_and(|s| !s.is_null());
        if kept.is_empty() && !has_state {
            // Nothing left to ask and nothing to continue from: end the request.
            let message = denied
                .first()
                .map_or_else(|| "denied by mcp-policy.yaml".to_owned(), |d| d.1.clone());
            let for_tool = ev.for_method.as_ref() == Some(&Method::ToolsCall)
                || cx.correlated.as_ref().map(|p| &p.method) == Some(&Method::ToolsCall);
            let body = if for_tool {
                json!({"jsonrpc": "2.0", "id": id, "result": tool_error_result(&message)})
            } else {
                error_response(Some(id), AcCode::PolicyDenied.into(), &message, None)
            };
            return Verdict::Mutate(body);
        }
        let mut new_result = result.clone();
        if let Some(object) = new_result.as_object_mut() {
            object.insert("inputRequests".to_owned(), Value::Object(kept));
        }
        Verdict::Mutate(json!({"jsonrpc": "2.0", "id": id, "result": new_result}))
    }
}

fn capped_finding() -> Finding {
    Finding::new(
        Layer::Policy,
        RULE_SAMPLING_CAPPED,
        Severity::Info,
        Action::Mutated,
        "sampling request limited by mcp-policy.yaml (maxTokens, includeContext, tools)",
    )
}
