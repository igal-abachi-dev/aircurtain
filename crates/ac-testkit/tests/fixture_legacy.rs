//! Legacy-era (`initialize`-based) behaviour of `ac-fixture` over stdio.
#![allow(clippy::disallowed_methods)] // tests spawn the fixture directly

use std::{
    io::Write,
    process::{Command, Output, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

use serde_json::{Value, json};

/// Runs the fixture with `args`, writes `input` lines to stdin, closes stdin and
/// collects the output (failing the test after 20 s).
fn run_fixture(args: &[&str], input: &[Value]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ac-fixture"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ac-fixture");
    let mut stdin = child.stdin.take().expect("stdin");
    for line in input {
        let mut bytes = serde_json::to_vec(line).expect("serialize");
        bytes.push(b'\n');
        stdin.write_all(&bytes).expect("write stdin");
    }
    drop(stdin);
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    rx.recv_timeout(Duration::from_secs(20))
        .expect("fixture did not exit within 20 s")
        .expect("wait for fixture")
}

fn stdout_frames(output: &Output) -> Vec<Value> {
    String::from_utf8(output.stdout.clone())
        .expect("stdout is UTF-8")
        .lines()
        .map(|line| serde_json::from_str(line).expect("stdout line is JSON"))
        .collect()
}

fn response(frames: &[Value], id: i64) -> &Value {
    frames
        .iter()
        .find(|frame| frame["id"] == json!(id))
        .unwrap_or_else(|| panic!("no response with id {id} in {frames:#?}"))
}

fn request(id: i64, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

fn initialize(id: i64) -> Value {
    request(
        id,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "test", "version": "0"},
        }),
    )
}

fn initialized() -> Value {
    json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
}

#[test]
fn fixture_legacy_initialize_roundtrip() {
    let output = run_fixture(
        &[],
        &[
            initialize(1),
            initialized(),
            request(2, "tools/list", json!({})),
            request(
                3,
                "tools/call",
                json!({"name": "echo", "arguments": {"text": "hi"}}),
            ),
            request(
                4,
                "tools/call",
                json!({"name": "add", "arguments": {"a": 2, "b": 3}}),
            ),
        ],
    );
    assert!(output.status.success(), "exit: {:?}", output.status);
    let frames = stdout_frames(&output);

    let init = &response(&frames, 1)["result"];
    assert_eq!(init["protocolVersion"], "2025-06-18");
    assert_eq!(init["serverInfo"]["name"], "ac-fixture");
    assert_eq!(init["capabilities"]["tools"]["listChanged"], true);
    assert_eq!(init["instructions"], "fixture server");

    let names: Vec<&str> = response(&frames, 2)["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .map(|tool| tool["name"].as_str().expect("name"))
        .collect();
    assert_eq!(names, ["echo", "add", "slow", "fail"]);

    assert_eq!(response(&frames, 3)["result"]["content"][0]["text"], "hi");
    assert_eq!(response(&frames, 4)["result"]["content"][0]["text"], "5");
    assert_eq!(frames.len(), 4, "a notification must not be answered");
}

#[test]
fn fixture_answers_unsupported_version_with_latest() {
    let mut init = initialize(1);
    init["params"]["protocolVersion"] = json!("2024-01-01");
    let frames = stdout_frames(&run_fixture(&[], &[init]));
    assert_eq!(
        response(&frames, 1)["result"]["protocolVersion"],
        "2025-11-25"
    );
}

#[test]
fn fixture_tools_list_paginates() {
    let output = run_fixture(
        &["--page-size", "2"],
        &[
            initialize(1),
            initialized(),
            request(2, "tools/list", json!({})),
            request(3, "tools/list", json!({"cursor": "2"})),
        ],
    );
    let frames = stdout_frames(&output);
    let first = &response(&frames, 2)["result"];
    assert_eq!(first["tools"].as_array().expect("tools").len(), 2);
    assert_eq!(first["nextCursor"], "2");
    let second = &response(&frames, 3)["result"];
    assert_eq!(second["tools"].as_array().expect("tools").len(), 2);
    assert!(
        second.get("nextCursor").is_none(),
        "last page has no cursor"
    );
}

#[test]
fn fixture_crash_on_exits_with_code_3() {
    let output = run_fixture(
        &["--behaviour", "crash-on=echo"],
        &[
            initialize(1),
            initialized(),
            request(
                2,
                "tools/call",
                json!({"name": "echo", "arguments": {"text": "x"}}),
            ),
        ],
    );
    assert_eq!(output.status.code(), Some(3));
}

#[test]
fn fixture_writes_nothing_but_json_to_stdout() {
    let output = run_fixture(
        &["--behaviour", "stderr-noise"],
        &[
            initialize(1),
            initialized(),
            request(2, "tools/list", json!({})),
            request(3, "ping", json!({})),
            request(4, "nope/unknown", json!({})),
        ],
    );
    let frames = stdout_frames(&output); // panics if any line isn't JSON
    assert_eq!(frames.len(), 4);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.matches("noise").count() >= 4, "stderr: {stderr}");
}

