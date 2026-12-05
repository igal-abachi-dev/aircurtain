//! `LockVerifier` (plan §9.2 "Verification results", §10 #1–#4): checks every listed item,
//! and the server's `instructions` and `serverInfo`, against `mcp.lock.json`.
//!
//! - no lockfile: trust on first use. Each item gets one `Info` `lock_unpinned` finding
//!   and nothing is blocked;
//! - **match**: kept (and unblocked if an earlier listing had drifted);
//! - **mismatch** (a rug pull): removed from the result, blocked in the catalog so calls
//!   are denied with `-32011`, and a `Critical` `lock_mismatch` finding names the changed
//!   fields. With [`OnMismatch::BlockAll`] the whole list is denied instead;
//! - **new**: hidden in locked mode (`High` `lock_new_hidden`), otherwise kept with a
//!   `Medium` `lock_new_pending_pin`;
//! - **removed** (known on the last page): `Info` `lock_removed`.
//!
//! Every path that lists goes through here: each paginated page, `server/discover`, the
//! re-lists after `list_changed` and the synthetic cold-start refresh, since they are all
//! server results in the same pipeline.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use ac_proto::{AcCode, Method, event::ServerResult, meta::ResultType};
use serde_json::{Map, Value, json};

use crate::{
    Action, Finding, FrameCtx, Hook, Interceptor, Interest, Layer, PolicyMode, Severity, Stage,
    Verdict,
    catalog::{BlockReason, ItemKind},
    lock::{ItemLock, LockSnapshot, canonical_hash, instructions_hash},
};

/// A pinned item changed.
pub const RULE_MISMATCH: &str = "lock_mismatch";
/// An item that isn't pinned, hidden in locked mode.
pub const RULE_NEW_HIDDEN: &str = "lock_new_hidden";
/// An item that isn't pinned, shown in dev and policy modes.
pub const RULE_NEW_PENDING: &str = "lock_new_pending_pin";
/// A pinned item is no longer listed.
pub const RULE_REMOVED: &str = "lock_removed";
/// No lockfile: the item is observed, not verified.
pub const RULE_UNPINNED: &str = "lock_unpinned";
/// The server's `instructions` changed.
pub const RULE_INSTRUCTIONS: &str = "lock_instructions_mismatch";
/// The server's `serverInfo.version` changed.
pub const RULE_VERSION: &str = "server_version_changed";

/// What a mismatch does to the list it is in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OnMismatch {
    /// Remove the drifted item; the rest of the list goes through.
    #[default]
    HideItem,
    /// Deny the whole list (`floor.lock_on_mismatch: block_all`).
    BlockAll,
}

/// Where catalog snapshots and lock alerts go (the trace store and the UI). Both default
/// to doing nothing.
pub trait LockEvents: Send + Sync {
    /// A definition was observed whose hash differs from the last one seen for it.
    fn snapshot(&self, _server: &str, _kind: ItemKind, _key: &str, _sha256: &str, _item: &Value) {}
    /// A `Critical` lock finding.
    fn alert(&self, _session: &str, _server: &str, _finding: &Finding) {}
}

/// Discards lock events.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoLockEvents;

impl LockEvents for NoLockEvents {}

type ItemId = (Arc<str>, ItemKind, String);

#[derive(Default)]
struct Memory {
    /// Items already announced as unpinned (TOFU findings are once per item).
    announced: HashSet<ItemId>,
    /// The last snapshot hash per item (snapshots are sent on change only).
    snapshots: HashMap<ItemId, String>,
    /// Keys seen so far in a paginated listing, per session and kind.
    pages: HashMap<(Arc<str>, ItemKind), HashSet<String>>,
}

/// Verifies list results against the lockfile.
pub struct LockVerifier {
    on_mismatch: OnMismatch,
    events: Arc<dyn LockEvents>,
    memory: Mutex<Memory>,
}

impl std::fmt::Debug for LockVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LockVerifier")
            .field("on_mismatch", &self.on_mismatch)
            .finish_non_exhaustive()
    }
}

impl Default for LockVerifier {
    fn default() -> Self {
        Self::new(OnMismatch::default(), Arc::new(NoLockEvents))
    }
}

/// The outcome of verifying one list.
struct Checked {
    kept: Vec<Value>,
    changed: bool,
    deny: bool,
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

impl LockVerifier {
    /// A verifier reporting to `events`.
    pub fn new(on_mismatch: OnMismatch, events: Arc<dyn LockEvents>) -> Self {
        Self {
            on_mismatch,
            events,
            memory: Mutex::new(Memory::default()),
        }
    }

    fn memory(&self) -> MutexGuard<'_, Memory> {
        self.memory.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn critical(&self, cx: &mut FrameCtx, finding: Finding) {
        self.events
            .alert(&cx.session.id, &cx.session.name, &finding);
        cx.add(finding);
    }

