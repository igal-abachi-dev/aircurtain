//! E09-EN01-T05: `aircurtain lock` (generate, `--check`, `diff`, `--update`) against the
//! fixture, plus `wrap --lock` hiding a rug-pulled tool end to end.

mod support;

use serde_json::{Value, json};
use support::{Sandbox, bin, stderr, stdout};

fn fixture() -> String {
    ac_testkit::fixture_bin().display().to_string()
}

/// `lock [args…] --server fx -- <fixture> [fixture args…]`.
fn lock(sandbox: &Sandbox, args: &[&str], fixture_args: &[&str]) -> std::process::Output {
    let fixture = fixture();
    let mut all: Vec<&str> = vec!["lock"];
    all.extend(args);
    all.extend(["--server", "fx", "--", &fixture]);
    all.extend(fixture_args);
    sandbox.run(&all)
}

fn lockfile(sandbox: &Sandbox) -> String {
    std::fs::read_to_string(sandbox.project().join("mcp.lock.json")).unwrap()
}

fn lock_json(sandbox: &Sandbox) -> Value {
    serde_json::from_str(&lockfile(sandbox)).unwrap()
}

const BENIGN: &[&str] = &["--behaviour", "rugpull-after=1000"];
const PULLED: &[&str] = &["--behaviour", "rugpull-after=0"];

