//! The read API: FTS search, paging, frame detail.

mod support;

use ac_engine::{Action, Finding, Layer, Severity, TelemetrySink};
use ac_store::{FrameQuery, SessionQuery, SessionRow, Store, StoreMsg, read::fts_query};
use support::{db, flush, response, trace, writer};

fn seeded() -> (tempfile::TempDir, std::path::PathBuf, Store) {
    let (dir, path) = db();
    let handle = writer(&path);
    handle
        .control(StoreMsg::SessionUpsert(SessionRow {
            id: "s1".into(),
            mode: "wrap".into(),
            policy_mode: "dev".into(),
            started_at: 10,
            ..SessionRow::default()
        }))
        .unwrap();
    for seq in 0..25 {
        let body = if seq == 7 {
            r#"{"params":{"arguments":{"sql":"select * from invoices"}}}"#.to_owned()
        } else {
            format!(r#"{{"params":{{"arguments":{{"n":{seq}}}}}}}"#)
        };
        handle.emit(trace("s1", seq, &body));
    }
    flush(&handle);
    handle.shutdown().unwrap();
    let store = Store::open(&path).unwrap();
    (dir, path, store)
}

#[test]
fn frames_search_fts() {
    let (_dir, _path, store) = seeded();
    let page = store
        .frames(&FrameQuery {
            text: Some("invoices".into()),
            ..FrameQuery::default()
        })
        .unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].seq, 7);
    let none = store
        .frames(&FrameQuery {
            text: Some("nothing-like-this".into()),
            ..FrameQuery::default()
        })
        .unwrap();
    assert!(none.items.is_empty());
    let sessions = store.sessions(&SessionQuery::default()).unwrap();
    assert_eq!(sessions.len(), 1);
    assert!(store.session("s1").unwrap().is_some());
}

#[test]
fn frames_cursor_paging_stable() {
    let (_dir, path, store) = seeded();
    let mut seen = Vec::new();
    let mut before = None;
    let mut pages = 0;
    loop {
        let page = store
            .frames(&FrameQuery {
                limit: Some(10),
                before_id: before,
                session: Some("s1".into()),
                ..FrameQuery::default()
            })
            .unwrap();
        pages += 1;
        if pages == 1 {
            // New frames arriving between pages don't shift later pages.
            let handle = writer(&path);
            handle.emit(trace("s1", 99, "{}"));
            flush(&handle);
        }
        seen.extend(page.items.iter().map(|r| r.seq));
        match page.next_before {
            Some(id) => before = Some(id),
            None => break,
        }
    }
    assert_eq!(pages, 3);
    let expected: Vec<i64> = (0..25).rev().collect();
    assert_eq!(seen, expected, "newest first, no duplicates, no gaps");
}

#[test]
fn frame_detail_includes_pair_and_findings() {
    let (_dir, path) = db();
    let handle = writer(&path);
    let mut request = trace("s1", 1, r#"{"id":1}"#);
    request.findings = vec![Finding::new(
        Layer::Floor,
        "r",
        Severity::High,
        Action::Denied,
        "m",
    )];
    handle.emit(request);
    handle.emit(response("s1", 1, r#"{"id":1,"result":{}}"#));
    flush(&handle);
    let store = Store::open(&path).unwrap();
    let page = store.frames(&FrameQuery::default()).unwrap();
    let request_row = page.items.iter().find(|r| r.kind == "request").unwrap();
    let detail = store.frame(request_row.id).unwrap().unwrap();
    assert_eq!(detail.raw, br#"{"id":1}"#);
    assert_eq!(detail.findings.len(), 1);
    assert_eq!(detail.findings[0].rule, "r");
    let pair = detail.pair.unwrap();
    assert_eq!(pair.kind, "response");
    assert_eq!(pair.latency_us, Some(42));
    assert!(store.frame(999_999).unwrap().is_none());
}

#[test]
fn fts_query_escapes_quotes() {
    let (_dir, _path, store) = seeded();
    assert_eq!(
        fts_query(r#"he said "drop"#).unwrap(),
        r#""he" "said" """drop""#
    );
    assert_eq!(fts_query("   "), None);
    for nasty in [
        r#"he said "drop"#,
        "a OR b",
        "NEAR(",
        "col:x",
        "*",
        "\"\"\"",
        "-x AND",
    ] {
        store
            .frames(&FrameQuery {
                text: Some(nasty.into()),
                ..FrameQuery::default()
            })
            .unwrap_or_else(|e| panic!("{nasty}: {e}"));
    }
}

#[test]
fn catalog_history_orders_versions() {
    let (_dir, path) = db();
    let handle = writer(&path);
    for (sha, at) in [("aa", 1), ("bb", 2), ("aa", 3)] {
        handle
            .control(StoreMsg::CatalogSnapshot(ac_store::SnapshotRow {
                server: "srv".into(),
                kind: "tool".into(),
                item: "echo".into(),
                sha256: sha.into(),
                canonical: "{}".into(),
                first_seen: at,
                last_seen: at,
            }))
            .unwrap();
    }
    flush(&handle);
    let history = Store::open(&path)
        .unwrap()
        .catalog_history("srv", "tool", "echo")
        .unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].sha256, "aa");
    assert_eq!(
        history[0].last_seen, 3,
        "a repeated hash only touches last_seen"
    );
}

#[test]
fn latest_snapshots_take_the_newest_definition() {
    let (_dir, path) = db();
    let handle = writer(&path);
    let rows = [
        ("srv", "tool", "echo", "aa", 1),
        ("srv", "tool", "echo", "bb", 5),
        ("srv", "tool", "add", "cc", 2),
        ("other", "prompt", "greet", "dd", 3),
    ];
    for (server, kind, item, sha, at) in rows {
        handle
            .control(StoreMsg::CatalogSnapshot(ac_store::SnapshotRow {
                server: server.into(),
                kind: kind.into(),
                item: item.into(),
                sha256: sha.into(),
                canonical: "{}".into(),
                first_seen: at,
                last_seen: at,
            }))
            .unwrap();
    }
    flush(&handle);
    let store = Store::open(&path).unwrap();
    let all = store.latest_snapshots(None).unwrap();
    let got: Vec<_> = all
        .iter()
        .map(|r| (r.server.as_str(), r.item.as_str(), r.sha256.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            ("other", "greet", "dd"),
            ("srv", "add", "cc"),
            ("srv", "echo", "bb")
        ]
    );
    assert_eq!(store.latest_snapshots(Some("other")).unwrap().len(), 1);
}