    /// Verifies one page of `kind`.
    fn check_items(
        &self,
        cx: &mut FrameCtx,
        lock: &LockSnapshot,
        kind: ItemKind,
        items: &[Value],
        (first, last): (bool, bool),
    ) -> Checked {
        let server = cx.session.name.clone();
        let exclude = lock.exclude();
        let pinned_server = lock.server(&server);
        let locked = cx.session.policy_mode == PolicyMode::Locked;
        let page_key = (cx.session.id.clone(), kind);
        if first {
            self.memory().pages.remove(&page_key);
        }
        let mut out = Checked {
            kept: Vec::with_capacity(items.len()),
            changed: false,
            deny: false,
        };
        for item in items {
            let Some(key) = item.get(kind.key_field()).and_then(Value::as_str) else {
                out.kept.push(item.clone());
                continue;
            };
            let id: ItemId = (server.clone(), kind, key.to_owned());
            let observed = canonical_hash(kind, item, &exclude).ok();
            {
                let mut memory = self.memory();
                memory
                    .pages
                    .entry(page_key.clone())
                    .or_default()
                    .insert(key.to_owned());
                if let Some(pin) = &observed
                    && memory.snapshots.get(&id) != Some(&pin.sha256)
                {
                    memory.snapshots.insert(id.clone(), pin.sha256.clone());
                    self.events.snapshot(&server, kind, key, &pin.sha256, item);
                }
            }
            let detail = |extra: Map<String, Value>| {
                let mut detail = Map::new();
                detail.insert("kind".into(), json!(kind.result_field()));
                detail.insert("key".into(), json!(key));
                detail.extend(extra);
                Value::Object(detail)
            };
            if !lock.is_present() {
                if self.memory().announced.insert(id) {
                    cx.add(finding(
                        RULE_UNPINNED,
                        Severity::Info,
                        Action::Allowed,
                        format!("{key} is not pinned (no lockfile; run `aircurtain lock`)"),
                        detail(Map::new()),
                    ));
                }
                out.kept.push(item.clone());
                continue;
            }
            match pinned_server.and_then(|s| s.items(kind).get(key)) {
                Some(pin) if observed.as_ref().is_some_and(|o| o.sha256 == pin.sha256) => {
                    let mut catalog = cx.catalog.write();
                    if matches!(
                        catalog.virtual_.blocked.get(&(kind, key.to_owned())),
                        Some(BlockReason::LockMismatch { .. } | BlockReason::Unpinned)
                    ) {
                        catalog.unblock(kind, key);
                    }
                    out.kept.push(item.clone());
                }
                Some(pin) => {
                    let fields = changed_fields(pin, observed.as_ref());
                    cx.catalog.write().block(
                        kind,
                        key,
                        BlockReason::LockMismatch {
                            fields_changed: fields.clone(),
                        },
                    );
                    let mut extra = Map::new();
                    extra.insert("fieldsChanged".into(), json!(fields));
                    let action = if self.on_mismatch == OnMismatch::BlockAll {
                        Action::Denied
                    } else {
                        Action::Stripped
                    };
                    self.critical(
                        cx,
                        finding(
                            RULE_MISMATCH,
                            Severity::Critical,
                            action,
                            format!(
                                "{key} no longer matches its pin ({} changed); hidden and blocked",
                                fields.join(", ")
                            ),
                            detail(extra),
                        ),
                    );
                    out.changed = true;
                    out.deny |= self.on_mismatch == OnMismatch::BlockAll;
                }
                None if locked => {
                    cx.catalog.write().block(kind, key, BlockReason::Unpinned);
                    cx.add(finding(
                        RULE_NEW_HIDDEN,
                        Severity::High,
                        Action::Stripped,
                        format!("{key} is not pinned; hidden in locked mode"),
                        detail(Map::new()),
                    ));
                    out.changed = true;
                }
                None => {
                    cx.add(finding(
                        RULE_NEW_PENDING,
                        Severity::Medium,
                        Action::Allowed,
                        format!("{key} is new and not pinned yet"),
                        detail(Map::new()),
                    ));
                    out.kept.push(item.clone());
                }
            }
        }
        if last {
            let seen = self.memory().pages.remove(&page_key).unwrap_or_default();
            if let Some(pinned) = pinned_server {
                for key in pinned.items(kind).keys().filter(|k| !seen.contains(*k)) {
                    cx.add(finding(
                        RULE_REMOVED,
                        Severity::Info,
                        Action::Allowed,
                        format!("{key} is pinned but no longer listed"),
                        json!({"kind": kind.result_field(), "key": key}),
                    ));
                }
            }
        }
        out
    }

