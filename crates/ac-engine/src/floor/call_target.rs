//! `CallTargetGuard` (plan §9.1, §8.9): a call may only target an item the verified
//! virtual catalog lists. A cold or expired catalog is refreshed first; `Unknown` is
//! never treated as `No`, and never silently allowed either.

use std::time::Duration;

use ac_proto::{AcCode, Method, errors::INVALID_PARAMS, event::ClientRequest};
use serde_json::Value;

use crate::{
    FrameCtx, Hold, HoldReason, Hook, Interceptor, Interest, PolicyMode, Stage, Verdict,
    catalog::{Callable, ItemKind, NotCallable, refresh::decide},
    finding::{Action, Finding, Layer, Severity},
};

/// How long a cold call waits for the refresh.
pub const HOLD_TIMEOUT: Duration = Duration::from_secs(12);
/// The rule when a refresh is impossible.
pub const RULE_NO_REFRESH: &str = "catalog_unavailable";
/// The rule for a `resources/read` URI neither listed nor allowed by policy.
pub const RULE_URI: &str = "resource_uri_not_allowed";

/// Checks `tools/call` and `prompts/get` targets against the catalog, and
/// `resources/read` URIs against the listed resources and templates, then
/// `resources.allow_uris` (servers may serve URIs they never list).
#[derive(Clone, Copy, Debug, Default)]
pub struct CallTargetGuard;

impl Interceptor for CallTargetGuard {
    fn name(&self) -> &'static str {
        "call_target_guard"
    }

    fn stage(&self) -> Stage {
        Stage::FloorPre
    }

    fn interest(&self) -> Interest {
        Interest::hooks(Hook::ClientRequest).methods([
            Method::ToolsCall,
            Method::PromptsGet,
            Method::ResourcesRead,
        ])
    }

    fn on_client_request(&self, cx: &mut FrameCtx, ev: &ClientRequest<'_>) -> Verdict {
        if *ev.method == Method::ResourcesRead {
            return read_target(cx, ev);
        }
        let (Some(kind), Some(field)) = (
            ItemKind::from_call_method(ev.method),
            ev.method.target_name_field(),
        ) else {
            return Verdict::Allow;
        };
        let Some(name) = ev.params.and_then(|p| p.get(field)).and_then(Value::as_str) else {
            return Verdict::deny(
                INVALID_PARAMS,
                "call_target_missing",
                format!("{} needs params.{field}", ev.method),
            );
        };
        let callable = cx.catalog.read().is_callable(kind, name);
        let mode = cx.session.policy_mode;
        match callable {
            Callable::Unknown => match &cx.refresh {
                Some(refresh) => {
                    let meta = ev.params.and_then(|p| p.get("_meta")).cloned();
                    let rx = refresh.spawn_check(kind, name.to_owned(), meta);
                    Verdict::Hold(Hold::from_receiver(
                        rx,
                        HOLD_TIMEOUT,
                        Verdict::deny(
                            AcCode::UpstreamUnavailable,
                            RULE_NO_REFRESH,
                            "the server's catalog could not be refreshed in time",
                        ),
                        HoldReason::CatalogRefresh,
                    ))
                }
                None => Verdict::deny(
                    AcCode::UpstreamUnavailable,
                    RULE_NO_REFRESH,
                    "the server's catalog is unknown and cannot be refreshed",
                ),
            },
            definite => {
                let resolution = decide(&definite, name, mode);
                cx.findings.extend(resolution.findings);
                resolution.verdict
            }
        }
    }
}

/// `resources/read`: a listed resource or a URI matching a listed template follows the
/// virtual catalog (hidden → `-32010`, lock-blocked → `-32011`); any other URI follows
/// `resources.allow_uris` (allowed with a finding in dev mode, a `would_deny` finding in
/// monitor mode).
fn read_target(cx: &mut FrameCtx, ev: &ClientRequest<'_>) -> Verdict {
    let Some(uri) = ev.params.and_then(|p| p.get("uri")).and_then(Value::as_str) else {
        return Verdict::deny(
            INVALID_PARAMS,
            "call_target_missing",
            "resources/read needs params.uri",
        );
    };
    let listed = {
        let catalog = cx.catalog.read();
        let direct = catalog.is_callable(ItemKind::Resource, uri);
        if matches!(
            direct,
            Callable::Yes | Callable::No(NotCallable::Blocked(_))
        ) {
            Some(direct)
        } else {
            let templates: Vec<String> = catalog
                .upstream
                .items(ItemKind::ResourceTemplate)
                .filter(|item| template_matches(&item.key, uri))
                .map(|item| item.key.clone())
                .collect();
            templates
                .iter()
                .map(|key| catalog.is_callable(ItemKind::ResourceTemplate, key))
                .find(|c| matches!(c, Callable::Yes | Callable::No(NotCallable::Blocked(_))))
        }
    };
    if let Some(callable) = listed {
        let resolution = decide(&callable, uri, cx.policy.mode);
        cx.findings.extend(resolution.findings);
        return resolution.verdict;
    }
    let policy = cx.policy.clone();
    let allowed = policy
        .server(&cx.session.name)
        .and_then(|s| s.resources.as_ref())
        .is_some_and(|set| set.matches(uri));
    match policy.mode {
        _ if allowed => Verdict::Allow,
        PolicyMode::Dev => {
            cx.add(Finding::new(
                Layer::Floor,
                RULE_URI,
                Severity::Info,
                Action::Allowed,
                format!("{uri} is not in the server's catalog (allowed in dev mode)"),
            ));
            Verdict::Allow
        }
        PolicyMode::Monitor => {
            cx.add(Finding::new(
                Layer::Policy,
                RULE_URI,
                Severity::Medium,
                Action::WouldDeny,
                format!("{uri} is not allowed by mcp-policy.yaml (monitor mode)"),
            ));
            Verdict::Allow
        }
        PolicyMode::Policy | PolicyMode::Locked => Verdict::deny(
            AcCode::PolicyDenied,
            RULE_URI,
            format!("{uri} is not listed by the server nor allowed by mcp-policy.yaml"),
        ),
    }
}

/// RFC 6570 level 1 matching: each `{var}` matches one or more characters other than
/// `/`, `?` and `#`; everything else literally.
pub fn template_matches(template: &str, uri: &str) -> bool {
    fn go(t: &[u8], u: &[u8]) -> bool {
        match t.split_first() {
            None => u.is_empty(),
            Some((b'{', _)) => {
                let Some(rest) = t
                    .iter()
                    .position(|&b| b == b'}')
                    .and_then(|close| t.get(close + 1..))
                else {
                    return false;
                };
                (1..=u.len())
                    .take_while(|&n| !matches!(u.get(n - 1), Some(b'/' | b'?' | b'#')))
                    .any(|n| go(rest, u.get(n..).unwrap_or_default()))
            }
            Some((&c, t_rest)) => match u.split_first() {
                Some((&d, u_rest)) => c == d && go(t_rest, u_rest),
                None => false,
            },
        }
    }
    go(template.as_bytes(), uri.as_bytes())
}
