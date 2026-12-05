//! `LockWriter` (plan §7.6, §9.2): pin, pin-all and unpin from the UI.
//!
//! Hashes come from the latest recorded definition of each item in the trace database
//! (`catalog_snapshots`, which `CatalogCommit` fills only with verified listings). The
//! lockfile is loaded (or started empty), changed, and written in its canonical form
//! (sorted, pretty, trailing newline) with `atomic_write`, but only if the file still
//! hashes to what the caller last saw (compare-and-swap).

use std::path::Path;

use ac_engine::{
    catalog::ItemKind,
    fsutil,
    lock::{DEFAULT_EXCLUDE, LockFile, canonical_hash},
};
use ac_store::rows::SnapshotRow;
use serde_json::Value;

use crate::policy_writer::sha_hex;

/// Why a lock write failed.
#[derive(Debug, thiserror::Error)]
pub enum LockWriteError {
    /// The file changed since the caller read it (HTTP 409).
    #[error("mcp.lock.json changed on disk (now {current:?})")]
    Conflict {
        /// Its hash now (`None`: it doesn't exist).
        current: Option<String>,
    },
    /// No recorded definition to pin.
    #[error("no recorded definition of {kind} '{key}' on server '{server}'")]
    NotFound {
        /// The server.
        server: String,
        /// The kind.
        kind: &'static str,
        /// The key.
        key: String,
    },
    /// The lockfile is invalid, or a hash failed.
    #[error("{0}")]
    Invalid(String),
    /// Reading or writing failed.
    #[error("{0}")]
    Io(String),
}

/// The stored name of a kind (`catalog_snapshots.kind`).
pub fn kind_name(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::Tool => "tool",
        ItemKind::Prompt => "prompt",
        ItemKind::Resource => "resource",
        ItemKind::ResourceTemplate => "resource_template",
    }
}

/// The kind for a stored name.
pub fn kind_from_name(name: &str) -> Option<ItemKind> {
    ItemKind::ALL.into_iter().find(|k| kind_name(*k) == name)
}

/// The written result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockWritten {
    /// The new file hash.
    pub sha: String,
    /// Items pinned or unpinned.
    pub changed: usize,
}

fn current(path: &Path) -> Result<(Option<String>, LockFile), LockWriteError> {
    if !path.is_file() {
        return Ok((
            None,
            LockFile::new(format!("aircurtain {}", env!("CARGO_PKG_VERSION"))),
        ));
    }
    let text = std::fs::read_to_string(path).map_err(|e| LockWriteError::Io(e.to_string()))?;
    let lock = LockFile::parse(&text).map_err(|e| LockWriteError::Invalid(e.to_string()))?;
    Ok((Some(sha_hex(&text)), lock))
}

/// Runs `change` on the lockfile at `path` if its hash is still `base_sha` (`None`:
/// the caller saw no file; `Some("")` is never a match). Without `base_sha` the check
/// is skipped (`check: false`, for the CLI).
fn update(
    path: &Path,
    base_sha: Option<&str>,
    check: bool,
    change: impl FnOnce(&mut LockFile) -> Result<usize, LockWriteError>,
) -> Result<LockWritten, LockWriteError> {
    let (sha, mut lock) = current(path)?;
    if check && sha.as_deref() != base_sha {
        return Err(LockWriteError::Conflict { current: sha });
    }
    let changed = change(&mut lock)?;
    let text = lock.to_text();
    fsutil::atomic_write(path, text.as_bytes()).map_err(|e| LockWriteError::Io(e.to_string()))?;
    Ok(LockWritten {
        sha: sha_hex(&text),
        changed,
    })
}

fn pin_row(lock: &mut LockFile, row: &SnapshotRow) -> Result<bool, LockWriteError> {
    let Some(kind) = kind_from_name(&row.kind) else {
        return Ok(false);
    };
    let item: Value = serde_json::from_str(&row.canonical)
        .map_err(|e| LockWriteError::Invalid(format!("{}: {e}", row.item)))?;
    let pin = canonical_hash(kind, &item, &DEFAULT_EXCLUDE)
        .map_err(|e| LockWriteError::Invalid(e.to_string()))?;
    let slot = lock
        .servers
        .entry(row.server.clone())
        .or_default()
        .items_mut(kind);
    Ok(slot.insert(row.item.clone(), pin.clone()) != Some(pin))
}

/// Pins one item from `rows` (the latest snapshots).
pub fn pin(
    path: &Path,
    rows: &[SnapshotRow],
    server: &str,
    kind: ItemKind,
    key: &str,
    base_sha: Option<&str>,
    check: bool,
) -> Result<LockWritten, LockWriteError> {
    let row = rows
        .iter()
        .find(|r| r.server == server && r.kind == kind_name(kind) && r.item == key)
        .ok_or_else(|| LockWriteError::NotFound {
            server: server.to_owned(),
            kind: kind_name(kind),
            key: key.to_owned(),
        })?;
    update(path, base_sha, check, |lock| {
        Ok(usize::from(pin_row(lock, row)?))
    })
}

/// Pins every recorded item of `server`.
pub fn pin_all(
    path: &Path,
    rows: &[SnapshotRow],
    server: &str,
    base_sha: Option<&str>,
    check: bool,
) -> Result<LockWritten, LockWriteError> {
    let mine: Vec<&SnapshotRow> = rows.iter().filter(|r| r.server == server).collect();
    if mine.is_empty() {
        return Err(LockWriteError::NotFound {
            server: server.to_owned(),
            kind: "item",
            key: "*".to_owned(),
        });
    }
    update(path, base_sha, check, |lock| {
        let mut changed = 0;
        for row in mine {
            changed += usize::from(pin_row(lock, row)?);
        }
        Ok(changed)
    })
}

/// Removes one pin.
pub fn unpin(
    path: &Path,
    server: &str,
    kind: ItemKind,
    key: &str,
    base_sha: Option<&str>,
    check: bool,
) -> Result<LockWritten, LockWriteError> {
    update(path, base_sha, check, |lock| {
        Ok(lock
            .servers
            .get_mut(server)
            .and_then(|s| s.items_mut(kind).remove(key))
            .map_or(0, |_| 1))
    })
}