    /// Verifies `instructions` and `serverInfo` of an `initialize` or `server/discover`
    /// result. Returns true when `instructions` must be stripped.
    fn check_server(&self, cx: &mut FrameCtx, lock: &LockSnapshot, result: &Value) -> bool {
        let Some(pinned) = lock.server(&cx.session.name) else {
            return false;
        };
        let observed = result.get("instructions").and_then(Value::as_str);
        let mut strip = false;
        match (&pinned.instructions, observed) {
            (Some(pin), Some(text)) if *pin == instructions_hash(text) => {}
            (_, Some(text)) => {
                strip = true;
                self.critical(
                    cx,
                    finding(
                        RULE_INSTRUCTIONS,
                        Severity::Critical,
                        Action::Stripped,
                        "the server's instructions no longer match their pin; removed".into(),
                        json!({"pinned": pinned.instructions, "observed": instructions_hash(text)}),
                    ),
                );
            }
            (Some(_), None) => cx.add(finding(
                RULE_REMOVED,
                Severity::Info,
                Action::Allowed,
                "the server no longer sends its pinned instructions".into(),
                json!({"kind": "instructions"}),
            )),
            (None, None) => {}
        }
        let version = result
            .pointer("/serverInfo/version")
            .and_then(Value::as_str);
        let pinned_version = pinned
            .server_info
            .as_ref()
            .and_then(|i| i.version.as_deref());
        if let (Some(pinned_version), Some(version)) = (pinned_version, version)
            && pinned_version != version
        {
            cx.add(finding(
                RULE_VERSION,
                Severity::Medium,
                Action::Allowed,
                format!("server version changed from {pinned_version} to {version}"),
                json!({"pinned": pinned_version, "observed": version}),
            ));
        }
        strip
    }
}

/// The changed significant fields; `(other)` when the hash differs but none of them do.
fn changed_fields(pin: &ItemLock, observed: Option<&ItemLock>) -> Vec<String> {
    let fields = observed.map_or_else(
        || vec!["(unhashable)".to_owned()],
        |o| pin.changed_fields(o),
    );
    if fields.is_empty() {
        vec!["(other)".to_owned()]
    } else {
        fields
    }
}

impl Interceptor for LockVerifier {
    fn name(&self) -> &'static str {
        "lock_verifier"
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
        let method = ev
            .for_method
            .clone()
            .or_else(|| cx.correlated.as_ref().map(|p| p.method.clone()));
        let Some(method) = method else {
            return Verdict::Allow;
        };
        let lock = cx.lock.clone();
        let mut new_result = result.clone();
        let mut changed = false;
        let mut deny = false;
        if let Some(kind) = ItemKind::from_list_method(&method) {
            let items = result
                .get(kind.result_field())
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice);
            let first = cx.correlated.as_ref().is_none_or(|p| p.cursor.is_none());
            let last = result.get("nextCursor").is_none_or(Value::is_null);
            let checked = self.check_items(cx, &lock, kind, items, (first, last));
            deny = checked.deny;
            if checked.changed {
                changed = true;
                if let Some(map) = new_result.as_object_mut() {
                    map.insert(kind.result_field().to_owned(), Value::Array(checked.kept));
                }
            }
        } else if method == Method::ServerDiscover || method == Method::Initialize {
            if self.check_server(cx, &lock, result) {
                changed = true;
                if let Some(object) = new_result.as_object_mut() {
                    object.remove("instructions");
                }
            }
            if method == Method::ServerDiscover {
                for kind in ItemKind::ALL {
                    let Some(items) = result.get(kind.result_field()).and_then(Value::as_array)
                    else {
                        continue;
                    };
                    let checked = self.check_items(cx, &lock, kind, items, (true, true));
                    deny |= checked.deny;
                    if checked.changed {
                        changed = true;
                        if let Some(map) = new_result.as_object_mut() {
                            map.insert(kind.result_field().to_owned(), Value::Array(checked.kept));
                        }
                    }
                }
            }
        }
        if deny {
            return Verdict::deny(
                AcCode::LockViolation,
                RULE_MISMATCH,
                "the server's catalog no longer matches mcp.lock.json",
            );
        }
        if !changed {
            return Verdict::Allow;
        }
        let id = ev.id.map_or(Value::Null, ac_proto::RpcId::to_value);
        Verdict::Mutate(json!({"jsonrpc": "2.0", "id": id, "result": new_result}))
    }
}

/// Records snapshots in the trace store (`catalog_snapshots`), without waiting for queue
/// space. Alerts need no extra row: the `Critical` finding is stored with its frame.
pub struct StoreLockEvents(pub Arc<dyn crate::StoreControl>);

impl std::fmt::Debug for StoreLockEvents {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StoreLockEvents")
    }
}

/// The store's name for `kind`.
pub fn kind_name(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::Tool => "tool",
        ItemKind::Prompt => "prompt",
        ItemKind::Resource => "resource",
        ItemKind::ResourceTemplate => "resource_template",
    }
}

impl LockEvents for StoreLockEvents {
    fn snapshot(&self, server: &str, kind: ItemKind, key: &str, sha256: &str, item: &Value) {
        let Ok(canonical) = serde_jcs::to_string(item) else {
            return;
        };
        let ts_us = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_micros()).unwrap_or(i64::MAX));
        self.0.try_record(crate::StoreRecord::CatalogSnapshot {
            server: server.to_owned(),
            kind: kind_name(kind).to_owned(),
            item: key.to_owned(),
            sha256: sha256.to_owned(),
            canonical,
            ts_us,
        });
    }
}