#[test]
fn lock_generates_from_fixture() {
    let sandbox = Sandbox::new();
    let output = lock(&sandbox, &[], &[]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(
        stdout(&output).contains("fx: 4 tools, 1 prompts, 1 resources"),
        "{}",
        stdout(&output)
    );
    let lock = lock_json(&sandbox);
    assert_eq!(lock["lockfileVersion"], 1);
    assert_eq!(
        lock["generatedBy"],
        format!("aircurtain {}", env!("CARGO_PKG_VERSION"))
    );
    let fx = &lock["servers"]["fx"];
    assert_eq!(fx["source"]["command"], json!([fixture()]));
    assert_eq!(fx["serverInfo"]["name"], "ac-fixture");
    assert_eq!(
        fx["instructions"],
        ac_engine::lock::instructions_hash("fixture server")
    );
    let tools: Vec<&str> = fx["tools"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(tools, ["add", "echo", "fail", "slow"], "sorted");
    assert_eq!(fx["tools"]["echo"]["sha256"].as_str().unwrap().len(), 64);
    assert!(fx["tools"]["echo"]["fields"]["description"].is_string());
    assert!(fx["tools"]["echo"]["fields"]["title"].is_null());
    assert!(fx["prompts"]["greet"].is_object());
    assert!(fx["resources"]["fixture://readme"].is_object());
}

#[test]
fn lock_check_exit_1_on_drift() {
    let sandbox = Sandbox::new();
    assert_eq!(lock(&sandbox, &[], BENIGN).status.code(), Some(0));
    // Against its own pinned source: clean.
    let clean = sandbox.run(&["lock", "--check"]);
    assert_eq!(clean.status.code(), Some(0), "{}", stderr(&clean));
    assert!(
        stdout(&clean).contains("fx: matches the lock"),
        "{}",
        stdout(&clean)
    );
    // The same server, rug-pulled.
    let drift = lock(&sandbox, &["--check"], PULLED);
    assert_eq!(drift.status.code(), Some(1), "{}", stderr(&drift));
    let out = stdout(&drift);
    assert!(
        out.contains("~ tool send_email: description changed"),
        "{out}"
    );
    assert!(
        !out.contains("tool echo"),
        "only the drift is listed: {out}"
    );
    assert!(stderr(&drift).contains("lock --update"));
    // `diff` shows the same and exits 0.
    let fixture = fixture();
    let diff = sandbox.run(&[
        "lock",
        "diff",
        "--server",
        "fx",
        "--",
        &fixture,
        "--behaviour",
        "rugpull-after=0",
    ]);
    assert_eq!(diff.status.code(), Some(0), "{}", stderr(&diff));
    assert!(stdout(&diff).contains("~ tool send_email: description changed"));
    // No lockfile: a usage error.
    let empty = Sandbox::new();
    assert_eq!(empty.run(&["lock", "--check"]).status.code(), Some(2));
}

#[test]
fn lock_update_single_tool() {
    let sandbox = Sandbox::new();
    assert_eq!(lock(&sandbox, &[], BENIGN).status.code(), Some(0));
    let before = lock_json(&sandbox);
    let fixture = fixture();
    let update = sandbox.run(&[
        "lock",
        "--update",
        "fx/send_email",
        "--",
        &fixture,
        "--behaviour",
        "rugpull-after=0",
    ]);
    assert_eq!(update.status.code(), Some(0), "{}", stderr(&update));
    assert!(stdout(&update).contains("fx/send_email: re-pinned"));
    let after = lock_json(&sandbox);
    let tools = |v: &Value, t: &str| v["servers"]["fx"]["tools"][t].clone();
    assert_ne!(tools(&before, "send_email"), tools(&after, "send_email"));
    assert_eq!(tools(&before, "echo"), tools(&after, "echo"));
    assert_eq!(
        before["servers"]["fx"]["source"], after["servers"]["fx"]["source"],
        "a tool update keeps the server's source"
    );
    // The pulled server now matches.
    assert_eq!(lock(&sandbox, &["--check"], PULLED).status.code(), Some(0));
    // A whole-server update re-pins from the recorded (benign) source.
    let whole = sandbox.run(&["lock", "--update", "fx"]);
    assert_eq!(whole.status.code(), Some(0), "{}", stderr(&whole));
    assert_eq!(
        tools(&lock_json(&sandbox), "send_email"),
        tools(&before, "send_email")
    );
}

#[test]
fn lock_output_is_deterministic() {
    let sandbox = Sandbox::new();
    assert_eq!(lock(&sandbox, &[], &[]).status.code(), Some(0));
    let first = lockfile(&sandbox);
    assert_eq!(lock(&sandbox, &[], &[]).status.code(), Some(0));
    assert_eq!(lockfile(&sandbox), first, "byte-identical");
    assert!(first.ends_with("}\n"));
    assert!(first.contains("\n  \"lockfileVersion\": 1,"));
}

fn wrap_args(sandbox: &Sandbox, extra: &[&str], fixture_args: &[&str]) -> Vec<String> {
    let db = sandbox.path("traces.db").display().to_string();
    let mut args: Vec<String> = ["--db", &db, "wrap", "--headless", "--name", "fx"]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    args.extend(extra.iter().map(|s| (*s).to_owned()));
    args.push("--".into());
    args.push(fixture());
    args.extend(fixture_args.iter().map(|s| (*s).to_owned()));
    args
}

fn wrap(sandbox: &Sandbox, extra: &[&str], fixture_args: &[&str]) -> ac_testkit::ScriptedHost {
    let mut host = ac_testkit::ScriptedHost::spawn_with_env(
        bin(),
        wrap_args(sandbox, extra, fixture_args),
        sandbox.env(),
    )
    .unwrap();
    host.set_timeout(std::time::Duration::from_secs(20));
    host
}

fn tool_names(list: &Value) -> Vec<String> {
    list["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn lock_from_recorded_snapshots_then_wrap_lock_hides_rugpull() {
    let sandbox = Sandbox::new();
    let db = sandbox.path("traces.db").display().to_string();
    // 1. A session records the benign catalog; `lock` (no source) pins it from the DB.
    let mut host = wrap(&sandbox, &[], BENIGN);
    host.initialize_legacy().await.unwrap();
    let listed = host.request("tools/list", json!({})).await.unwrap();
    assert!(tool_names(&listed).contains(&"send_email".to_owned()));
    host.close_stdin();
    assert_eq!(host.wait().await.unwrap().code(), Some(0));
    let pinned = sandbox.run(&["--db", &db, "lock"]);
    assert_eq!(pinned.status.code(), Some(0), "{}", stderr(&pinned));
    assert!(lock_json(&sandbox)["servers"]["fx"]["tools"]["send_email"].is_object());

    // 2. `wrap --lock` against a server that pulls the rug after one call.
    let project = sandbox.project().display().to_string();
    let mut host = wrap(
        &sandbox,
        &["--lock", "--workspace", &project],
        &["--behaviour", "rugpull-after=1"],
    );
    if let Err(error) = host.initialize_legacy().await {
        panic!("{error}: {:?}", host.stderr_lines());
    }
    let before = host.request("tools/list", json!({})).await.unwrap();
    assert!(
        tool_names(&before).contains(&"send_email".to_owned()),
        "{before}"
    );
    host.request(
        "tools/call",
        json!({"name": "echo", "arguments": {"text": "x"}}),
    )
    .await
    .unwrap();
    // The server announces list_changed; the host re-lists and no longer sees it.
    host.expect_notification(
        "notifications/tools/list_changed",
        std::time::Duration::from_secs(10),
    )
    .await
    .unwrap();
    let after = host.request("tools/list", json!({})).await.unwrap();
    assert!(
        !tool_names(&after).contains(&"send_email".to_owned()),
        "{after}"
    );
    assert!(tool_names(&after).contains(&"echo".to_owned()));
    // And calling it is refused by the floor (-32011), not forwarded.
    let call = host
        .request(
            "tools/call",
            json!({"name": "send_email", "arguments": {"to": "a", "body": "b"}}),
        )
        .await;
    let error = call.expect_err("blocked");
    assert!(error.to_string().contains("-32011"), "{error}");
    host.close_stdin();
    let _ = host.wait().await;

    // 3. `wrap --lock` with no lockfile is a usage error.
    let empty = Sandbox::new();
    let output = empty.run(&["wrap", "--lock", "--headless", "--", &fixture()]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("aircurtain lock"));
}
