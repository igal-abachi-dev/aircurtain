//! `CallTargetGuard` (plan §9.1, §8.9): a call may only target an item the verified
//! virtual catalog lists. A cold or expired catalog is refreshed first; `Unknown` is
//! never treated as `No`, and never silently allowed either.

use std::time::Duration;

use ac_proto::{AcCode, Method, errors::INVALID_PARAMS, event::ClientRequest};
use serde_json::Value;

use crate::{
    FrameCtx, Hold, HoldReason, Hook, Interceptor, Interest, Stage, Verdict,
    catalog::{Callable, ItemKind, refresh::decide},
};

/// How long a cold call waits for the refresh.
pub const HOLD_TIMEOUT: Duration = Duration::from_secs(12);
/// The rule when a refresh is impossible.
pub const RULE_NO_REFRESH: &str = "catalog_unavailable";

/// Checks `tools/call` and `prompts/get` targets against the catalog. `resources/read`
/// is left to policy (E10): servers may serve URIs they never list.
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
        Interest::hooks(Hook::ClientRequest).methods([Method::ToolsCall, Method::PromptsGet])
    }

    fn on_client_request(&self, cx: &mut FrameCtx, ev: &ClientRequest<'_>) -> Verdict {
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
