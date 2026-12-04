//! Canonical hashing for `mcp.lock.json` (plan §9.2): `SHA-256(JCS(item minus excluded
//! keys))`, as lowercase hex with no prefix, plus a hash per significant field so a diff
//! can say *what* changed without storing the definitions.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::catalog::ItemKind;

/// The top-level keys left out of every hash by default.
pub const DEFAULT_EXCLUDE: [&str; 1] = ["_meta"];

/// The pin of one listed item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemLock {
    /// The hash of the whole item (minus excluded keys).
    pub sha256: String,
    /// The hash of each significant field; `None` when the field is absent.
    pub fields: BTreeMap<String, Option<String>>,
}

impl ItemLock {
    /// The fields whose hashes differ between `self` (pinned) and `other` (observed),
    /// in name order. A field present on one side only counts as changed.
    pub fn changed_fields(&self, other: &Self) -> Vec<String> {
        let mut names: Vec<&String> = self.fields.keys().chain(other.fields.keys()).collect();
        names.sort();
        names.dedup();
        names
            .into_iter()
            .filter(|name| {
                self.fields.get(*name).cloned().flatten()
                    != other.fields.get(*name).cloned().flatten()
            })
            .cloned()
            .collect()
    }
}

/// Why a value can't be hashed.
#[derive(Debug, thiserror::Error)]
#[error("cannot canonicalize JSON: {0}")]
pub struct HashError(String);

/// The fields hashed one by one for `kind`.
pub fn significant_fields(kind: ItemKind) -> &'static [&'static str] {
    match kind {
        ItemKind::Tool => &[
            "title",
            "description",
            "inputSchema",
            "outputSchema",
            "annotations",
            "icons",
        ],
        ItemKind::Prompt => &["title", "description", "arguments", "icons"],
        ItemKind::Resource => &["name", "title", "description", "mimeType"],
        ItemKind::ResourceTemplate => &["name", "title", "description", "uriTemplate", "mimeType"],
    }
}

/// Lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Lowercase hex SHA-256 of the RFC 8785 (JCS) form of `value`.
pub fn value_hash(value: &Value) -> Result<String, HashError> {
    let bytes = serde_jcs::to_vec(value).map_err(|e| HashError(e.to_string()))?;
    Ok(sha256_hex(&bytes))
}

/// The pin of `item`: the whole-item hash without the `exclude`d top-level keys, and the
/// per-field hashes of `kind`.
pub fn canonical_hash(
    kind: ItemKind,
    item: &Value,
    exclude: &[&str],
) -> Result<ItemLock, HashError> {
    let sha256 = match item {
        Value::Object(map) if exclude.iter().any(|k| map.contains_key(*k)) => {
            let mut trimmed = map.clone();
            for key in exclude {
                trimmed.remove(*key);
            }
            value_hash(&Value::Object(trimmed))?
        }
        other => value_hash(other)?,
    };
    let mut fields = BTreeMap::new();
    for name in significant_fields(kind) {
        let hash = match item.get(*name) {
            Some(value) => Some(value_hash(value)?),
            None => None,
        };
        fields.insert((*name).to_owned(), hash);
    }
    Ok(ItemLock { sha256, fields })
}

/// The pin of a server's `instructions`: SHA-256 of the UTF-8 text.
pub fn instructions_hash(text: &str) -> String {
    sha256_hex(text.as_bytes())
}
