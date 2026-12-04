//! Golden traces: every committed line is a valid, scrubbed JSON-RPC 2.0 frame record.
#![allow(clippy::disallowed_methods)] // the self-test runs the recorder binary

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use serde_json::Value;

fn golden_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("golden")
}

/// Checks one `.jsonl` trace and returns its frame count.
fn validate(path: &Path) -> usize {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut frames = 0;
    let mut last_t = 0;
    for (n, line) in text.lines().enumerate() {
        let at = format!("{}:{}", path.display(), n + 1);
        let entry: Value = serde_json::from_str(line).unwrap_or_else(|e| panic!("{at}: {e}"));
        let dir = entry["dir"]
            .as_str()
            .unwrap_or_else(|| panic!("{at}: no dir"));
        assert!(dir == "c2s" || dir == "s2c", "{at}: bad dir {dir}");
        let t = entry["t_ms"]
            .as_u64()
            .unwrap_or_else(|| panic!("{at}: no t_ms"));
        assert!(t >= last_t, "{at}: t_ms goes backwards");
        last_t = t;
        let frame = &entry["frame"];
        assert!(frame.is_object(), "{at}: frame is not an object");
        assert_eq!(frame["jsonrpc"], "2.0", "{at}: not JSON-RPC 2.0");
        let has_method = frame.get("method").is_some_and(Value::is_string);
        let has_reply = frame.get("result").is_some() || frame.get("error").is_some();
        assert!(
            has_method || has_reply,
            "{at}: neither a request/notification nor a response"
        );
        frames += 1;
    }
    assert!(frames > 0, "{}: empty trace", path.display());
    for var in ["USERPROFILE", "HOME"] {
        if let Ok(home) = std::env::var(var)
            && home.len() > 3
        {
            let escaped = home.replace('\\', "\\\\");
            assert!(
                !text.contains(&home) && !text.contains(&escaped),
                "{}: contains the unscrubbed home folder",
                path.display()
            );
        }
    }
    frames
}

#[test]
fn golden_traces_parse() {
    let Ok(entries) = fs::read_dir(golden_dir()) else {
        return;
    };
    for entry in entries {
        let path = entry.expect("read golden dir").path();
        if path.extension().is_some_and(|ext| ext == "jsonl") {
            validate(&path);
        }
    }
}

#[test]
fn golden_recorder_self_test_against_fixture() {
    let out = std::env::temp_dir().join(format!("ac-golden-test-{}", std::process::id()));
    for era in ["legacy", "modern"] {
        let status = Command::new(env!("CARGO_BIN_EXE_record-golden"))
            .args(["--era", era, "--out"])
            .arg(&out)
            .arg(format!("fixture-{era}"))
            .arg("--")
            .arg(env!("CARGO_BIN_EXE_ac-fixture"))
            .args(["--era", era])
            .status()
            .expect("run record-golden");
        assert!(status.success(), "record-golden failed for {era}");
        let frames = validate(&out.join(format!("fixture-{era}.jsonl")));
        assert!(frames >= 8, "{era}: only {frames} frames recorded");
    }
    let _ = fs::remove_dir_all(&out);
}
