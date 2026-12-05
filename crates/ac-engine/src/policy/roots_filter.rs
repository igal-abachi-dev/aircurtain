//! `RootsFilter` (plan §9.4): the server sees only the roots the policy exposes.
//!
//! The host's `roots/list` answer (a legacy response, or a modern `inputResponses`
//! entry) keeps only `file://` roots whose path is within `client_features.roots.expose`
//! (directories or globs; `${workspace}` expands). A server without an entry sees no
//! roots. Modern entries are recognised by shape (a `roots` array, which only a
//! `ListRootsResult` has).

use ac_proto::{
    Method,
    event::{AnswerVia, ClientAnswer, ClientRequest},
};
use serde_json::{Value, json};

use crate::{
    FrameCtx, Hook, Interceptor, Interest, Stage, Verdict,
    finding::{Action, Finding, Layer, Severity},
    interceptor::HookSet,
    pathnorm::{self, PathStyle},
};

/// The rule for removed roots.
pub const RULE: &str = "roots_filtered";

/// The local path of a `file://` root URI.
pub fn root_path(uri: &str) -> Option<String> {
    let url = url::Url::parse(uri).ok()?;
    if url.scheme() != "file"
        || url
            .host_str()
            .is_some_and(|h| !h.is_empty() && h != "localhost")
    {
        return None;
    }
    let path = url.path();
    // `file:///C:/work` → `/C:/work` → `C:/work`.
    let drive = matches!(path.as_bytes(), [b'/', letter, b':', ..] if letter.is_ascii_alphabetic());
    Some(if drive {
        path.get(1..).unwrap_or_default().to_owned()
    } else {
        path.to_owned()
    })
}

/// Whether `uri` is inside `expose`.
pub fn root_exposed(uri: &str, expose: &[&str]) -> bool {
    root_path(uri)
        .and_then(|path| pathnorm::normalize(&path, PathStyle::native()).ok())
        .is_some_and(|path| pathnorm::path_within(&path, expose))
}

/// Filters a `ListRootsResult`; `None` when nothing was removed.
fn filter(result: &Value, expose: &[&str]) -> Option<(Value, Vec<String>)> {
    let roots = result.get("roots")?.as_array()?;
    let mut removed = Vec::new();
    let kept: Vec<Value> = roots
        .iter()
        .filter(|root| {
            let uri = root.get("uri").and_then(Value::as_str).unwrap_or_default();
            let keep = root_exposed(uri, expose);
            if !keep {
                removed.push(uri.to_owned());
            }
            keep
        })
        .cloned()
        .collect();
    if removed.is_empty() {
        return None;
    }
    let mut out = result.clone();
    if let Some(object) = out.as_object_mut() {
        object.insert("roots".to_owned(), Value::Array(kept));
    }
    Some((out, removed))
}

fn finding(removed: &[String]) -> Finding {
    Finding::new(
        Layer::Policy,
        RULE,
        Severity::Info,
        Action::Stripped,
        format!(
            "{} root(s) not exposed by mcp-policy.yaml were withheld: {}",
            removed.len(),
            removed.join(", ")
        ),
    )
}

/// Filters roots answers.
#[derive(Clone, Copy, Debug, Default)]
pub struct RootsFilter;

impl RootsFilter {
    /// The interceptor.
    pub fn new() -> Self {
        Self
    }
}

fn expose_list(cx: &FrameCtx) -> Vec<String> {
    cx.policy
        .client_features(&cx.session.name)
        .and_then(|f| f.roots.as_ref())
        .map(|r| r.expose.iter().map(|e| e.value.clone()).collect())
        .unwrap_or_default()
}

impl Interceptor for RootsFilter {
    fn name(&self) -> &'static str {
        "roots_filter"
    }

    fn stage(&self) -> Stage {
        Stage::Policy
    }

    fn interest(&self) -> Interest {
        Interest::hooks(HookSet::of(&[Hook::ClientResponse, Hook::ClientRequest]))
    }

    fn on_client_response(&self, cx: &mut FrameCtx, ev: &ClientAnswer<'_>) -> Verdict {
        let AnswerVia::Legacy { id: Some(id) } = ev.via else {
            return Verdict::Allow; // MRTR entries: handled on the whole retry
        };
        if !cx.policy.enforcing()
            || cx.correlated.as_ref().map(|p| &p.method) != Some(&Method::RootsList)
        {
            return Verdict::Allow;
        }
        let Some(result) = ev.result else {
            return Verdict::Allow;
        };
        let expose = expose_list(cx);
        let expose: Vec<&str> = expose.iter().map(String::as_str).collect();
        let Some((filtered, removed)) = filter(result, &expose) else {
            return Verdict::Allow;
        };
        cx.add(finding(&removed));
        Verdict::Mutate(json!({"jsonrpc": "2.0", "id": id, "result": filtered}))
    }

    fn on_client_request(&self, cx: &mut FrameCtx, ev: &ClientRequest<'_>) -> Verdict {
        if !cx.policy.enforcing() {
            return Verdict::Allow;
        }
        let Some(params) = ev.params else {
            return Verdict::Allow;
        };
        let Some(responses) = params.get("inputResponses").and_then(Value::as_object) else {
            return Verdict::Allow;
        };
        let expose = expose_list(cx);
        let expose: Vec<&str> = expose.iter().map(String::as_str).collect();
        let mut new_params = params.clone();
        let mut removed = Vec::new();
        for (key, answer) in responses {
            if let Some((filtered, gone)) = filter(answer, &expose) {
                if let Some(slot) = new_params
                    .get_mut("inputResponses")
                    .and_then(|r| r.get_mut(key.as_str()))
                {
                    *slot = filtered;
                }
                removed.extend(gone);
            }
        }
        if removed.is_empty() {
            return Verdict::Allow;
        }
        cx.add(finding(&removed));
        // `requestState` is carried over untouched.
        Verdict::Mutate(json!({
            "jsonrpc": "2.0",
            "id": ev.id,
            "method": ev.method.as_str(),
            "params": new_params,
        }))
    }
}
