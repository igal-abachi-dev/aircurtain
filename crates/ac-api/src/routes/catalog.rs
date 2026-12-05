//! `GET /api/v1/catalog/{server}` (plan §12.2): a server's catalog with lock and policy
//! status, from the latest recorded definitions.

use ac_engine::{
    PolicyMode,
    catalog::ItemKind,
    lock::{DEFAULT_EXCLUDE, LockFile, canonical_hash},
    policy::{CompiledPolicy, ToolLookup},
};
use axum::{
    Json,
    extract::{Path, State},
    response::{IntoResponse, Response},
};
use serde_json::Value;

use super::with_store;
use crate::{
    dto::{CatalogDto, CatalogItemDto, LockStatusDto, PolicyStatusDto},
    lock_writer::kind_from_name,
    policy_writer::sha_hex,
    server::AppState,
};

/// What `policy` does with an item of `server`.
pub fn policy_status(
    policy: &CompiledPolicy,
    server: &str,
    kind: ItemKind,
    key: &str,
) -> PolicyStatusDto {
    if policy.mode == PolicyMode::Dev {
        return PolicyStatusDto::Allowed;
    }
    let rules = policy.server(server);
    let listed = |set: Option<&ac_engine::policy::compiled::NameSet>| {
        if set.is_some_and(|s| s.matches(key)) {
            PolicyStatusDto::Allowed
        } else {
            PolicyStatusDto::Hidden
        }
    };
    match kind {
        ItemKind::Tool => match policy.tool_rule(server, key) {
            ToolLookup::Rule { rule, .. } if rule.allow => PolicyStatusDto::Allowed,
            ToolLookup::Rule { .. } => PolicyStatusDto::Denied,
            ToolLookup::Unlisted | ToolLookup::NoServer => PolicyStatusDto::Hidden,
        },
        ItemKind::Prompt => listed(rules.and_then(|r| r.prompts.as_ref())),
        ItemKind::Resource | ItemKind::ResourceTemplate => {
            listed(rules.and_then(|r| r.resources.as_ref()))
        }
    }
}

/// The catalog of one server.
pub async fn get(State(state): State<AppState>, Path(server): Path<String>) -> Response {
    let lock_path = state.lock_path.clone();
    let policy = state.policy.as_ref().map_or_else(
        || std::sync::Arc::new(CompiledPolicy::dev()),
        |p| p.current(),
    );
    let name = server.clone();
    let result = with_store(&state, move |store| {
        let rows = store.latest_snapshots(Some(&name))?;
        let lock_text = lock_path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok());
        let lock = lock_text.as_deref().and_then(|t| LockFile::parse(t).ok());
        let pinned_server = lock.as_ref().and_then(|l| l.servers.get(&name));
        let mut items = Vec::new();
        for row in rows {
            let Some(kind) = kind_from_name(&row.kind) else {
                continue;
            };
            let definition: Value =
                serde_json::from_str(&row.canonical).unwrap_or(Value::String(row.canonical));
            let observed = canonical_hash(kind, &definition, &DEFAULT_EXCLUDE).ok();
            let pinned = pinned_server.and_then(|s| s.items(kind).get(&row.item));
            let mut pinned_definition = None;
            let lock = match (pinned_server, pinned, &observed) {
                (None, _, _) => LockStatusDto::Unpinned,
                (Some(_), None, _) => LockStatusDto::New,
                (Some(_), Some(pin), Some(seen)) if pin.sha256 == seen.sha256 => {
                    LockStatusDto::Pinned
                }
                (Some(_), Some(pin), seen) => {
                    // The pinned version, if the store still has it.
                    pinned_definition = store
                        .catalog_history(&name, &row.kind, &row.item)?
                        .into_iter()
                        .filter_map(|h| serde_json::from_str::<Value>(&h.canonical).ok())
                        .find(|d| {
                            canonical_hash(kind, d, &DEFAULT_EXCLUDE)
                                .is_ok_and(|h| h.sha256 == pin.sha256)
                        });
                    LockStatusDto::Mismatch {
                        fields_changed: seen
                            .as_ref()
                            .map(|seen| pin.changed_fields(seen))
                            .unwrap_or_default(),
                    }
                }
            };
            items.push(CatalogItemDto {
                kind: row.kind,
                policy: policy_status(&policy, &name, kind, &row.item),
                key: row.item,
                definition,
                pinned_definition,
                lock,
                token_estimate: None,
                lint: Vec::new(),
            });
        }
        Ok(CatalogDto {
            server: name,
            items,
            lock_sha: lock_text.as_deref().map(sha_hex),
        })
    })
    .await;
    match result {
        Ok(catalog) => Json(catalog).into_response(),
        Err(response) => response,
    }
}
