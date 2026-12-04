//! `EraDetector` transitions (plan §8.2).

use ac_proto::{Direction, Era, Frame, FrameMeta, Limits, Method, ProtocolVersion, Transport};
use ac_proxy::era::{EraDetector, EraState};
use serde_json::{Value, json};

fn frame(value: Value, dir: Direction) -> Frame {
    Frame::decode(
        serde_json::to_vec(&value).unwrap().into(),
        dir,
        FrameMeta::new(0, Transport::Stdio),
        &Limits::default(),
    )
    .unwrap()
}

fn host(value: Value) -> Frame {
    frame(value, Direction::HostToServer)
}

fn server(value: Value) -> Frame {
    frame(value, Direction::ServerToHost)
}

const META: &str = "io.modelcontextprotocol/protocolVersion";

#[test]
fn era_probe_to_modern() {
    let mut era = EraDetector::new();
    let change = era
        .observe(&host(json!({"jsonrpc":"2.0","id":1,"method":"server/discover","params":{"_meta":{META:"2026-07-28"}}})), None)
        .unwrap();
    assert_eq!(change.era, Era::Probing);
    let change = era
        .observe(
            &server(json!({"jsonrpc":"2.0","id":1,"result":{"supportedVersions":["2026-07-28","2027-01-01"]}})),
            Some(&Method::ServerDiscover),
        )
        .unwrap();
    assert_eq!(
        change.era,
        Era::Modern(ProtocolVersion::V2026_07_28),
        "the newest both sides support"
    );
    assert!(!change.unknown_version);
    // A recognised modern error also proves a modern server.
    let mut era = EraDetector::new();
    era.observe(
        &host(json!({"jsonrpc":"2.0","id":1,"method":"server/discover","params":{}})),
        None,
    );
    let change = era
        .observe(
            &server(json!({"jsonrpc":"2.0","id":1,"error":{"code":-32022,"message":"UnsupportedProtocolVersion"}})),
            Some(&Method::ServerDiscover),
        )
        .unwrap();
    assert!(matches!(change.era, Era::Modern(_)));
}

#[test]
fn era_probe_error_to_legacy() {
    let mut era = EraDetector::new();
    era.observe(
        &host(json!({"jsonrpc":"2.0","id":1,"method":"server/discover"})),
        None,
    );
    era.observe(
        &server(
            json!({"jsonrpc":"2.0","id":1,"error":{"code":-32601,"message":"Method not found"}}),
        ),
        Some(&Method::ServerDiscover),
    );
    assert_eq!(era.state(), &EraState::LegacyPending);
    era.observe(&host(json!({"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"2025-11-25"}})), None);
    assert_eq!(era.state(), &EraState::LegacyInit);
    let change = era
        .observe(
            &server(json!({"jsonrpc":"2.0","id":2,"result":{"protocolVersion":"2025-06-18"}})),
            Some(&Method::Initialize),
        )
        .unwrap();
    assert_eq!(
        change.era,
        Era::Legacy(ProtocolVersion::V2025_06_18),
        "the server's choice wins"
    );
}

#[test]
fn era_direct_initialize_legacy() {
    let mut era = EraDetector::new();
    assert!(
        era.observe(
            &host(json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{}})),
            None
        )
        .is_none()
    );
    assert_eq!(era.era(), Era::Unknown);
    // Unrelated responses don't move it.
    assert!(
        era.observe(
            &server(json!({"jsonrpc":"2.0","id":5,"result":{}})),
            Some(&Method::Ping)
        )
        .is_none()
    );
    let change = era
        .observe(
            &server(json!({"jsonrpc":"2.0","id":0,"result":{"protocolVersion":"2025-11-25"}})),
            Some(&Method::Initialize),
        )
        .unwrap();
    assert_eq!(change.era, Era::Legacy(ProtocolVersion::V2025_11_25));
    assert_eq!(era.era(), Era::Legacy(ProtocolVersion::V2025_11_25));
}

#[test]
fn era_meta_modern_without_probe() {
    let mut era = EraDetector::new();
    // An older version in _meta isn't a modern signal.
    assert!(era.observe(&host(json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"_meta":{META:"2025-11-25"}}})), None).is_none());
    let change = era
        .observe(&host(json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{"_meta":{META:"2026-07-28"}}})), None)
        .unwrap();
    assert_eq!(change.era, Era::Modern(ProtocolVersion::V2026_07_28));
    // Notifications never move the era.
    let mut era = EraDetector::new();
    assert!(era.observe(&host(json!({"jsonrpc":"2.0","method":"notifications/x","params":{"_meta":{META:"2026-07-28"}}})), None).is_none());
}

#[test]
fn era_unknown_version_flagged() {
    let mut era = EraDetector::new();
    let change = era
        .observe(&host(json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"_meta":{META:"2027-03-01"}}})), None)
        .unwrap();
    assert!(change.unknown_version);
    assert!(matches!(
        change.era,
        Era::Modern(ProtocolVersion::Unknown(_))
    ));
    let mut era = EraDetector::new();
    era.observe(
        &host(json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{}})),
        None,
    );
    let change = era
        .observe(
            &server(json!({"jsonrpc":"2.0","id":0,"result":{"protocolVersion":"2099-99-99-x"}})),
            Some(&Method::Initialize),
        )
        .unwrap();
    assert!(change.unknown_version);
}
