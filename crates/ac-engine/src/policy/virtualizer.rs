//! `CatalogVirtualizer` (plan §9.3.2 step 2, §3.1 `cacheScope`, §15.2): the host's view
//! of the catalog in policy mode.
//!
//! On list results (and `server/discover`), after the floor's lock and Unicode checks:
//! - tools the policy doesn't allow, prompts not in `prompts.allow` and resources not in
//!   `resources.allow_uris` are removed;
//! - locked parameters are rewritten: `hide: true` deletes the property and its
//!   `required` entry, otherwise the property gets `const` and `readOnly: true`;
//! - a tool whose lock can't be enforced is removed, with a `lock_unenforceable` finding;
//! - modern-era results get `cacheScope: "private"`.
//!
//! The verified upstream items and the hidden keys go to `CatalogCommit` (FloorPost) as
//! [`VirtualPage`]s, so the call-target allowlist is the virtual catalog while the stored
//! upstream truth keeps the real schemas. In monitor mode nothing is rewritten: hidden
//! items become `would_deny` findings.

use ac_proto::{Era, Method, ResultType, event::ServerResult};
use serde_json::{Value, json};

use super::{
    CompiledPolicy, PolicyMode,
    param_lock::{analyze, has_locks, properties_chain, unenforceable_finding},
};
use crate::{
    FrameCtx, Hook, Interceptor, Interest, Stage, Verdict,
    catalog::{ItemKind, VirtualPage},
    finding::{Action, Finding, Layer, Severity},
};

/// The finding for an item hidden in monitor mode.
pub const RULE_WOULD_HIDE: &str = "catalog_would_hide";

/// Shapes list results to the policy.
#[derive(Clone, Copy, Debug, Default)]
pub struct CatalogVirtualizer;

impl CatalogVirtualizer {
    /// The interceptor.
    pub fn new() -> Self {
        Self
    }
}

enum Fate {
    Keep(Value),
    Hide(Option<Finding>),
}

fn fate(policy: &CompiledPolicy, server: &str, kind: ItemKind, item: &Value) -> Fate {
    let Some(key) = item.get(kind.key_field()).and_then(Value::as_str) else {
        return Fate::Hide(None);
    };
    let rules = policy.server(server);
    match kind {
        ItemKind::Tool => {
            let Some(rule) = policy.allowed_rule(server, key) else {
                return Fate::Hide(None);
            };
            if !has_locks(rule) {
                return Fate::Keep(item.clone());
            }
            match analyze(rule, item) {
                Err(why) => Fate::Hide(Some(unenforceable_finding(key, &why))),
                Ok(locks) => {
                    let mut out = item.clone();
                    for lock in &locks {
                        rewrite_schema(&mut out, &lock.path, lock.hide, &lock.value);
                    }
                    Fate::Keep(out)
                }
            }
        }
        ItemKind::Prompt => {
            if rules
                .and_then(|r| r.prompts.as_ref())
                .is_some_and(|set| set.matches(key))
            {
                Fate::Keep(item.clone())
            } else {
                Fate::Hide(None)
            }
        }
        ItemKind::Resource | ItemKind::ResourceTemplate => {
            if rules
                .and_then(|r| r.resources.as_ref())
                .is_some_and(|set| set.matches(key))
            {
                Fate::Keep(item.clone())
            } else {
                Fate::Hide(None)
            }
        }
    }
}

/// Applies one lock to a tool definition's `inputSchema`.
fn rewrite_schema(tool: &mut Value, path: &[String], hide: bool, value: &Value) {
    let Some((last, parents)) = path.split_last() else {
        return;
    };
    let Some(schema) = tool.get_mut("inputSchema") else {
        return;
    };
    // `analyze` proved the chain exists; walk it mutably.
    let mut level = schema;
    for segment in parents {
        let Some(next) = level
            .get_mut("properties")
            .and_then(|p| p.get_mut(segment.as_str()))
        else {
            return;
        };
        level = next;
    }
    if hide {
        if let Some(properties) = level.get_mut("properties").and_then(Value::as_object_mut) {
            properties.remove(last.as_str());
        }
        if let Some(required) = level.get_mut("required").and_then(Value::as_array_mut) {
            required.retain(|r| r.as_str() != Some(last.as_str()));
        }
    } else if let Some(property) = level
        .get_mut("properties")
        .and_then(|p| p.get_mut(last.as_str()))
        .and_then(Value::as_object_mut)
    {
        property.insert("const".to_owned(), value.clone());
        property.insert("readOnly".to_owned(), Value::Bool(true));
    }
}

