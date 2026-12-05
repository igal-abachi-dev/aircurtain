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

/// The RFC 8785 (JCS) form of `value`.
fn jcs(value: &Value) -> Result<Vec<u8>, HashError> {
    serde_jcs::to_vec(value).map_err(|e| HashError(e.to_string()))
}

/// Lowercase hex SHA-256 of the RFC 8785 (JCS) form of `value`.
pub fn value_hash(value: &Value) -> Result<String, HashError> {
    Ok(sha256_hex(&jcs(value)?))
}

/// The pin of `item`: the whole-item hash without the `exclude`d top-level keys, and the
/// per-field hashes of `kind`.
///
/// Each top-level member is canonicalized once. The JCS form of an object is its members,
/// sorted by the UTF-16 code units of their keys, as `"key":value` joined by commas in
/// braces, so the whole-item bytes are assembled from the members' bytes, and the field
/// hashes reuse them. This produces the same bytes as canonicalizing the trimmed item.
pub fn canonical_hash(
    kind: ItemKind,
    item: &Value,
    exclude: &[&str],
) -> Result<ItemLock, HashError> {
    let Value::Object(map) = item else {
        let fields = significant_fields(kind)
            .iter()
            .map(|name| ((*name).to_owned(), None))
            .collect();
        return Ok(ItemLock {
            sha256: value_hash(item)?,
            fields,
        });
    };
    let mut members = Vec::with_capacity(map.len());
    for (key, value) in map {
        if !exclude.contains(&key.as_str()) {
            members.push((key.encode_utf16().collect::<Vec<u16>>(), key, jcs(value)?));
        }
    }
    members.sort_by(|a, b| a.0.cmp(&b.0));
    let size: usize = members.iter().map(|(_, k, v)| k.len() + v.len() + 4).sum();
    let mut whole = Vec::with_capacity(size + 2);
    whole.push(b'{');
    for (i, (_, key, bytes)) in members.iter().enumerate() {
        if i > 0 {
            whole.push(b',');
        }
        whole.extend_from_slice(&jcs(&Value::String((*key).clone()))?);
        whole.push(b':');
        whole.extend_from_slice(bytes);
    }
    whole.push(b'}');
    let mut fields = BTreeMap::new();
    for name in significant_fields(kind) {
        let hash = match members.iter().find(|(_, key, _)| key.as_str() == *name) {
            Some((_, _, bytes)) => Some(sha256_hex(bytes)),
            // An excluded significant field is still hashed on its own.
            None => map.get(*name).map(value_hash).transpose()?,
        };
        fields.insert((*name).to_owned(), hash);
    }
    Ok(ItemLock {
        sha256: sha256_hex(&whole),
        fields,
    })
}

/// The pin of a server's `instructions`: SHA-256 of the UTF-8 text.
pub fn instructions_hash(text: &str) -> String {
    sha256_hex(text.as_bytes())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// The hash of the trimmed item, canonicalized in one piece (the definition).
    fn reference(item: &Value, exclude: &[&str]) -> String {
        let mut trimmed = item.clone();
        if let Some(map) = trimmed.as_object_mut() {
            for key in exclude {
                map.remove(*key);
            }
        }
        value_hash(&trimmed).unwrap()
    }

    #[test]
    fn assembled_hash_equals_whole_item_canonicalization() {
        let items = [
            json!({"name": "echo", "description": "Echo", "inputSchema": {"type": "object",
                "properties": {"b": {"type": "number"}, "a": {"type": "string"}}},
                "_meta": {"x": 1}}),
            // Keys whose UTF-16 order differs from their UTF-8 order, escapes, numbers.
            json!({"\u{e000}": 1, "\u{1f600}": 2, "a\"b": "q\n\u{7}", "Z": 1.5e300,
                "z": -0.0, "n": 9007199254740991u64, "": null, "\u{0080}": [true, {}]}),
            json!({}),
            json!({"_meta": {}}),
            json!({"description": "only excluded", "title": "t", "_meta": null}),
        ];
        for item in &items {
            for exclude in [&DEFAULT_EXCLUDE[..], &[], &["description", "_meta"]] {
                let lock = canonical_hash(ItemKind::Tool, item, exclude).unwrap();
                assert_eq!(
                    lock.sha256,
                    reference(item, exclude),
                    "{item} minus {exclude:?}"
                );
                for name in significant_fields(ItemKind::Tool) {
                    assert_eq!(
                        lock.fields[*name],
                        item.get(*name).map(|v| value_hash(v).unwrap()),
                        "{name} of {item}"
                    );
                }
            }
        }
        // Integers JCS can't represent fail either way.
        let unsafe_int = json!({"n": 12_345_678_901_234_567u64});
        assert!(value_hash(&unsafe_int).is_err());
        assert!(canonical_hash(ItemKind::Tool, &unsafe_int, &DEFAULT_EXCLUDE).is_err());
        for scalar in [json!("text"), json!(3), json!([1, 2])] {
            let lock = canonical_hash(ItemKind::Prompt, &scalar, &DEFAULT_EXCLUDE).unwrap();
            assert_eq!(lock.sha256, value_hash(&scalar).unwrap());
            assert!(lock.fields.values().all(Option::is_none));
        }
    }
}
