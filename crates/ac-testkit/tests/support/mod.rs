//! Helpers that drive `ac-fixture` directly (independent of `ScriptedHost`).
#![allow(clippy::disallowed_methods, dead_code)] // tests spawn the fixture directly

use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, ChildStdin, Command, Output, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

use serde_json::{Value, json};

/// Runs the fixture with `args`, writes `input` lines to stdin, closes stdin and
/// collects the output (failing the test after 20 s).
pub fn run_fixture(args: &[&str], input: &[Value]) -> Output {
    let mut child = spawn(args, Stdio::piped());
    let mut stdin = child.stdin.take().expect("stdin");
    for line in input {
        write_line(&mut stdin, line);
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

fn spawn(args: &[&str], stdout: Stdio) -> Child {
    Command::new(env!("CARGO_BIN_EXE_ac-fixture"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(stdout)
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ac-fixture")
}

fn write_line(stdin: &mut ChildStdin, frame: &Value) {
    let mut bytes = serde_json::to_vec(frame).expect("serialize");
    bytes.push(b'\n');
    stdin.write_all(&bytes).expect("write stdin");
    stdin.flush().expect("flush stdin");
}

/// Every stdout line of `output`, parsed as JSON (panics on a non-JSON line).
pub fn stdout_frames(output: &Output) -> Vec<Value> {
    String::from_utf8(output.stdout.clone())
        .expect("stdout is UTF-8")
        .lines()
        .map(|line| serde_json::from_str(line).expect("stdout line is JSON"))
        .collect()
}

/// The response with integer id `id`.
pub fn response(frames: &[Value], id: i64) -> &Value {
    frames
        .iter()
        .find(|frame| frame["id"] == json!(id))
        .unwrap_or_else(|| panic!("no response with id {id} in {frames:#?}"))
}

/// A JSON-RPC request.
pub fn request(id: i64, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

/// A legacy `initialize` request.
pub fn initialize(id: i64) -> Value {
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

/// The legacy `notifications/initialized` notification.
pub fn initialized() -> Value {
    json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
}

/// `params` with the modern `_meta` protocol version added.
pub fn modern(mut params: Value) -> Value {
    params["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "0"},
        "io.modelcontextprotocol/clientCapabilities": {"elicitation": {}},
    });
    params
}

/// An interactive fixture: send a frame, then read the next stdout frame.
pub struct Interactive {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: mpsc::Receiver<Value>,
}

impl Interactive {
    /// Spawns the fixture with `args`.
    pub fn spawn(args: &[&str]) -> Self {
        let mut child = spawn(args, Stdio::piped());
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().expect("stdout");
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let frame = serde_json::from_str(&line).expect("stdout line is JSON");
                if tx.send(frame).is_err() {
                    return;
                }
            }
        });
        Self {
            child,
            stdin,
            lines,
        }
    }

    /// Writes one frame to the fixture's stdin.
    pub fn send(&mut self, frame: &Value) {
        write_line(self.stdin.as_mut().expect("stdin open"), frame);
    }

    /// The next stdout frame, within 10 s.
    pub fn recv(&self) -> Value {
        self.lines
            .recv_timeout(Duration::from_secs(10))
            .expect("a stdout frame within 10 s")
    }

    /// Sends `frame` and returns the next stdout frame.
    pub fn call(&mut self, frame: &Value) -> Value {
        self.send(frame);
        self.recv()
    }
}

impl Drop for Interactive {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
