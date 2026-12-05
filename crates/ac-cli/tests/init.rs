//! E12-S01-T03: `aircurtain init` scaffolds the policy, the bench suite and the workflow.

mod support;

use std::{path::Path, time::Duration};

use ac_store::{SessionRow, SnapshotRow, StoreMsg, StoreWriter};
use serde_json::{Value, json};
use support::{Sandbox, run_in, stderr};

const FILES: [&str; 3] = [
    "mcp-policy.yaml",
    "bench.yaml",
    ".github/workflows/aircurtain.yml",
];

/// Records two servers in the sandbox's trace database, as `wrap` sessions would.
fn seed(db: &Path) {
    let writer = StoreWriter::spawn(db).unwrap();
    let tool = |server: &str, def: Value, at: i64| {
        StoreMsg::CatalogSnapshot(SnapshotRow {
            server: server.into(),
            kind: "tool".into(),
            item: def["name"].as_str().unwrap().into(),
            sha256: format!("{at:064}"),
            canonical: def.to_string(),
            first_seen: at,
            last_seen: at,
        })
    };
    let files = [
        json!({"name": "read_file", "description": "Read a file.\nMore.",
               "inputSchema": {"type": "object", "required": ["path"],
                               "properties": {"path": {"type": "string"}, "head": {"type": "integer"}}}}),
        json!({"name": "list_dir", "annotations": {"readOnlyHint": true},
               "inputSchema": {"type": "object", "properties": {}}}),
        json!({"name": "write_file", "annotations": {"destructiveHint": true},
               "inputSchema": {"type": "object", "required": ["path", "content"]}}),
        json!({"name": "get_info", "annotations": {"readOnlyHint": false}}),
        json!({"name": "count", "annotations": {"readOnlyHint": true},
               "inputSchema": {"type": "object", "required": ["unit", "n"],
                               "properties": {"unit": {"enum": ["lines", "bytes"]}, "n": {"type": "integer", "default": 3}}}}),
    ];
    for (i, def) in files.into_iter().enumerate() {
        writer.control(tool("files", def, 10 + i as i64)).unwrap();
    }
    writer
        .control(tool(
            "web",
            json!({"name": "get_page", "inputSchema": {"type": "object"}}),
            20,
        ))
        .unwrap();
    for (id, name, upstream, transport, at) in [
        ("s1", "web", "https://example.test/mcp", "http", 100),
        (
            "s2",
            "files",
            "npx -y @scope/server-files /work",
            "stdio",
            200,
        ),
    ] {
        writer
            .control(StoreMsg::SessionUpsert(SessionRow {
                id: id.into(),
                name: Some(name.into()),
                mode: "wrap".into(),
                policy_mode: "dev".into(),
                up_transport: Some(transport.into()),
                upstream: Some(upstream.into()),
                started_at: at,
                ..SessionRow::default()
            }))
            .unwrap();
    }
    writer.flush(Duration::from_secs(5)).unwrap();
    writer.shutdown().unwrap();
}

fn init(sandbox: &Sandbox) -> std::process::Output {
    run_in(
        &support::bin(),
        &["init"],
        &sandbox.env(),
        &sandbox.project(),
    )
}

fn read(sandbox: &Sandbox, rel: &str) -> String {
    std::fs::read_to_string(sandbox.project().join(rel)).unwrap()
}

fn policy_check(sandbox: &Sandbox) {
    let output = run_in(
        &support::bin(),
        &["policy", "check"],
        &sandbox.env(),
        &sandbox.project(),
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        "policy check: {}",
        stderr(&output)
    );
}

