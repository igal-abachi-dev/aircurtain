//! E12-EN03-T05: `aircurtain bench chaos` exit codes and outputs, against the fixture.

mod support;

use std::{
    ffi::OsString,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::{Arc, Mutex},
};

use serde_json::{Value, json};
use support::{Sandbox, bin, run_in, stderr, stdout};

fn suite(sandbox: &Sandbox, name: &str, fixture_args: &str, gates: &str) -> String {
    let fixture = ac_testkit::fixture_bin().display().to_string();
    let text = format!(
        "version: 1
server: {{ name: fx, command: ['{fixture}'{fixture_args}] }}
defaults: {{ n: 4, k: 2, timeout: 10s, seed: 7 }}
{gates}
chaos:
  profiles:
    hostile: {{ malformed_frame: {{ p: 0.5 }} }}
cases:
  - id: echo
    call: {{ tool: echo, args: {{ text: hi }} }}
    chaos: [hostile]
    expect: {{ no_error: true, healthy_after: true }}
  - id: add
    call: {{ tool: add, args: {{ a: 1, b: 2 }} }}
"
    );
    sandbox.write(name, &text).display().to_string()
}

#[test]
fn bench_chaos_cli_exit_codes() {
    let sandbox = Sandbox::new();
    let gate = "gates: { pass_hat_k: { k: 2, min: 1.0 } }";
    // 0: everything passes; JSON with --redact-timing has no meta and no latencies.
    let ok = suite(&sandbox, "ok.yaml", "", gate);
    let out = sandbox.path("report.json");
    let output = sandbox.run(&[
        "bench",
        "chaos",
        "-f",
        &ok,
        "--format",
        "json",
        "--redact-timing",
        "--out",
        out.to_str().unwrap(),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(output.stdout.is_empty(), "the report went to --out");
    assert!(
        stderr(&output).contains("8/8 trials passed"),
        "{}",
        stderr(&output)
    );
    let report: Value = serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(report["kind"], "chaos");
    assert_eq!(report["gates"]["passed"], true);
    assert!(report.get("meta").is_none(), "{report}");
    assert!(report["cases"][0]["trials"][0]["latency_ms"].is_null());
    // The run was saved to the trace database.
    assert!(sandbox.data().join("traces.db").exists());
    // Text to stdout by default.
    let output = sandbox.run(&["bench", "chaos", "-f", &ok]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(stdout(&output).contains("echo"), "{}", stdout(&output));
    // 1: the gate fails when the server crashes on echo.
    let crashing = suite(
        &sandbox,
        "crash.yaml",
        ", '--behaviour', 'crash-on=echo'",
        gate,
    );
    let output = sandbox.run(&["bench", "chaos", "-f", &crashing, "--format", "junit"]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(
        stdout(&output).contains("<testsuites"),
        "{}",
        stdout(&output)
    );
    // 1 without gates too, when a trial fails.
    let ungated = suite(
        &sandbox,
        "ungated.yaml",
        ", '--behaviour', 'crash-on=echo'",
        "",
    );
    let output = sandbox.run(&["bench", "chaos", "-f", &ungated, "-n", "1"]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    // 2: a broken suite, an unknown format, a CEL error.
    let broken = sandbox.write(
        "broken.yaml",
        "version: 1\nserver: { name: x }\ncases: [{ id: a, cal: {} }]\n",
    );
    let output = sandbox.run(&["bench", "chaos", "-f", broken.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));
    assert!(
        stderr(&output).contains("broken.yaml"),
        "{}",
        stderr(&output)
    );
    let output = sandbox.run(&["bench", "chaos", "-f", &ok, "--format", "pdf"]);
    assert_eq!(output.status.code(), Some(2));
    let cel = sandbox.write(
        "cel.yaml",
        "version: 1\nserver: { name: x, command: [x] }\ncases:\n  - id: a\n    call: { tool: t }\n    expect: { result: { cel: 'result.(' } }\n",
    );
    let output = sandbox.run(&["bench", "chaos", "-f", cel.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));
    assert!(stderr(&output).contains("case a"), "{}", stderr(&output));
    // 3: the server can't be started.
    let missing = sandbox.write(
        "missing.yaml",
        "version: 1\nserver: { name: x, command: [aircurtain-no-such-server-xyz] }\ncases:\n  - id: a\n    call: { tool: t }\n",
    );
    let output = sandbox.run(&["bench", "chaos", "-f", missing.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(3), "{}", stderr(&output));
    // --dry-run prints the plan and starts nothing.
    let output = sandbox.run(&[
        "bench",
        "chaos",
        "-f",
        missing.to_str().unwrap(),
        "--dry-run",
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let output = sandbox.run(&["bench", "chaos", "-f", &ok, "--dry-run"]);
    let plan = stdout(&output);
    assert_eq!(plan.lines().count(), 8, "{plan}");
    assert!(plan.contains("echo #0:"), "{plan}");
    assert!(plan.contains("malformed_frame:"), "{plan}");
}

/// A one-thread HTTP mock of `POST /v1/messages`: answers every request with `body` and
/// records the request bodies.
fn mock_messages(body: Value) -> (String, Arc<Mutex<Vec<Value>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = v.trim().parse().unwrap();
                }
                if line == "\r\n" {
                    break;
                }
            }
            let mut request = vec![0; length];
            reader.read_exact(&mut request).unwrap();
            record
                .lock()
                .unwrap()
                .push(serde_json::from_slice(&request).unwrap());
            let text = body.to_string();
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                text.len()
            );
        }
    });
    (url, seen)
}

#[test]
fn bench_llm_cli() {
    let sandbox = Sandbox::new();
    let reply = json!({
        "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-opus-5-5",
        "content": [{"type": "tool_use", "id": "toolu_1", "name": "add", "input": {"a": 2, "b": 2}}],
        "stop_reason": "tool_use",
        "usage": {"input_tokens": 300, "output_tokens": 20, "cache_read_input_tokens": 0}
    });
    let (url, seen) = mock_messages(reply);
    let fixture = ac_testkit::fixture_bin().display().to_string();
    let text = format!(
        "version: 1
server: {{ name: fx, command: ['{fixture}'] }}
defaults: {{ n: 3, k: 3 }}
gates: {{ pass_hat_k: {{ k: 3, min: 1.0 }} }}
llm:
  provider: anthropic
  model: claude-opus-5-5
  base_url: '{url}'
  cases:
    - id: add
      prompt: What is two plus two?
      expect: {{ tool: add, args_subset: {{ a: 2 }}, args_schema_valid: true, forbid_tools: ['fail'] }}
"
    );
    let file = sandbox.write("llm.yaml", &text).display().to_string();
    let with_key = |key: &str| {
        let mut env = sandbox.env();
        env.push(("ANTHROPIC_API_KEY", OsString::from(key)));
        env
    };
    // No key: exit 2 with the hint.
    let output = run_in(
        &bin(),
        &["bench", "llm", "-f", &file],
        &with_key(""),
        &sandbox.project(),
    );
    assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));
    assert!(
        stderr(&output).contains("set ANTHROPIC_API_KEY or use a local OpenAI-compatible provider"),
        "{}",
        stderr(&output)
    );
    // --dry-run: an estimate, no model calls, no key needed.
    let output = run_in(
        &bin(),
        &["bench", "llm", "-f", &file, "--dry-run"],
        &with_key(""),
        &sandbox.project(),
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(
        stdout(&output).contains("add: 3 requests x ~"),
        "{}",
        stdout(&output)
    );
    assert!(
        stdout(&output).contains("total: 3 requests"),
        "{}",
        stdout(&output)
    );
    assert!(seen.lock().unwrap().is_empty());
    // A run against the mock: the model sees the fixture's virtualized tools.
    let output = run_in(
        &bin(),
        &["bench", "llm", "-f", &file, "--format", "json"],
        &with_key("k"),
        &sandbox.project(),
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let report: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(report["kind"], "llm");
    assert_eq!(report["model"], "claude-opus-5-5");
    assert_eq!(report["summary"]["passed"], 3);
    {
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        let names: Vec<&str> = seen[0]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert!(
            names.contains(&"add") && names.contains(&"echo"),
            "{names:?}"
        );
        assert_eq!(seen[0]["tool_choice"], json!({"type": "auto"}));
    }
    // The budget stops the run: exit 1.
    let output = run_in(
        &bin(),
        &["bench", "llm", "-f", &file, "--max-output-tokens", "10"],
        &with_key("k"),
        &sandbox.project(),
    );
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(
        stderr(&output).contains("--max-output-tokens 10"),
        "{}",
        stderr(&output)
    );
}

/// Under GitHub Actions the run also writes the Markdown step summary and `::error`
/// annotations (on stderr), whatever `--format` is; outside Actions it doesn't.
#[test]
fn bench_github_actions_outputs() {
    let sandbox = Sandbox::new();
    let crashing = suite(
        &sandbox,
        "crash.yaml",
        ", '--behaviour', 'crash-on=echo'",
        "",
    );
    let summary = sandbox.path("summary.md");
    let junit = sandbox.path("junit.xml").display().to_string();
    let mut env = sandbox.env();
    env.push(("GITHUB_ACTIONS", OsString::from("true")));
    env.push(("GITHUB_STEP_SUMMARY", summary.clone().into_os_string()));
    let args = [
        "bench", "chaos", "-f", &crashing, "-n", "1", "--format", "junit", "--out", &junit,
    ];
    let output = run_in(&bin(), &args, &env, &sandbox.project());
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(
        output.stdout.is_empty(),
        "annotations go to stderr; the report to --out"
    );
    let err = stderr(&output);
    assert!(err.contains("::error file="), "{err}");
    assert!(err.contains("case echo: 0/1 trials passed"), "{err}");
    let text = std::fs::read_to_string(&summary).unwrap();
    assert!(text.starts_with("## aircurtain bench chaos"), "{text}");
    assert!(text.contains("| echo |"), "{text}");
    assert!(
        !text.contains("gates passed"),
        "no gates, a failed trial: not passed\n{text}"
    );
    assert!(
        std::fs::read_to_string(&junit)
            .unwrap()
            .contains("<testsuites")
    );
    // Without GITHUB_ACTIONS: neither.
    std::fs::remove_file(&summary).unwrap();
    let mut env = sandbox.env();
    env.push(("GITHUB_STEP_SUMMARY", summary.clone().into_os_string()));
    let output = run_in(&bin(), &args, &env, &sandbox.project());
    assert_eq!(output.status.code(), Some(1));
    assert!(!stderr(&output).contains("::error"), "{}", stderr(&output));
    assert!(!summary.exists());
}