/// Whether `analyze` would accept the path (used by tests and `policy check`).
pub fn lock_reachable(tool: &Value, path: &[String]) -> bool {
    properties_chain(tool.get("inputSchema").unwrap_or(&Value::Null), path).is_ok()
}

impl Interceptor for CatalogVirtualizer {
    fn name(&self) -> &'static str {
        "catalog_virtualizer"
    }

    fn stage(&self) -> Stage {
        Stage::Policy
    }

    fn interest(&self) -> Interest {
        Interest::hooks(Hook::ServerResult).methods(
            ItemKind::ALL
                .into_iter()
                .map(ItemKind::list_method)
                .chain([Method::ServerDiscover]),
        )
    }

    fn on_server_result(&self, cx: &mut FrameCtx, ev: &ServerResult<'_>) -> Verdict {
        let policy = cx.policy.clone();
        if !policy.enforcing() {
            return Verdict::Allow;
        }
        let Some(result) = ev.result else {
            return Verdict::Allow;
        };
        if ev.result_type != ResultType::Complete {
            return Verdict::Allow;
        }
        let method = ev
            .for_method
            .clone()
            .or_else(|| cx.correlated.as_ref().map(|p| p.method.clone()));
        let kinds: Vec<ItemKind> = match &method {
            Some(Method::ServerDiscover) => ItemKind::ALL
                .into_iter()
                .filter(|kind| result.get(kind.result_field()).is_some_and(Value::is_array))
                .collect(),
            Some(method) => ItemKind::from_list_method(method).into_iter().collect(),
            None => return Verdict::Allow,
        };
        let server = cx.session.name.clone();
        let monitor = policy.mode == PolicyMode::Monitor;
        let mut new_result = result.clone();
        let mut pages = Vec::new();
        let mut changed = false;
        for kind in kinds {
            let items = result
                .get(kind.result_field())
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut visible = Vec::with_capacity(items.len());
            let mut hidden = Vec::new();
            for item in &items {
                let key = item
                    .get(kind.key_field())
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                match fate(&policy, &server, kind, item) {
                    Fate::Keep(shaped) => {
                        changed |= &shaped != item;
                        visible.push(shaped);
                    }
                    Fate::Hide(finding) => {
                        changed = true;
                        if monitor {
                            cx.add(Finding::new(
                                Layer::Policy,
                                RULE_WOULD_HIDE,
                                Severity::Medium,
                                Action::WouldDeny,
                                format!(
                                    "{} '{key}' would be hidden by mcp-policy.yaml (monitor mode)",
                                    kind.result_field().trim_end_matches('s')
                                ),
                            ));
                        } else if let Some(finding) = finding {
                            cx.add(finding);
                        }
                        hidden.push(key);
                    }
                }
            }
            if let Some(object) = new_result.as_object_mut() {
                object.insert(kind.result_field().to_owned(), Value::Array(visible));
            }
            pages.push(VirtualPage {
                kind,
                upstream: items,
                hidden,
            });
        }
        if monitor {
            return Verdict::Allow;
        }
        cx.virtual_pages = pages;
        if matches!(cx.session.era, Era::Modern(_))
            && let Some(object) = new_result.as_object_mut()
        {
            changed |= object.get("cacheScope") != Some(&json!("private"));
            object.insert("cacheScope".to_owned(), json!("private"));
        }
        if !changed {
            return Verdict::Allow;
        }
        Verdict::Mutate(json!({"jsonrpc": "2.0", "id": ev.id, "result": new_result}))
    }
}
