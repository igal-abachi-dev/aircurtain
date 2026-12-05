//! `CapabilityFilter` (plan §8.3 "Belt and braces", §9.4): the server never learns the
//! host can do what the policy forbids, so a compliant server never asks.
//!
//! - **legacy:** `initialize` → `params.capabilities`;
//! - **modern:** every request's `params._meta["io.modelcontextprotocol/clientCapabilities"]`.
//!
//! Per `client_features`: `sampling` stays only when allowed (default deny);
//! `elicitation` keeps `form` unless denied and `url` only when allowed (outright or
//! for some hosts); `roots` stays only when `roots.expose` lists something. A server
//! without an entry gets none of the three.
//!
//! Synthetic requests (catalog refresh, replay) are built from post-pipeline values, so
//! they carry the filtered capabilities too.

use ac_proto::{Method, event::ClientRequest};
use serde_json::{Map, Value, json};

use super::doc::{AllowDeny, ClientFeatures, SamplingRule, UrlRule};
use crate::{FrameCtx, Hook, Interceptor, Interest, Stage, Verdict};

/// The modern `_meta` key.
pub const META_CAPS: &str = "io.modelcontextprotocol/clientCapabilities";

/// Sampling allowed by these features.
pub fn sampling_allowed(features: Option<&ClientFeatures>) -> bool {
    matches!(
        features.and_then(|f| f.sampling.as_ref()),
        Some(SamplingRule::Simple(AllowDeny::Allow) | SamplingRule::Capped { .. })
    )
}

/// Form-mode elicitation allowed (default allow for a known server).
pub fn form_allowed(features: Option<&ClientFeatures>) -> bool {
    match features {
        None => false,
        Some(f) => f
            .elicitation
            .as_ref()
            .and_then(|e| e.form)
            .is_none_or(|form| form == AllowDeny::Allow),
    }
}

/// URL-mode elicitation allowed at all (default deny).
pub fn url_allowed(features: Option<&ClientFeatures>) -> bool {
    match features
        .and_then(|f| f.elicitation.as_ref())
        .and_then(|e| e.url.as_ref())
    {
        Some(UrlRule::Simple(AllowDeny::Allow)) => true,
        Some(UrlRule::Hosts { allow_hosts }) => !allow_hosts.is_empty(),
        _ => false,
    }
}

/// Roots exposed at all.
pub fn roots_allowed(features: Option<&ClientFeatures>) -> bool {
    features
        .and_then(|f| f.roots.as_ref())
        .is_some_and(|r| !r.expose.is_empty())
}

/// The capabilities object with forbidden features removed.
pub fn filter_capabilities(caps: &Value, features: Option<&ClientFeatures>) -> Value {
    let Some(object) = caps.as_object() else {
        return caps.clone();
    };
    let mut out: Map<String, Value> = object.clone();
    if !sampling_allowed(features) {
        out.remove("sampling");
    }
    if !roots_allowed(features) {
        out.remove("roots");
    }
    if let Some(elicitation) = out.get("elicitation").cloned() {
        let (form, url) = (form_allowed(features), url_allowed(features));
        if !form && !url {
            out.remove("elicitation");
        } else {
            let mut e = elicitation.as_object().cloned().unwrap_or_default();
            // `{}` (no mode keys) means form only, for older hosts.
            let had_modes = e.contains_key("form") || e.contains_key("url");
            if !url {
                e.remove("url");
            }
            if !form {
                e.remove("form");
                if !had_modes || e.is_empty() {
                    out.remove("elicitation");
                    return Value::Object(out);
                }
            }
            out.insert("elicitation".to_owned(), Value::Object(e));
        }
    }
    Value::Object(out)
}

/// Filters client capabilities.
#[derive(Clone, Copy, Debug, Default)]
pub struct CapabilityFilter;

impl CapabilityFilter {
    /// The interceptor.
    pub fn new() -> Self {
        Self
    }
}

impl Interceptor for CapabilityFilter {
    fn name(&self) -> &'static str {
        "capability_filter"
    }

    fn stage(&self) -> Stage {
        Stage::Policy
    }

    fn interest(&self) -> Interest {
        Interest::hooks(Hook::ClientRequest)
    }

    fn on_client_request(&self, cx: &mut FrameCtx, ev: &ClientRequest<'_>) -> Verdict {
        let policy = cx.policy.clone();
        if !policy.enforcing() {
            return Verdict::Allow;
        }
        let Some(params) = ev.params else {
            return Verdict::Allow;
        };
        let features = policy.client_features(&cx.session.name);
        let mut new_params = params.clone();
        let mut changed = false;
        if *ev.method == Method::Initialize
            && let Some(caps) = params.get("capabilities")
        {
            let filtered = filter_capabilities(caps, features);
            if &filtered != caps {
                if let Some(slot) = new_params.get_mut("capabilities") {
                    *slot = filtered;
                }
                changed = true;
            }
        }
        if let Some(caps) = params.get("_meta").and_then(|m| m.get(META_CAPS)) {
            let filtered = filter_capabilities(caps, features);
            if &filtered != caps {
                if let Some(slot) = new_params
                    .get_mut("_meta")
                    .and_then(|m| m.get_mut(META_CAPS))
                {
                    *slot = filtered;
                }
                changed = true;
            }
        }
        if !changed {
            return Verdict::Allow;
        }
        Verdict::Mutate(json!({
            "jsonrpc": "2.0",
            "id": ev.id,
            "method": ev.method.as_str(),
            "params": new_params,
        }))
    }
}
