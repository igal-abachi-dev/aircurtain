//! Redaction before persistence; forwarded frames are untouched.

mod support;

use std::sync::Arc;

use ac_engine::{Pipeline, Step, TelemetrySink, VecSink};
use ac_proto::{Direction, Frame, FrameMeta, Limits, NoCorrelation, Transport};
use ac_store::{Redactor, StoreWriter, WriterConfig, redact::is_secret_key};
use bytes::Bytes;
use serde_json::{Value, json};
use support::{db, flush, trace, writer};

fn stored_raw(path: &std::path::Path) -> Vec<u8> {
    let conn = ac_store::open_reader(path).unwrap();
    conn.query_row("SELECT raw FROM frames ORDER BY id DESC LIMIT 1", [], |r| {
        r.get(0)
    })
    .unwrap()
}

#[test]
fn redacts_authorization_header() {
    let mut headers = http::HeaderMap::new();
    headers.insert("Authorization", "Bearer abc".parse().unwrap());
    headers.insert("x-api-key", "k".parse().unwrap());
    headers.insert("X-Tenant-Secret", "t".parse().unwrap());
    headers.insert("accept", "application/json".parse().unwrap());
    Redactor::new(["x-tenant-secret".to_owned()]).redact_headers(&mut headers);
    assert_eq!(headers["authorization"], "[REDACTED]");
    assert_eq!(headers["x-api-key"], "[REDACTED]");
    assert_eq!(headers["x-tenant-secret"], "[REDACTED]");
    assert_eq!(headers["accept"], "application/json");
}

#[test]
fn redacts_secret_keys_nested() {
    let mut value = json!({"params": {"arguments": {
        "user": "ada",
        "config": {"Password": "hunter2", "api_key": 12345, "nested": [{"client_secret": "x"}]},
        "accessToken": "t",
        "Authorization": "Bearer z"
    }}});
    assert!(Redactor::default().redact_value(&mut value));
    let args = &value["params"]["arguments"];
    assert_eq!(args["user"], "ada");
    assert_eq!(args["config"]["Password"], "[REDACTED]");
    assert_eq!(args["config"]["api_key"], "[REDACTED]");
    assert_eq!(args["config"]["nested"][0]["client_secret"], "[REDACTED]");
    assert_eq!(args["accessToken"], "[REDACTED]");
    assert_eq!(args["Authorization"], "[REDACTED]");
}

#[test]
fn redacts_token_patterns() {
    let (_dir, path) = db();
    let handle = writer(&path);
    let raw = json!({"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text",
        "text":"key AKIAIOSFODNN7EXAMPLE and ghp_abcdefghijklmnopqrstuvwxyz0123456789 done"}]}})
    .to_string();
    handle.emit(trace("s1", 1, &raw));
    // Not JSON at all: text patterns still apply.
    handle.emit(trace(
        "s1",
        2,
        "garbage sk-ant-api03-abcdefghijklmnopqrstuv tail",
    ));
    flush(&handle);
    let conn = ac_store::open_reader(&path).unwrap();
    let rows: Vec<Vec<u8>> = conn
        .prepare("SELECT raw FROM frames ORDER BY id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let first: Value = serde_json::from_slice(&rows[0]).unwrap();
    assert_eq!(
        first["result"]["content"][0]["text"],
        "key [REDACTED:aws_access_key] and [REDACTED:github_token] done"
    );
    assert_eq!(
        String::from_utf8_lossy(&rows[1]),
        "garbage [REDACTED:anthropic_key] tail"
    );
    // The FTS index never sees the secret either.
    let hits: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM frames_fts WHERE frames_fts MATCH '\"AKIAIOSFODNN7EXAMPLE\"'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(hits, 0);
}

#[test]
fn does_not_redact_benign_text() {
    let (_dir, path) = db();
    let handle = writer(&path);
    let raw = r#"{"jsonrpc":"2.0","id":1,"method":"sampling/createMessage","params":{"maxTokens":100,"_meta":{"progressToken":"p1"},"messages":[{"content":{"type":"text","text":"the password policy says: ask-me later"}}],"tokenizer":"x"}}"#;
    handle.emit(trace("s1", 1, raw));
    flush(&handle);
    assert_eq!(
        stored_raw(&path),
        raw.as_bytes(),
        "byte-identical when nothing is secret"
    );
    for key in [
        "maxTokens",
        "max_tokens",
        "inputTokens",
        "progressToken",
        "name",
        "uri",
    ] {
        assert!(!is_secret_key(key), "{key}");
    }
    for key in [
        "token",
        "refresh_token",
        "apiKey",
        "X-API-KEY",
        "password",
        "privateKey",
    ] {
        assert!(is_secret_key(key), "{key}");
    }
}