#[test]
fn fixture_rejects_requests_before_initialize() {
    let frames = stdout_frames(&run_fixture(
        &[],
        &[
            request(1, "tools/list", json!({})),
            request(2, "nope", json!({})),
        ],
    ));
    assert_eq!(response(&frames, 1)["error"]["code"], -32002);
    assert_eq!(response(&frames, 2)["error"]["code"], -32601);
}

#[test]
fn fixture_malformed_json_precedes_next_response() {
    let output = run_fixture(&["--behaviour", "malformed-json"], &[initialize(1)]);
    let stdout = String::from_utf8(output.stdout).expect("UTF-8");
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 2);
    assert!(serde_json::from_str::<Value>(lines[0]).is_err());
    assert!(serde_json::from_str::<Value>(lines[1]).is_ok());
}

#[test]
fn fixture_oversize_echo_has_requested_length() {
    let frames = stdout_frames(&run_fixture(
        &["--behaviour", "oversize=100000"],
        &[
            initialize(1),
            request(
                2,
                "tools/call",
                json!({"name": "echo", "arguments": {"text": "x"}}),
            ),
        ],
    ));
    let text = response(&frames, 2)["result"]["content"][0]["text"]
        .as_str()
        .expect("text");
    assert_eq!(text.len(), 100_000);
}

#[test]
fn fixture_slow_drip_still_yields_whole_lines() {
    let frames = stdout_frames(&run_fixture(
        &["--behaviour", "slow-drip"],
        &[initialize(1), request(2, "ping", json!({}))],
    ));
    assert_eq!(frames.len(), 2);
}

#[test]
fn fixture_fail_tool_sets_is_error() {
    let frames = stdout_frames(&run_fixture(
        &[],
        &[
            initialize(1),
            request(2, "tools/call", json!({"name": "fail", "arguments": {}})),
        ],
    ));
    assert_eq!(response(&frames, 2)["result"]["isError"], true);
}

#[test]
fn fixture_spawn_grandchild_reports_pid() {
    use std::io::BufRead;
    // The grandchild inherits the fixture's stdio handles on Windows, so the pipes stay
    // open until it dies: read the PID line incrementally and kill it before waiting.
    let mut child = Command::new(env!("CARGO_BIN_EXE_ac-fixture"))
        .args(["--behaviour", "spawn-grandchild"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ac-fixture");
    let stderr = child.stderr.take().expect("stderr");
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for line in std::io::BufReader::new(stderr)
            .lines()
            .map_while(Result::ok)
        {
            if let Some(pid) = line.strip_prefix("GRANDCHILD_PID=") {
                let _ = tx.send(pid.trim().parse::<u32>().expect("numeric pid"));
                return;
            }
        }
    });
    let pid = rx
        .recv_timeout(Duration::from_secs(20))
        .expect("GRANDCHILD_PID line within 20 s");
    assert!(pid > 0);
    kill_pid(pid);
    drop(child.stdin.take());
    let status = child.wait().expect("wait for fixture");
    assert!(status.success());
}

fn kill_pid(pid: u32) {
    let pid = pid.to_string();
    let _ = if cfg!(windows) {
        Command::new("taskkill").args(["/F", "/PID", &pid]).output()
    } else {
        Command::new("kill").args(["-9", &pid]).output()
    };
}