#[test]
fn init_creates_three_files() {
    let sandbox = Sandbox::new();
    seed(&sandbox.data().join("traces.db"));
    let output = init(&sandbox);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(output.stdout.is_empty());
    let err = stderr(&output);
    for file in FILES {
        assert!(err.contains(&format!("created {file}")), "{err}");
    }
    assert!(
        err.contains("scaffolded from 2 recorded server(s)"),
        "{err}"
    );

    // The policy lists every tool of every server explicitly, and loads.
    let policy = read(&sandbox, "mcp-policy.yaml");
    for line in [
        "  files:",
        "      write_file: { allow: true }",
        "      read_file: { allow: true }",
        "  web:",
        "      get_page: { allow: true }",
        "      # Read a file.",
    ] {
        assert!(policy.contains(line), "{line:?} missing:\n{policy}");
    }
    assert!(!policy.contains("\"*\""), "{policy}");
    policy_check(&sandbox);

    // The suite: the most recent server, one smoke case per read-only tool.
    let text = read(&sandbox, "bench.yaml");
    let suite = ac_bench::Suite::parse(&text, "bench.yaml").unwrap();
    assert_eq!(suite.server.name, "files");
    assert_eq!(
        suite.server.command.as_deref().unwrap(),
        ["npx", "-y", "@scope/server-files", "/work"]
    );
    let ids: Vec<&str> = suite.cases.iter().map(|c| c.id.as_str()).collect();
    // readOnlyHint wins over the name (get_info is false); write_file is destructive.
    assert_eq!(ids, ["count", "list_dir", "read_file"], "{text}");
    let args = |id: &str| {
        serde_json::to_value(&suite.cases.iter().find(|c| c.id == id).unwrap().call).unwrap()["args"].clone()
    };
    assert_eq!(args("read_file"), json!({"path": ""}));
    assert_eq!(args("count"), json!({"unit": "lines", "n": 3}));
    assert!(text.contains("Also recorded: web"), "{text}");
    assert!(
        text.contains("# llm:") && text.contains("#   model: claude-opus-5-5"),
        "{text}"
    );
    assert!(
        text.contains("# Set this to the model your production agent uses."),
        "{text}"
    );
    assert!(suite.llm.is_none(), "the llm block is commented out");

    let workflow = read(&sandbox, ".github/workflows/aircurtain.yml");
    assert!(
        workflow.contains("uses: aircurtain/action@v1"),
        "{workflow}"
    );
    assert!(workflow.contains("suite: bench.yaml"), "{workflow}");

    // With nothing recorded: templates that still load.
    let empty = Sandbox::new();
    let output = init(&empty);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(
        stderr(&output).contains("no servers recorded yet"),
        "{}",
        stderr(&output)
    );
    let text = read(&empty, "bench.yaml");
    let suite = ac_bench::Suite::parse(&text, "bench.yaml").unwrap();
    assert!(suite.cases.is_empty());
    assert!(read(&empty, "mcp-policy.yaml").contains("# servers:"));
    policy_check(&empty);
}

#[test]
fn init_never_overwrites() {
    let sandbox = Sandbox::new();
    sandbox.write("project/bench.yaml", "mine\n");
    let output = init(&sandbox);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let err = stderr(&output);
    assert!(
        err.contains("skipped bench.yaml: it already exists"),
        "{err}"
    );
    assert!(err.contains("created mcp-policy.yaml"), "{err}");
    assert_eq!(read(&sandbox, "bench.yaml"), "mine\n");
    // Again: everything exists now, nothing changes.
    let before: Vec<String> = FILES.iter().map(|f| read(&sandbox, f)).collect();
    std::fs::write(sandbox.project().join("mcp-policy.yaml"), "edited\n").unwrap();
    let output = init(&sandbox);
    assert_eq!(output.status.code(), Some(0));
    let err = stderr(&output);
    for file in FILES {
        assert!(
            err.contains(&format!("skipped {file}: it already exists")),
            "{err}"
        );
    }
    assert!(!err.contains("created"), "{err}");
    assert_eq!(read(&sandbox, "mcp-policy.yaml"), "edited\n");
    assert_eq!(read(&sandbox, "bench.yaml"), before[1]);
    assert_eq!(
        read(&sandbox, ".github/workflows/aircurtain.yml"),
        before[2]
    );
}