#[test]
fn truncates_over_cap_and_records_size() {
    let (_dir, path) = db();
    let handle = StoreWriter::spawn_with(
        &path,
        WriterConfig {
            payload_cap: 64,
            ..WriterConfig::default()
        },
    )
    .unwrap();
    let raw = format!(r#"{{"text":"{}"}}"#, "x".repeat(500));
    handle.emit(trace("s1", 1, &raw));
    flush(&handle);
    let conn = ac_store::open_reader(&path).unwrap();
    let (size, len): (i64, i64) = conn
        .query_row("SELECT size, length(raw) FROM frames", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(size, i64::try_from(raw.len()).unwrap());
    assert_eq!(len, 64);
    let rule: String = conn
        .query_row("SELECT rule FROM findings", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rule, "store.truncated");
}

#[test]
fn forwarded_frame_unchanged_by_redaction() {
    let (_dir, path) = db();
    let store = Arc::new(writer(&path));
    let tee = Arc::new(ac_engine::TeeSink(vec![
        store.clone(),
        Arc::new(VecSink::new()),
    ]));
    let pipeline = Pipeline::builder().sink(tee).build();
    let text = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"login","arguments":{"password":"hunter2"}}}"#;
    let frame = Frame::decode(
        Bytes::from_static(text.as_bytes()),
        Direction::HostToServer,
        FrameMeta::new(1, Transport::Stdio),
        &Limits::default(),
    )
    .unwrap();
    let cx = ac_engine::FrameCtx::new(
        Arc::new(ac_engine::SessionView::new("s1", "srv")),
        ac_engine::catalog::CatalogHandle::default(),
    );
    let Step::Done(ac_engine::Outcome::Forward(out)) = pipeline.run(cx, frame, &NoCorrelation)
    else {
        panic!()
    };
    assert_eq!(out.encode(), Bytes::from_static(text.as_bytes()));
    flush(&store);
    let stored: Value = serde_json::from_slice(&stored_raw(&path)).unwrap();
    assert_eq!(stored["params"]["arguments"]["password"], "[REDACTED]");
}

#[test]
fn hold_records_are_redacted() {
    use ac_engine::telemetry::{HoldRow, StoreControl as _, StoreRecord};
    let (_dir, path) = db();
    let handle = writer(&path);
    let secret_args = json!({
        "user": "ada",
        "password": "hunter2",
        "note": "use ghp_abcdefghijklmnopqrstuvwxyz0123456789",
    });
    let row = HoldRow {
        id: "h1".into(),
        frame_id: None,
        session_id: "s1".into(),
        status: "pending".into(),
        decided_by: None,
        decided_at: None,
        edited_args: None,
        created_at: Some(1),
        expires_at: Some(2),
        detail: Some(
            json!({"server": "db", "tool": "login", "args": secret_args, "rule": "r"}).to_string(),
        ),
    };
    assert!(handle.record(StoreRecord::Hold(Box::new(row.clone()))));
    // The approver edits the call; the edit carries the secret too.
    assert!(handle.record(StoreRecord::Hold(Box::new(HoldRow {
        status: "edited".into(),
        decided_by: Some("ui".into()),
        decided_at: Some(3),
        edited_args: Some(json!({"user": "ada", "api_key": "k-123"}).to_string()),
        detail: None,
        ..row
    }))));
    flush(&handle);

    let conn = ac_store::open_reader(&path).unwrap();
    let (detail, edited): (String, String) = conn
        .query_row(
            "SELECT detail, edited_args FROM holds WHERE id = 'h1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    for secret in [
        "hunter2",
        "ghp_abcdefghijklmnopqrstuvwxyz0123456789",
        "k-123",
    ] {
        assert!(!detail.contains(secret), "{detail}");
        assert!(!edited.contains(secret), "{edited}");
    }
    let detail: Value = serde_json::from_str(&detail).unwrap();
    assert_eq!(detail["args"]["user"], "ada", "the rest stays readable");
    assert_eq!(detail["args"]["password"], "[REDACTED]");
    assert_eq!(detail["tool"], "login");
    let edited: Value = serde_json::from_str(&edited).unwrap();
    assert_eq!(edited["api_key"], "[REDACTED]");
}
