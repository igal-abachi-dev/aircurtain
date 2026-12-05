//! E10-EN04-T04: `PolicyWriter` golden cases, compare-and-swap, snippet fallback.
//!
//! Each `testdata/policy_writer/<case>/` holds `input.yaml`, `op.json` (an array of ops)
//! and `expected.yaml`. `AC_BLESS=1` rewrites `expected.yaml` (review the result).

use std::path::{Path, PathBuf};

use ac_api::policy_writer::{PolicyOp, Preview, WriteError, apply, preview, sha_hex};

fn cases() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/policy_writer");
    let mut out: Vec<PathBuf> = std::fs::read_dir(root)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_dir())
        .collect();
    out.sort();
    out
}

fn comments(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|l| l.find('#').map(|i| l[i..].trim().to_owned()))
        .collect()
}

#[test]
fn policy_writer_golden_cases() {
    let cases = cases();
    assert!(cases.len() >= 8, "{} cases", cases.len());
    let bless = std::env::var_os("AC_BLESS").is_some();
    for case in cases {
        let name = case.file_name().unwrap().to_string_lossy().into_owned();
        let input = std::fs::read_to_string(case.join("input.yaml")).unwrap();
        let ops: Vec<PolicyOp> =
            serde_json::from_str(&std::fs::read_to_string(case.join("op.json")).unwrap())
                .unwrap_or_else(|e| panic!("{name}: op.json: {e}"));
        let result = preview(&input, &ops).unwrap_or_else(|e| panic!("{name}: {e}"));
        let Preview::Patch {
            new_text,
            diff,
            base_sha,
        } = result
        else {
            panic!("{name}: fell back to a snippet: {result:?}");
        };
        assert_eq!(base_sha, sha_hex(&input), "{name}");
        assert!(diff.contains("+"), "{name}: {diff}");
        // Every comment of the input survives.
        let kept = comments(&new_text);
        for comment in comments(&input) {
            assert!(
                kept.contains(&comment),
                "{name}: lost {comment:?}\n{new_text}"
            );
        }
        let expected_path = case.join("expected.yaml");
        if bless {
            std::fs::write(&expected_path, &new_text).unwrap();
            continue;
        }
        let expected = std::fs::read_to_string(&expected_path)
            .unwrap_or_else(|_| panic!("{name}: no expected.yaml (run with AC_BLESS=1)"));
        assert_eq!(new_text, expected, "{name}\n{diff}");
    }
}

#[test]
fn policy_writer_cas_conflict_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mcp-policy.yaml");
    let text = "version: 1\nservers:\n  db:\n    tools:\n      query: { allow: true }\n";
    std::fs::write(&path, text).unwrap();
    let ops = vec![PolicyOp::AllowTool {
        server: "db".to_owned(),
        tool: "export".to_owned(),
    }];
    let Preview::Patch { base_sha, .. } = preview(text, &ops).unwrap() else {
        panic!("snippet")
    };
    // Someone edits the file between preview and apply.
    let edited = format!("{text}      # edited by hand\n");
    std::fs::write(&path, &edited).unwrap();
    match apply(&path, &ops, &base_sha) {
        Err(WriteError::Conflict { current }) => assert_eq!(current, sha_hex(&edited)),
        other => panic!("{other:?}"),
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), edited, "untouched");
    // With the current hash it applies, with a backup.
    let applied = apply(&path, &ops, &sha_hex(&edited)).unwrap();
    let now = std::fs::read_to_string(&path).unwrap();
    assert!(now.contains("export: { allow: true }"), "{now}");
    assert!(now.contains("# edited by hand"));
    assert_eq!(applied.sha, sha_hex(&now));
    assert_eq!(std::fs::read_to_string(&applied.backup).unwrap(), edited);
}

#[test]
fn policy_writer_falls_back_to_snippet() {
    let allow = vec![PolicyOp::AllowTool {
        server: "db".to_owned(),
        tool: "export".to_owned(),
    }];
    for text in [
        // A flow mapping over several lines.
        "version: 1\nservers:\n  db:\n    tools: {\n      query: { allow: true }\n    }\n",
        // Anchors.
        "version: 1\nservers:\n  db: &db\n    tools:\n      query: { allow: true }\n",
    ] {
        match preview(text, &allow).unwrap() {
            Preview::Snippet {
                yaml,
                reason,
                base_sha,
            } => {
                assert_eq!(base_sha, sha_hex(text));
                assert!(!reason.is_empty());
                assert_eq!(
                    yaml,
                    "servers:\n  db:\n    tools:\n      export: { allow: true }\n"
                );
            }
            other => panic!("{text}: {other:?}"),
        }
    }
    // A value held as a block where a scalar goes.
    let text = "version: 1\nservers:\n  db:\n    tools:\n      query:\n        params:\n          tenant_id:\n            lock:\n              nested: x\n";
    let lock = vec![PolicyOp::LockParam {
        server: "db".to_owned(),
        tool: "query".to_owned(),
        param: "tenant_id".to_owned(),
        value: "acme".to_owned(),
        hide: true,
    }];
    assert!(matches!(
        preview(text, &lock),
        Ok(Preview::Snippet { .. }) | Err(WriteError::Invalid(_))
    ));
    // Invalid ops are errors, not snippets.
    let text = "version: 1\nservers:\n  db:\n    tools:\n      query: { allow: true }\n";
    let add = vec![PolicyOp::AddServer {
        server: "db".to_owned(),
        block_yaml: "tools: {}\n".to_owned(),
    }];
    assert!(matches!(preview(text, &add), Err(WriteError::Invalid(_))));
}
