//! E09-EN02-T07: floor settings come from defaults and CLI flags; the policy's `floor:`
//! block may only tighten them (plan §9.1, threat model #27).

use std::time::Duration;

use ac_engine::{
    floor::{
        EgressPolicy, FloorConfig, FloorConfigError, OnMismatch, Resolve,
        config::{MAX_FRAME_BYTES_CEILING, UNSAFE_IGNORE_LOCK},
    },
    policy::doc::FloorYaml,
};

fn yaml(text: &str) -> FloorYaml {
    serde_saphyr::from_str(text).unwrap()
}

fn loosened(result: Result<(), FloorConfigError>) -> String {
    let error = result.expect_err("loosening must fail");
    assert!(
        matches!(error, FloorConfigError::Loosen { .. }),
        "{error:?}"
    );
    let text = error.to_string();
    assert!(
        text.contains("can only be tightened in YAML; use CLI flags"),
        "{text}"
    );
    text
}

#[test]
fn defaults_match_the_plan_table() {
    let floor = FloorConfig::defaults();
    assert_eq!(floor.max_frame_bytes, 16 * 1024 * 1024);
    assert_eq!(floor.max_inflight, 256);
    assert!(floor.verify_lock);
    assert_eq!(floor.on_mismatch, OnMismatch::HideItem);
    assert_eq!(floor.cel_deadline, Duration::from_millis(2));
    assert!(floor.unsafe_flags.is_empty());
    assert_eq!(floor.unsafe_flags_json(), None);
}

#[test]
fn yaml_cannot_raise_frame_cap() {
    let mut floor = FloorConfig::defaults();
    let text = loosened(floor.tighten(&yaml("max_frame_bytes: 33554432")));
    assert!(text.starts_with("floor.max_frame_bytes:"), "{text}");
    assert_eq!(floor.max_frame_bytes, 16 * 1024 * 1024, "unchanged");
    // Lowering works, and the readers get it.
    floor.tighten(&yaml("max_frame_bytes: 1048576")).unwrap();
    assert_eq!(floor.limits().max_frame_bytes, 1_048_576);
    // The CLI may raise it, up to 64 MiB; YAML then tightens from there.
    let mut raised = FloorConfig::defaults()
        .with_max_frame_bytes(32 * 1024 * 1024)
        .unwrap();
    raised.tighten(&yaml("max_frame_bytes: 20971520")).unwrap();
    assert_eq!(raised.max_frame_bytes, 20 * 1024 * 1024);
    assert!(
        FloorConfig::defaults()
            .with_max_frame_bytes(MAX_FRAME_BYTES_CEILING + 1)
            .is_err()
    );
    // The same for the other numeric limits.
    loosened(floor.tighten(&yaml("max_inflight: 1000")));
    floor.tighten(&yaml("max_inflight: 8")).unwrap();
    assert_eq!(floor.max_inflight, 8);
    loosened(floor.tighten(&yaml("cel_deadline_ms: 50")));
    floor.tighten(&yaml("cel_deadline_ms: 1")).unwrap();
    assert_eq!(floor.cel_deadline, Duration::from_millis(1));
}

#[test]
fn yaml_cannot_disable_lock_verification() {
    let mut floor = FloorConfig::defaults();
    let text = loosened(floor.tighten(&yaml("lock_verification: false")));
    assert!(text.contains(UNSAFE_IGNORE_LOCK), "{text}");
    assert!(floor.verify_lock);
    // hide -> block_all tightens; back to hide does not.
    floor.tighten(&yaml("lock_on_mismatch: block_all")).unwrap();
    assert_eq!(floor.on_mismatch, OnMismatch::BlockAll);
    loosened(floor.tighten(&yaml("lock_on_mismatch: hide")));
    // Only the CLI turns verification off, and YAML may turn it back on.
    let mut unsafe_floor = FloorConfig::defaults().ignoring_lock();
    assert!(!unsafe_floor.verify_lock);
    assert_eq!(
        unsafe_floor.unsafe_flags_json().as_deref(),
        Some(r#"["--unsafe-ignore-lock"]"#)
    );
    assert_eq!(
        unsafe_floor.unsafe_warnings(false),
        ["aircurtain: UNSAFE: --unsafe-ignore-lock is active"]
    );
    unsafe_floor
        .tighten(&yaml("lock_verification: true"))
        .unwrap();
    assert!(unsafe_floor.verify_lock);
    assert!(unsafe_floor.unsafe_flags.is_empty());
}

#[test]
fn yaml_narrows_the_egress_allowlist() {
    let egress = EgressPolicy::from_cidrs(["10.0.0.0/8", "192.168.1.5"]).unwrap();
    let mut floor = FloorConfig::defaults().with_egress(egress);
    let text = loosened(floor.tighten(&yaml("allow_hosts: [\"172.16.0.0/12\"]")));
    assert!(text.contains("172.16.0.0/12"), "{text}");
    floor
        .tighten(&yaml("allow_hosts: [\"10.0.0.0/8\"]"))
        .unwrap();
    let nets: Vec<String> = floor
        .egress
        .allow_nets
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(nets, ["10.0.0.0/8"]);
    // Resolving may be added, never removed.
    floor.tighten(&yaml("ssrf: { resolve: [fetch] }")).unwrap();
    assert_eq!(floor.egress.resolve, Resolve::Tools(vec!["fetch".into()]));
    floor.tighten(&yaml("ssrf: { resolve: true }")).unwrap();
    assert_eq!(floor.egress.resolve, Resolve::All);
    loosened(floor.tighten(&yaml("ssrf: { resolve: false }")));
}

#[test]
fn unsafe_ignore_lock_drops_the_verifier() {
    let events = std::sync::Arc::new(ac_engine::floor::NoLockEvents);
    let names = |floor: &FloorConfig| -> Vec<&'static str> {
        floor
            .interceptors(events.clone())
            .iter()
            .map(|i| i.name())
            .collect()
    };
    assert!(names(&FloorConfig::defaults()).contains(&"lock_verifier"));
    assert!(!names(&FloorConfig::defaults().ignoring_lock()).contains(&"lock_verifier"));
}
