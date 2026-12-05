//! `UnicodeGuard` (plan §9.1, §10 #6 #7): hidden text in catalogs.
//!
//! Scans item names, titles and descriptions (recursively inside `inputSchema`,
//! `outputSchema` and prompt `arguments`) and the server's `instructions`:
//!
//! - tag characters → the item is removed and blocked (`Critical` `unicode_tag_chars`);
//!   in `instructions` the field is removed;
//! - zero-width, bidi and control characters → stripped in place (`Medium`
//!   `unicode_invisible_stripped`);
//! - a tool name outside `^[A-Za-z0-9_.-]{1,128}$` → removed and blocked (`High`
//!   `invalid_tool_name`);
//! - a tool whose confusable skeleton matches another server's tool of a different name
//!   → kept and flagged (`High` `confusable_tool_name`).

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock, PoisonError},
};

use ac_proto::{Method, event::ServerResult, meta::ResultType};
use serde_json::{Value, json};

use crate::{
    Action, Finding, FrameCtx, Hook, Interceptor, Interest, Layer, Severity, Stage, Verdict,
    catalog::{BlockReason, ItemKind},
    unicode::{self, Hit, Invisible},
};

/// Tag characters: item removed.
pub const RULE_TAG: &str = "unicode_tag_chars";
/// Other invisible characters: stripped.
pub const RULE_STRIPPED: &str = "unicode_invisible_stripped";
/// A tool name with characters outside the allowed set.
pub const RULE_NAME: &str = "invalid_tool_name";
/// A tool name that looks like another server's.
pub const RULE_CONFUSABLE: &str = "confusable_tool_name";

/// `(server, tool)` pairs that share one skeleton.
type SameSkeleton = Vec<(Arc<str>, String)>;

/// Tool names seen so far, by confusable skeleton (process-wide by default).
#[derive(Debug, Default)]
pub struct ConfusableRegistry(Mutex<HashMap<String, SameSkeleton>>);

impl ConfusableRegistry {
    /// The process-wide registry.
    pub fn global() -> Arc<Self> {
        static GLOBAL: OnceLock<Arc<ConfusableRegistry>> = OnceLock::new();
        GLOBAL.get_or_init(Arc::default).clone()
    }

    /// Records `server`'s tool `name`; returns another server's tool with the same
    /// skeleton and a different name, if any.
    pub fn record(&self, server: &Arc<str>, name: &str) -> Option<(String, String)> {
        let skeleton = unicode::skeleton(name);
        let mut map = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let seen = map.entry(skeleton).or_default();
        let clash = seen
            .iter()
            .find(|(s, n)| s != server && n != name)
            .map(|(s, n)| (s.to_string(), n.clone()));
        if !seen.iter().any(|(s, n)| s == server && n == name) {
            seen.push((server.clone(), name.to_owned()));
        }
        clash
    }
}

/// The floor's Unicode guard.
#[derive(Debug)]
pub struct UnicodeGuard {
    names: Arc<ConfusableRegistry>,
}

impl Default for UnicodeGuard {
    fn default() -> Self {
        Self::new(ConfusableRegistry::global())
    }
}

/// What scanning one value found.
#[derive(Default)]
struct Scan {
    tag: bool,
    stripped: Vec<Hit>,
}

impl Scan {
    /// Cleans `text` in place.
    fn clean(&mut self, text: &mut String) {
        if !unicode::has_invisible(text) {
            return;
        }
        let (clean, hits) = unicode::strip_invisible(text);
        self.tag |= hits.iter().any(|h| h.kind == Invisible::Tag);
        self.stripped.extend(hits);
        *text = clean;
    }

    fn codes(&self) -> Vec<String> {
        let mut codes: Vec<String> = self.stripped.iter().map(Hit::code).collect();
        codes.sort();
        codes.dedup();
        codes
    }
}

