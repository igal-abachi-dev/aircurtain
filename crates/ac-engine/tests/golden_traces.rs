//! The golden traces (crates/ac-testkit/golden, recorded from the official reference
//! servers in both protocol eras) through our own protocol code: every frame strict-parses
//! and classifies as valid JSON-RPC, every method the servers use is one we know, every
//! modern result has a `resultType` we understand, and every listed tool, prompt, resource
//! and template can be pinned (RFC 8785 hash). A server-side change in a new SDK release
//! that our parser or lockfile hashing can't handle shows up here once it is re-recorded.

use std::path::{Path, PathBuf};

use ac_engine::{
    catalog::ItemKind,
    lock::{DEFAULT_EXCLUDE, canonical_hash},
};
use ac_proto::{
    Direction, Frame, FrameMeta, Kind, Limits, Method, Transport,
    meta::{ResultType, result_type},
};
use bytes::Bytes;
use serde_json::Value;

fn golden_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../ac-testkit/golden")
}

/// The traces, as `(file name, [(direction, frame)])`.
fn traces() -> Vec<(String, Vec<(Direction, Value)>)> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(golden_dir()).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "jsonl") {
            continue;
        }
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let frames = std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|line| {
                let entry: Value = serde_json::from_str(line).unwrap();
                let dir = match entry["dir"].as_str() {
                    Some("c2s") => Direction::HostToServer,
                    _ => Direction::ServerToHost,
                };
                (dir, entry["frame"].clone())
            })
            .collect();
        out.push((name, frames));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn list_kind(method: &str) -> Option<(ItemKind, &'static str)> {
    match method {
        "tools/list" => Some((ItemKind::Tool, "tools")),
        "prompts/list" => Some((ItemKind::Prompt, "prompts")),
        "resources/list" => Some((ItemKind::Resource, "resources")),
        "resources/templates/list" => Some((ItemKind::ResourceTemplate, "resourceTemplates")),
        _ => None,
    }
}

#[test]
fn golden_traces_go_through_our_protocol_code() {
    let traces = traces();
    let names: Vec<&str> = traces.iter().map(|(n, _)| n.as_str()).collect();
    for expected in [
        "server-everything.jsonl",
        "server-everything-modern.jsonl",
        "server-filesystem.jsonl",
        "server-filesystem-modern.jsonl",
    ] {
        assert!(names.contains(&expected), "missing golden trace {expected}");
    }

    for (name, frames) in &traces {
        let modern = name.contains("-modern");
        // Request id → method, to know which list a response answers.
        let mut asked = std::collections::HashMap::new();
        let mut pinned = 0;
        for (n, (dir, value)) in frames.iter().enumerate() {
            let at = format!("{name} frame {}", n + 1);
            let raw = Bytes::from(serde_json::to_vec(value).unwrap());
            let frame = Frame::decode(
                raw,
                *dir,
                FrameMeta::new(n as u64, Transport::Stdio),
                &Limits::default(),
            )
            .unwrap_or_else(|e| panic!("{at}: strict parse failed: {e}"));
            assert!(
                !matches!(frame.kind(), Kind::Invalid(_) | Kind::Batch),
                "{at}: classified as {:?}",
                frame.kind()
            );
            if let Some(method) = frame.method() {
                assert!(
                    !matches!(method, Method::Other(_)),
                    "{at}: unknown method {method:?}"
                );
                if let Some(id) = value.get("id") {
                    asked.insert(id.to_string(), value["method"].as_str().unwrap().to_owned());
                }
            }
            let Some(result) = frame.result() else {
                assert!(frame.error().is_none() || !modern, "{at}: error reply");
                continue;
            };
            if modern {
                assert!(
                    result.get("resultType").is_some(),
                    "{at}: a 2026-07-28 result without resultType"
                );
                assert!(
                    !matches!(result_type(result), ResultType::Other(_)),
                    "{at}: unknown resultType {}",
                    result["resultType"]
                );
            }
            let method = asked
                .get(&value["id"].to_string())
                .cloned()
                .unwrap_or_default();
            if let Some((kind, key)) = list_kind(&method) {
                for item in result[key].as_array().unwrap_or(&Vec::new()) {
                    canonical_hash(kind, item, &DEFAULT_EXCLUDE)
                        .unwrap_or_else(|e| panic!("{at}: cannot pin {item}: {e}"));
                    pinned += 1;
                }
            }
        }
        assert!(pinned > 0, "{name}: no catalog items to pin");
    }
}
