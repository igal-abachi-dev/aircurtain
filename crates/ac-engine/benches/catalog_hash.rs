//! E13-EN01-T02 (plan §16): strict parse + hash of a 100-tool `tools/list` result
//! (budget: < 2 ms). The strict parse is `Frame::decode` of the whole response; the hash
//! is each tool's pin (`canonical_hash`), as `LockVerifier` computes it.

use std::hint::black_box;

use ac_engine::{
    catalog::ItemKind,
    lock::{DEFAULT_EXCLUDE, canonical_hash},
};
use ac_proto::{Direction, Frame, FrameMeta, Limits, Transport};
use bytes::Bytes;
use criterion::{Criterion, criterion_group, criterion_main};
use serde_json::{Value, json};

/// A `tools/list` response with 100 realistic tools (a description, five typed
/// parameters with descriptions, annotations).
pub fn tools_list() -> Bytes {
    let tools: Vec<Value> = (0..100)
        .map(|i| {
            json!({
                "name": format!("tool_{i:03}"),
                "title": format!("Tool {i}"),
                "description": format!(
                    "Reads records of kind {i} from the workspace and returns them as JSON. \
                     Use it when the user asks about kind {i}; it never writes anything."
                ),
                "inputSchema": {
                    "type": "object",
                    "required": ["id", "limit"],
                    "properties": {
                        "id": {"type": "string", "description": "The record id", "maxLength": 64},
                        "limit": {"type": "integer", "minimum": 1, "maximum": 1000, "description": "At most this many"},
                        "cursor": {"type": "string", "description": "Where the previous page ended"},
                        "fields": {"type": "array", "items": {"type": "string"}, "description": "Fields to return"},
                        "verbose": {"type": "boolean", "description": "Include metadata", "default": false}
                    }
                },
                "annotations": {"readOnlyHint": true, "openWorldHint": false}
            })
        })
        .collect();
    let body = json!({"jsonrpc": "2.0", "id": 1, "result": {"tools": tools}});
    Bytes::from(serde_json::to_vec(&body).unwrap_or_default())
}

fn parse_and_hash(raw: &Bytes, limits: &Limits) -> usize {
    let Ok(frame) = Frame::decode(
        raw.clone(),
        Direction::ServerToHost,
        FrameMeta::new(1, Transport::Stdio),
        limits,
    ) else {
        return 0;
    };
    frame.value()["result"]["tools"]
        .as_array()
        .map_or(0, |tools| {
            tools
                .iter()
                .filter_map(|t| canonical_hash(ItemKind::Tool, t, &DEFAULT_EXCLUDE).ok())
                .count()
        })
}

fn bench(c: &mut Criterion) {
    let raw = tools_list();
    let limits = Limits::default();
    eprintln!("catalog bench input: {} KiB", raw.len() / 1024);
    assert_eq!(parse_and_hash(&raw, &limits), 100);
    c.bench_function("strict_parse_hash_100_tools", |b| {
        b.iter(|| black_box(parse_and_hash(black_box(&raw), &limits)));
    });
    // Where the time goes (not gated).
    c.bench_function("strict_parse_100_tools", |b| {
        b.iter(|| {
            Frame::decode(
                black_box(raw.clone()),
                Direction::ServerToHost,
                FrameMeta::new(1, Transport::Stdio),
                &limits,
            )
            .is_ok()
        });
    });
    let parsed: Value = serde_json::from_slice(&raw).unwrap_or_default();
    let tools = parsed["result"]["tools"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    c.bench_function("hash_100_tools", |b| {
        b.iter(|| {
            black_box(&tools)
                .iter()
                .filter_map(|t| canonical_hash(ItemKind::Tool, t, &DEFAULT_EXCLUDE).ok())
                .count()
        });
    });
}

criterion_group!(benches, bench);
criterion_main!(benches);
