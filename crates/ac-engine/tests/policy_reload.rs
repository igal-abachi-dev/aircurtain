//! E10-EN01-T04: the compiled policy snapshot and hot reload.

use std::{
    path::Path,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use ac_engine::{
    PolicyMode,
    catalog::CatalogHandle,
    ctx::{FrameCtx, SessionView},
    policy::{MatchedBy, PolicyLoader, PolicyStore, ReloadOutcome, ToolLookup},
};
use indexmap::IndexMap;

fn policy(tools: &str) -> String {
    format!("version: 1\nservers:\n  pg:\n    tools:\n{tools}")
}

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
}

fn loader(path: &Path, locked: bool) -> PolicyLoader {
    PolicyLoader {
        path: path.to_path_buf(),
        workspace: path.parent().unwrap().to_path_buf(),
        ctx_overrides: IndexMap::new(),
        locked,
    }
}

fn allowed(store: &PolicyStore, tool: &str) -> bool {
    store.current().allowed_rule("pg", tool).is_some()
}

fn wait_for(rx: &mpsc::Receiver<ReloadOutcome>, want_ok: bool) -> ReloadOutcome {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let outcome = rx.recv_timeout(left).expect("no reload within 10 s");
        if matches!(outcome, ReloadOutcome::Reloaded(_)) == want_ok {
            return outcome;
        }
    }
}

#[test]
fn hot_reload_swaps_policy() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mcp-policy.yaml");
    write(&path, &policy("      query: { allow: true }\n"));
    let store = PolicyStore::open(loader(&path, false)).unwrap();
    assert_eq!(store.current().mode, PolicyMode::Policy);
    assert!(allowed(&store, "query"));
    assert!(!allowed(&store, "drop"));
    let first_sha = store.current().source.clone().unwrap().sha256;
    let (tx, rx) = mpsc::channel();
    store.on_reload(move |outcome| {
        let _ = tx.send(outcome.clone());
    });
    let watcher = store.watch().unwrap();
    assert!(watcher.is_some());
    // Unrelated files in the same directory don't trigger reloads.
    write(&dir.path().join("other.txt"), "x");
    std::thread::sleep(Duration::from_millis(100));
    write(
        &path,
        &policy("      query: { allow: true }\n      drop: { allow: true }\n"),
    );
    let ReloadOutcome::Reloaded(new) = wait_for(&rx, true) else {
        unreachable!()
    };
    assert!(new.allowed_rule("pg", "drop").is_some());
    assert!(allowed(&store, "drop"));
    assert_ne!(store.current().source.clone().unwrap().sha256, first_sha);
    assert!(store.last_error().is_none());
}

#[test]
fn bad_reload_keeps_previous() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mcp-policy.yaml");
    write(&path, &policy("      query: { allow: true }\n"));
    let store = PolicyStore::open(loader(&path, false)).unwrap();
    let (tx, rx) = mpsc::channel();
    store.on_reload(move |outcome| {
        let _ = tx.send(outcome.clone());
    });
    let _watcher = store.watch().unwrap();
    // A type error, then a bad CEL rule: neither may take effect.
    write(&path, &policy("      query: { allow: maybe }\n"));
    let ReloadOutcome::Failed(error) = wait_for(&rx, false) else {
        unreachable!()
    };
    assert!(error.to_string().contains(":5:"), "{error}");
    assert!(allowed(&store, "query"));
    assert!(store.last_error().is_some());
    let bad_cel = "      query:\n        when:\n          - { id: r1, rule: \"args.x <=\" }\n";
    assert!(store_reload_fails(&store, &path, &policy(bad_cel)));
    assert!(allowed(&store, "query"), "the previous policy stays");
    // A later good edit clears the error.
    write(&path, &policy("      query: { allow: false }\n"));
    assert!(matches!(store.reload(), ReloadOutcome::Reloaded(_)));
    assert!(!allowed(&store, "query"));
    assert!(store.last_error().is_none());
}

fn store_reload_fails(store: &PolicyStore, path: &Path, text: &str) -> bool {
    write(path, text);
    match store.reload() {
        ReloadOutcome::Failed(error) => {
            assert!(
                error.0.iter().any(|d| d.rule.as_deref() == Some("r1")),
                "{error}"
            );
            true
        }
        ReloadOutcome::Reloaded(_) => false,
    }
}

#[test]
fn locked_mode_does_not_watch() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mcp-policy.yaml");
    write(&path, &policy("      query: { allow: true }\n"));
    let store = PolicyStore::open(loader(&path, true)).unwrap();
    assert_eq!(store.current().mode, PolicyMode::Locked);
    assert!(store.watch().unwrap().is_none());
    // Editing the file changes nothing.
    write(&path, &policy("      query: { allow: false }\n"));
    std::thread::sleep(Duration::from_millis(600));
    assert!(allowed(&store, "query"));
}

#[test]
fn inflight_frame_keeps_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mcp-policy.yaml");
    write(
        &path,
        &policy(
            "      query: { allow: true }\n      \"q*\": { allow: false }\n      \"*\": { allow: false }\n",
        ),
    );
    let store = PolicyStore::open(loader(&path, false)).unwrap();
    let mut cx = FrameCtx::new(
        Arc::new(SessionView::new("s1", "pg")),
        CatalogHandle::default(),
    );
    cx.policy = store.current();
    assert!(matches!(
        cx.policy.tool_rule("pg", "query"),
        ToolLookup::Rule {
            by: MatchedBy::Exact,
            ..
        }
    ));
    write(&path, &policy("      \"*\": { allow: true }\n"));
    assert!(matches!(store.reload(), ReloadOutcome::Reloaded(_)));
    // The in-flight frame still sees the old rules; new frames see the new ones.
    assert!(cx.policy.allowed_rule("pg", "query").is_some());
    assert!(cx.policy.allowed_rule("pg", "quux").is_none());
    assert!(matches!(
        cx.policy.tool_rule("pg", "quux"),
        ToolLookup::Rule {
            by: MatchedBy::Glob(_),
            ..
        }
    ));
    assert!(store.current().allowed_rule("pg", "quux").is_some());
    assert!(matches!(
        store.current().tool_rule("pg", "quux"),
        ToolLookup::Rule {
            by: MatchedBy::Star,
            ..
        }
    ));
    assert!(matches!(
        store.current().tool_rule("other", "x"),
        ToolLookup::NoServer
    ));
}
