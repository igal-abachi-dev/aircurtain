//! E09-EN01-T02: the `mcp.lock.json` model.

use ac_engine::{
    catalog::ItemKind,
    lock::{
        DEFAULT_EXCLUDE, LockFile, LockFileError, ServerInfo, ServerLock, Source, canonical_hash,
        instructions_hash,
    },
};
use serde_json::{Value, json};

fn sample() -> LockFile {
    let mut file = LockFile::new("aircurtain 0.1.0");
    let mut server = ServerLock {
        source: Source {
            command: Some(vec![
                "npx".into(),
                "-y".into(),
                "@modelcontextprotocol/server-postgres@0.6.2".into(),
            ]),
            url: None,
        },
        server_info: Some(ServerInfo {
            name: "example-servers/postgres".into(),
            version: Some("0.6.2".into()),
        }),
        instructions: Some(instructions_hash("Use read-only queries.")),
        ..ServerLock::default()
    };
    for name in ["query", "explain"] {
        let tool = json!({"name": name, "description": format!("{name} it"), "inputSchema": {"type": "object"}, "annotations": {"readOnlyHint": true}});
        server.tools.insert(
            name.into(),
            canonical_hash(ItemKind::Tool, &tool, &DEFAULT_EXCLUDE).unwrap(),
        );
    }
    file.servers.insert("postgres".into(), server);
    file.servers.insert("alpha".into(), ServerLock::default());
    file
}

#[test]
fn lockfile_roundtrip_stable() {
    let first = sample().to_text();
    let reread = LockFile::parse(&first).unwrap();
    assert_eq!(reread, sample());
    assert_eq!(reread.to_text(), first);
    assert!(first.ends_with("}\n") && !first.ends_with("\n\n"));
    assert!(
        first.contains("\n  \"lockfileVersion\": 1,"),
        "2-space indentation"
    );
    // Sorted maps: servers and tools in key order whatever the insertion order.
    assert!(first.find("\"alpha\"").unwrap() < first.find("\"postgres\"").unwrap());
    assert!(first.find("\"explain\"").unwrap() < first.find("\"query\"").unwrap());
    // Through the file system too.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mcp.lock.json");
    sample().write(&path).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), first);
    assert_eq!(LockFile::read(&path).unwrap(), sample());
}

#[test]
fn lockfile_rejects_unknown_version() {
    let mut value: Value = serde_json::from_str(&sample().to_text()).unwrap();
    value["lockfileVersion"] = json!(2);
    let error = LockFile::parse(&value.to_string()).unwrap_err();
    assert!(matches!(error, LockFileError::Newer(2)));
    assert_eq!(
        error.to_string(),
        "lockfile version 2 is newer than this aircurtain; upgrade"
    );
    value["lockfileVersion"] = json!(0);
    assert!(matches!(
        LockFile::parse(&value.to_string()),
        Err(LockFileError::Unsupported(_))
    ));
    value.as_object_mut().unwrap().remove("lockfileVersion");
    assert!(matches!(
        LockFile::parse(&value.to_string()),
        Err(LockFileError::Unsupported(_))
    ));
    assert!(matches!(
        LockFile::parse("{not json"),
        Err(LockFileError::Parse(_))
    ));
}

/// Replaces every string leaf with "" and every map's keys stay: the structure only.
fn shape(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            Value::Object(map.iter().map(|(k, v)| (k.clone(), shape(v))).collect())
        }
        Value::Array(items) => Value::Array(items.iter().map(shape).collect()),
        Value::String(_) => json!(""),
        other => other.clone(),
    }
}

#[test]
fn lockfile_matches_plan_example_shape() {
    // Plan §9.2, with `…` hashes made concrete.
    let plan = json!({
      "lockfileVersion": 1,
      "generatedBy": "aircurtain 0.1.0",
      "hashing": { "algorithm": "sha256", "canonicalization": "RFC8785", "exclude": ["_meta"] },
      "servers": {
        "postgres": {
          "source": { "command": ["npx", "-y", "@modelcontextprotocol/server-postgres@0.6.2"] },
          "serverInfo": { "name": "example-servers/postgres", "version": "0.6.2" },
          "instructions": "9f2c",
          "tools": {
            "query": {
              "sha256": "3b1e",
              "fields": { "title": null, "description": "a41d", "inputSchema": "77c0", "outputSchema": null, "annotations": "0c9a", "icons": null }
            }
          },
          "prompts": {}, "resources": {}, "resourceTemplates": {}
        }
      }
    });
    let parsed = LockFile::parse(&plan.to_string()).unwrap();
    assert_eq!(
        parsed.servers["postgres"].tools["query"].fields["title"],
        None
    );
    let mut ours = sample();
    ours.servers.remove("alpha");
    ours.servers
        .get_mut("postgres")
        .unwrap()
        .tools
        .remove("explain");
    let written: Value = serde_json::from_str(&ours.to_text()).unwrap();
    assert_eq!(shape(&written), shape(&plan));
    // And key order inside a server follows the plan's example.
    let text = ours.to_text();
    let order: Vec<usize> = [
        "\"source\"",
        "\"serverInfo\"",
        "\"instructions\"",
        "\"tools\"",
        "\"prompts\"",
        "\"resources\"",
        "\"resourceTemplates\"",
    ]
    .iter()
    .map(|k| text.find(k).unwrap())
    .collect();
    assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?}");
}

#[test]
fn snapshot_lookup() {
    let snapshot = sample().snapshot();
    assert!(snapshot.is_present());
    assert!(snapshot.item("postgres", ItemKind::Tool, "query").is_some());
    assert!(
        snapshot
            .item("postgres", ItemKind::Prompt, "query")
            .is_none()
    );
    assert!(snapshot.item("nope", ItemKind::Tool, "query").is_none());
    assert_eq!(snapshot.exclude(), ["_meta"]);
    let none = ac_engine::lock::LockSnapshot::none();
    assert!(!none.is_present() && none.server("postgres").is_none());
}
