//! `cargo xtask perf overhead` (plan §16): the latency aircurtain adds to a stdio
//! round trip. Sends N sequential `tools/call echo` (1 KB) to the fixture directly,
//! then through `aircurtain wrap --headless --no-policy`, and compares percentiles.

use std::{
    ffi::OsStr,
    io::{self, BufRead as _, BufReader, Write as _},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    time::Instant,
};

use clap::Subcommand;
use hdrhistogram::Histogram;
use serde_json::{Value, json};

#[derive(Subcommand)]
pub enum Action {
    /// Added latency of `wrap` over a direct stdio round trip.
    Overhead {
        /// Measured calls per run.
        #[arg(long, default_value_t = 10_000)]
        calls: u64,
        /// Fail when the added p99 exceeds this (µs).
        #[arg(long, default_value_t = 1_000)]
        max_p99_us: u64,
        /// Unmeasured calls first.
        #[arg(long, default_value_t = 500)]
        warmup: u64,
    },
}

pub fn run(action: Action, cargo: &OsStr, root: &Path) -> io::Result<u8> {
    match action {
        Action::Overhead {
            calls,
            max_p99_us,
            warmup,
        } => overhead(cargo, root, calls, max_p99_us, warmup),
    }
}

fn exe(root: &Path, name: &str) -> PathBuf {
    root.join("target")
        .join("release")
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

struct Peer {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    line: String,
}

impl Peer {
    // A benchmark drives the binaries directly; it is not an upstream session.
    #[allow(clippy::disallowed_methods)]
    fn spawn(program: &Path, args: &[&OsStr], env: &[(&str, &Path)]) -> io::Result<Self> {
        let mut child = Command::new(program)
            .args(args)
            .envs(env.iter().map(|(k, v)| (*k, *v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("no stdin"))?;
        let stdout = BufReader::new(
            child
                .stdout
                .take()
                .ok_or_else(|| io::Error::other("no stdout"))?,
        );
        Ok(Self {
            child,
            stdin,
            stdout,
            line: String::new(),
        })
    }

    fn send(&mut self, frame: &Value) -> io::Result<()> {
        let mut bytes = serde_json::to_vec(frame).map_err(io::Error::other)?;
        bytes.push(b'\n');
        self.stdin.write_all(&bytes)?;
        self.stdin.flush()
    }

    /// Reads lines until the response to `id`.
    fn response(&mut self, id: u64) -> io::Result<()> {
        loop {
            self.line.clear();
            if self.stdout.read_line(&mut self.line)? == 0 {
                return Err(io::Error::other("the server closed its stdout"));
            }
            let frame: Value = serde_json::from_str(&self.line).map_err(io::Error::other)?;
            if frame.get("id").and_then(Value::as_u64) == Some(id) {
                if frame.get("error").is_some() {
                    return Err(io::Error::other(format!(
                        "error reply: {}",
                        self.line.trim()
                    )));
                }
                return Ok(());
            }
        }
    }

    fn initialize(&mut self) -> io::Result<()> {
        self.send(
            &json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
            "protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": {"name": "xtask-perf", "version": "0"}}}),
        )?;
        self.response(0)?;
        self.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
    }

    fn close(mut self) {
        drop(self.stdin);
        let _ = self.child.wait();
    }
}

/// Runs `warmup + calls` echo calls; returns the measured round trips in µs.
fn measure(peer: &mut Peer, calls: u64, warmup: u64) -> io::Result<Histogram<u64>> {
    let mut histogram =
        Histogram::<u64>::new_with_bounds(1, 60_000_000, 3).map_err(io::Error::other)?;
    let text = "x".repeat(1024);
    peer.initialize()?;
    for n in 0..warmup + calls {
        let id = n + 1;
        let frame = json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {"name": "echo", "arguments": {"text": text}}});
        let started = Instant::now();
        peer.send(&frame)?;
        peer.response(id)?;
        let us = u64::try_from(started.elapsed().as_micros())
            .unwrap_or(u64::MAX)
            .max(1);
        if n >= warmup {
            histogram.saturating_record(us);
        }
    }
    Ok(histogram)
}

fn row(name: &str, h: &Histogram<u64>) -> String {
    format!(
        "{name:<10} {:>8} {:>8} {:>8} {:>8}",
        h.value_at_quantile(0.5),
        h.value_at_quantile(0.99),
        h.value_at_quantile(0.999),
        h.max()
    )
}

#[allow(clippy::disallowed_methods)]
fn overhead(
    cargo: &OsStr,
    root: &Path,
    calls: u64,
    max_p99_us: u64,
    warmup: u64,
) -> io::Result<u8> {
    let built = Command::new(cargo)
        .current_dir(root)
        .args([
            "build",
            "--release",
            "-p",
            "aircurtain",
            "--bin",
            "aircurtain",
            "-p",
            "aircurtain-testkit",
            "--bin",
            "ac-fixture",
        ])
        .status()?;
    if !built.success() {
        return Ok(1);
    }
    let fixture = exe(root, "ac-fixture");
    let aircurtain = exe(root, "aircurtain");
    let scratch = std::env::temp_dir().join(format!("aircurtain-perf-{}", std::process::id()));
    std::fs::create_dir_all(&scratch)?;
    let db = scratch.join("perf.db");

    eprintln!(
        "direct: {calls} calls (+{warmup} warm-up) to {}",
        fixture.display()
    );
    let mut direct = Peer::spawn(&fixture, &[], &[])?;
    let direct_h = measure(&mut direct, calls, warmup)?;
    direct.close();

    eprintln!("through: aircurtain wrap --headless --no-policy");
    let args: Vec<&OsStr> = vec![
        OsStr::new("--db"),
        db.as_os_str(),
        OsStr::new("wrap"),
        OsStr::new("--headless"),
        OsStr::new("--no-policy"),
        OsStr::new("--"),
        fixture.as_os_str(),
    ];
    let mut through = Peer::spawn(&aircurtain, &args, &[("AIRCURTAIN_HOME", &scratch)])?;
    let through_h = measure(&mut through, calls, warmup)?;
    through.close();
    let _ = std::fs::remove_dir_all(&scratch);

    let added = through_h
        .value_at_quantile(0.99)
        .saturating_sub(direct_h.value_at_quantile(0.99));
    let mut out = io::stdout().lock();
    writeln!(
        out,
        "{:<10} {:>8} {:>8} {:>8} {:>8}  (µs, {calls} calls, 1 KB echo)",
        "run", "p50", "p99", "p99.9", "max"
    )?;
    writeln!(out, "{}", row("direct", &direct_h))?;
    writeln!(out, "{}", row("through", &through_h))?;
    writeln!(out, "added p99: {added} µs (budget {max_p99_us} µs)")?;
    Ok(u8::from(added > max_p99_us))
}