/// Cleans every `title`/`description` string inside a schema-like value.
fn walk(value: &mut Value, scan: &mut Scan) {
    match value {
        Value::Object(map) => {
            for (key, inner) in map.iter_mut() {
                match inner {
                    Value::String(text) if key == "description" || key == "title" => {
                        scan.clean(text);
                    }
                    other => walk(other, scan),
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|v| walk(v, scan)),
        _ => {}
    }
}

/// Cleans one listed item.
fn scan_item(item: &mut Value) -> Scan {
    let mut scan = Scan::default();
    if let Some(map) = item.as_object_mut() {
        for (key, value) in map.iter_mut() {
            match (key.as_str(), value) {
                ("name" | "title" | "description", Value::String(text)) => scan.clean(text),
                ("inputSchema" | "outputSchema" | "arguments", nested) => walk(nested, &mut scan),
                _ => {}
            }
        }
    }
    scan
}

fn finding(
    rule: &str,
    severity: Severity,
    action: Action,
    message: String,
    detail: Value,
) -> Finding {
    Finding::new(Layer::Floor, rule.to_owned(), severity, action, message).with_detail(detail)
}

impl UnicodeGuard {
    /// A guard checking names against `names`.
    pub fn new(names: Arc<ConfusableRegistry>) -> Self {
        Self { names }
    }

    /// Checks one list; returns the kept items and whether anything changed.
    fn check_items(
        &self,
        cx: &mut FrameCtx,
        kind: ItemKind,
        items: &[Value],
    ) -> (Vec<Value>, bool) {
        let mut kept = Vec::with_capacity(items.len());
        let mut changed = false;
        for original in items {
            let key = original
                .get(kind.key_field())
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let mut item = original.clone();
            let scan = scan_item(&mut item);
            let detail = |extra: Value| {
                let mut detail = json!({"kind": kind.result_field(), "key": key});
                if let (Some(d), Value::Object(e)) = (detail.as_object_mut(), extra) {
                    d.extend(e);
                }
                detail
            };
            if scan.tag {
                cx.catalog
                    .write()
                    .block(kind, &key, BlockReason::UnsafeText(RULE_TAG.into()));
                cx.add(finding(
                    RULE_TAG,
                    Severity::Critical,
                    Action::Stripped,
                    format!(
                        "{key} hides tag characters (invisible instructions); removed and blocked"
                    ),
                    detail(json!({"chars": scan.codes()})),
                ));
                changed = true;
                continue;
            }
            if kind == ItemKind::Tool && !unicode::is_valid_tool_name(&key) {
                cx.catalog
                    .write()
                    .block(kind, &key, BlockReason::UnsafeText(RULE_NAME.into()));
                cx.add(finding(
                    RULE_NAME,
                    Severity::High,
                    Action::Stripped,
                    format!("tool name {key:?} has characters outside [A-Za-z0-9_.-]; removed and blocked"),
                    detail(json!({})),
                ));
                changed = true;
                continue;
            }
            if !scan.stripped.is_empty() {
                cx.add(finding(
                    RULE_STRIPPED,
                    Severity::Medium,
                    Action::Mutated,
                    format!("invisible characters stripped from {key}"),
                    detail(json!({"chars": scan.codes()})),
                ));
                changed = true;
            }
            if kind == ItemKind::Tool
                && let Some((server, name)) = self.names.record(&cx.session.name, &key)
            {
                cx.add(finding(
                    RULE_CONFUSABLE,
                    Severity::High,
                    Action::Annotated,
                    format!("tool {key:?} looks like {name:?} of server {server:?}"),
                    detail(json!({"otherServer": server, "otherTool": name})),
                ));
            }
            kept.push(item);
        }
        (kept, changed)
    }
}

impl Interceptor for UnicodeGuard {
    fn name(&self) -> &'static str {
        "unicode_guard"
    }

    fn stage(&self) -> Stage {
        Stage::FloorPre
    }

    fn interest(&self) -> Interest {
        Interest::hooks(Hook::ServerResult).methods(
            ItemKind::ALL
                .into_iter()
                .map(ItemKind::list_method)
                .chain([Method::ServerDiscover, Method::Initialize]),
        )
    }

    fn on_server_result(&self, cx: &mut FrameCtx, ev: &ServerResult<'_>) -> Verdict {
        let Some(result) = ev.result else {
            return Verdict::Allow;
        };
        if ev.result_type != ResultType::Complete {
            return Verdict::Allow;
        }
        let Some(method) = ev
            .for_method
            .clone()
            .or_else(|| cx.correlated.as_ref().map(|p| p.method.clone()))
        else {
            return Verdict::Allow;
        };
        let mut new_result = result.clone();
        let mut changed = false;
        let kinds: Vec<ItemKind> = match ItemKind::from_list_method(&method) {
            Some(kind) => vec![kind],
            None if method == Method::ServerDiscover => ItemKind::ALL.to_vec(),
            None => Vec::new(),
        };
        for kind in kinds {
            let Some(items) = result.get(kind.result_field()).and_then(Value::as_array) else {
                continue;
            };
            let (kept, dirty) = self.check_items(cx, kind, items);
            if dirty {
                changed = true;
                if let Some(map) = new_result.as_object_mut() {
                    map.insert(kind.result_field().to_owned(), Value::Array(kept));
                }
            }
        }
        if matches!(method, Method::Initialize | Method::ServerDiscover)
            && let Some(Value::String(text)) = new_result.get_mut("instructions")
        {
            let mut scan = Scan::default();
            scan.clean(text);
            if scan.tag {
                cx.add(finding(
                    RULE_TAG,
                    Severity::Critical,
                    Action::Stripped,
                    "the server's instructions hide tag characters; removed".into(),
                    json!({"kind": "instructions", "chars": scan.codes()}),
                ));
                if let Some(map) = new_result.as_object_mut() {
                    map.remove("instructions");
                }
                changed = true;
            } else if !scan.stripped.is_empty() {
                cx.add(finding(
                    RULE_STRIPPED,
                    Severity::Medium,
                    Action::Mutated,
                    "invisible characters stripped from the server's instructions".into(),
                    json!({"kind": "instructions", "chars": scan.codes()}),
                ));
                changed = true;
            }
        }
        if !changed {
            return Verdict::Allow;
        }
        let id = ev.id.map_or(Value::Null, ac_proto::RpcId::to_value);
        Verdict::Mutate(json!({"jsonrpc": "2.0", "id": id, "result": new_result}))
    }
}
