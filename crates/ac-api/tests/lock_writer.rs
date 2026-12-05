//! E10-EN04-T05: `LockWriter`.

use ac_api::{
    lock_writer::{LockWriteError, pin, pin_all, unpin},
    policy_writer::sha_hex,
};
use ac_engine::{
    catalog::ItemKind,
    lock::{DEFAULT_EXCLUDE, LockFile, canonical_hash},
};
use ac_store::rows::SnapshotRow;
use serde_json::{Value, json};

fn row(server: &str, kind: &str, item: &str, def: &Value) -> SnapshotRow {
    SnapshotRow {
        server: server.to_owned(),
        kind: kind.to_owned(),
        item: item.to_owned(),
        sha256: String::new(),
        canonical: def.to_string(),
        first_seen: 1,
        last_seen: 2,
    }
}

fn query() -> Value {
    json!({"name": "query", "description": "Run SQL", "inputSchema": {"type": "object"}})
}

fn rows() -> Vec<SnapshotRow> {
    vec![
        row("db", "tool", "query", &query()),
        row(
            "db",
            "tool",
            "export",
            &json!({"name": "export", "description": "Export", "inputSchema": {"type": "object"}}),
        ),
        row(
            "db",
            "prompt",
            "summarize",
            &json!({"name": "summarize", "description": "Summarize"}),
        ),
        row(
            "db",
            "resource",
            "file:///a.md",
            &json!({"uri": "file:///a.md", "name": "a"}),
        ),
        row(
            "github",
            "tool",
            "list_issues",
            &json!({"name": "list_issues", "inputSchema": {"type": "object"}}),
        ),
    ]
}

#[test]
fn pin_adds_item_hash() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mcp.lock.json");
    // No file yet: the caller saw none (None).
    let written = pin(&path, &rows(), "db", ItemKind::Tool, "query", None, true).unwrap();
    assert_eq!(written.changed, 1);
    let lock = LockFile::read(&path).unwrap();
    let expected = canonical_hash(ItemKind::Tool, &query(), &DEFAULT_EXCLUDE).unwrap();
    assert_eq!(lock.servers["db"].tools["query"], expected);
    assert_eq!(lock.servers["db"].tools.len(), 1);
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(written.sha, sha_hex(&text));
    // Pinning again changes nothing.
    let again = pin(
        &path,
        &rows(),
        "db",
        ItemKind::Tool,
        "query",
        Some(&written.sha),
        true,
    )
    .unwrap();
    assert_eq!(again.changed, 0);
    // Unpin.
    let gone = unpin(&path, "db", ItemKind::Tool, "query", Some(&again.sha), true).unwrap();
    assert_eq!(gone.changed, 1);
    assert!(
        LockFile::read(&path).unwrap().servers["db"]
            .tools
            .is_empty()
    );
    // Unknown items are an error, and the file is untouched.
    let before = std::fs::read_to_string(&path).unwrap();
    assert!(matches!(
        pin(
            &path,
            &rows(),
            "db",
            ItemKind::Tool,
            "nope",
            Some(&gone.sha),
            true
        ),
        Err(LockWriteError::NotFound { .. })
    ));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
}

#[test]
fn pin_all_is_deterministic() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a.json");
    let b = dir.path().join("b.json");
    let forward = rows();
    let mut backward = rows();
    backward.reverse();
    let one = pin_all(&a, &forward, "db", None, true).unwrap();
    let two = pin_all(&b, &backward, "db", None, true).unwrap();
    assert_eq!(one.changed, 4);
    let (ta, tb) = (
        std::fs::read_to_string(&a).unwrap(),
        std::fs::read_to_string(&b).unwrap(),
    );
    assert_eq!(ta, tb);
    assert_eq!(one.sha, two.sha);
    let lock = LockFile::parse(&ta).unwrap();
    assert_eq!(lock.servers.len(), 1, "only db");
    assert_eq!(lock.servers["db"].tools.len(), 2);
    assert_eq!(lock.servers["db"].prompts.len(), 1);
    assert_eq!(lock.servers["db"].resources.len(), 1);
    // Re-running is a no-op with identical bytes.
    let three = pin_all(&a, &forward, "db", Some(&one.sha), true).unwrap();
    assert_eq!(three.changed, 0);
    assert_eq!(three.sha, one.sha);
    assert!(ta.ends_with('\n'));
}

#[test]
fn lock_writer_cas_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mcp.lock.json");
    let first = pin(&path, &rows(), "db", ItemKind::Tool, "query", None, true).unwrap();
    // Someone else writes in between.
    let other = pin(
        &path,
        &rows(),
        "db",
        ItemKind::Tool,
        "export",
        Some(&first.sha),
        true,
    )
    .unwrap();
    let before = std::fs::read_to_string(&path).unwrap();
    match pin_all(&path, &rows(), "github", Some(&first.sha), true) {
        Err(LockWriteError::Conflict { current }) => assert_eq!(current, Some(other.sha.clone())),
        other => panic!("{other:?}"),
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before, "untouched");
    // A caller that saw no file can't overwrite one that now exists.
    assert!(matches!(
        unpin(&path, "db", ItemKind::Tool, "query", None, true),
        Err(LockWriteError::Conflict { .. })
    ));
    // With the current hash it goes through.
    pin_all(&path, &rows(), "github", Some(&other.sha), true).unwrap();
}
