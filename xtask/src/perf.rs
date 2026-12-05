//! Performance checks (plan §16).
//!
//! - `cargo xtask perf overhead [--profile passthrough|full-waf]`: the latency
//!   aircurtain adds to a stdio round trip. Sends N sequential `tools/call echo` (1 KB)
//!   to the fixture directly, then through `aircurtain wrap --headless` (with no policy,
//!   or with `examples/policy-heavy.yaml`), and compares percentiles.
//! - `cargo xtask perf gate` (E13-EN01-T02): both overhead profiles, the criterion
//!   benches (sanitizer on 1 MiB, strict parse + hash of a 100-tool list), the release
//!   binary size, the gzipped UI size and the idle RSS of a `wrap` process. Each metric
//!   must stay under its absolute budget, and under its value in `perf-baseline.json`
//!   for this machine plus 20% (and a per-metric noise floor). `--update-baseline`
//!   records the current values instead.

use std::{
    collections::BTreeMap,
    ffi::OsStr,
    io::{self, BufRead as _, BufReader, Write as _},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    time::{Duration, Instant},
};

use clap::{Subcommand, ValueEnum};
use hdrhistogram::Histogram;
use serde_json::{Value, json};

/// The server name the heavy policy is written for.
const SERVER: &str = "fx";
/// A regression is a value over the baseline by more than this fraction.
const TOLERANCE: f64 = 0.20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Profile {
    /// No policy: the floor only.
    Passthrough,
    /// `examples/policy-heavy.yaml`: 20 CEL rules, a parameter lock, the sanitizer.
    FullWaf,
}

impl Profile {
    fn key(self) -> &'static str {
        match self {
            Self::Passthrough => "passthrough",
            Self::FullWaf => "full_waf",
        }
    }

    /// The plan §16 budget for the added p99 (µs).
    /// The fixture's switches: the full-WAF profile locks `echo`'s `tenant_id`.
    fn fixture_args(self) -> &'static [&'static str] {
        match self {
            Self::Passthrough => &[],
            Self::FullWaf => &["--behaviour", "tenant-param"],
        }
    }

    fn budget_p99_us(self) -> u64 {
        match self {
            Self::Passthrough => 1_000,
            Self::FullWaf => 3_000,
        }
    }
}

#[derive(Subcommand)]
pub enum Action {
    /// Added latency of `wrap` over a direct stdio round trip.
    Overhead {
        /// Measured calls per run.
        #[arg(long, default_value_t = 10_000)]
        calls: u64,
        /// Fail when the added p99 exceeds this (µs; default: the profile's budget).
        #[arg(long)]
        max_p99_us: Option<u64>,
        /// Unmeasured calls first.
        #[arg(long, default_value_t = 500)]
        warmup: u64,
        /// What runs in the pipeline.
        #[arg(long, value_enum, default_value = "passthrough")]
        profile: Profile,
    },
    /// Every plan §16 budget, and no regression over 20% against perf-baseline.json.
    Gate {
        /// Measured calls per overhead profile.
        #[arg(long, default_value_t = 3_000)]
        calls: u64,
        /// Unmeasured calls first.
        #[arg(long, default_value_t = 300)]
        warmup: u64,
        /// The baseline file.
        #[arg(long, default_value = "perf-baseline.json")]
        baseline: PathBuf,
        /// This machine's key in the baseline (default: $PERF_MACHINE, else "local").
        #[arg(long)]
        machine: Option<String>,
        /// Record the measured values as this machine's baseline instead of comparing.
        #[arg(long)]
        update_baseline: bool,
    },
}

// The xtask's reports go to stdout (it is never an MCP channel).
#[allow(clippy::disallowed_methods)]
pub fn run(action: Action, cargo: &OsStr, root: &Path) -> io::Result<u8> {
    match action {
        Action::Overhead {
            calls,
            max_p99_us,
            warmup,
            profile,
        } => {
            if !build(cargo, root)? {
                return Ok(1);
            }
            let result = overhead(root, profile, calls, warmup)?;
            let budget = max_p99_us.unwrap_or_else(|| profile.budget_p99_us());
            let mut out = io::stdout().lock();
            result.print(&mut out, calls)?;
            writeln!(
                out,
                "added p99: {} µs (budget {budget} µs)",
                result.added_p99()
            )?;
            Ok(u8::from(result.added_p99() > budget))
        }
        Action::Gate {
            calls,
            warmup,
            baseline,
            machine,
            update_baseline,
        } => {
            let machine = machine
                .or_else(|| std::env::var("PERF_MACHINE").ok())
                .unwrap_or_else(|| "local".into());
            let baseline = if baseline.is_absolute() {
                baseline
            } else {
                root.join(baseline)
            };
            gate(
                cargo,
                root,
                calls,
                warmup,
                &baseline,
                &machine,
                update_baseline,
            )
        }
    }
}

fn exe(root: &Path, name: &str) -> PathBuf {
    root.join("target")
        .join("release")
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

/// Builds the release binary and the fixture.
#[allow(clippy::disallowed_methods)]
fn build(cargo: &OsStr, root: &Path) -> io::Result<bool> {
    Ok(Command::new(cargo)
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
        .status()?
        .success())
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

    /// Reads lines until the response to `id`; an error reply or a tool error (a denied
    /// call) fails the measurement, so a policy that blocks can't look fast.
    fn response(&mut self, id: u64) -> io::Result<()> {
        loop {
            self.line.clear();
            if self.stdout.read_line(&mut self.line)? == 0 {
                return Err(io::Error::other("the server closed its stdout"));
            }
            let frame: Value = serde_json::from_str(&self.line).map_err(io::Error::other)?;
            if frame.get("id").and_then(Value::as_u64) == Some(id) {
                let tool_error = frame.pointer("/result/isError") == Some(&Value::Bool(true));
                if frame.get("error").is_some() || tool_error {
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

/// Direct and through-aircurtain round trips.
struct Overhead {
    profile: Profile,
    direct: Histogram<u64>,
    through: Histogram<u64>,
}

impl Overhead {
    fn added(&self, q: f64) -> u64 {
        self.through
            .value_at_quantile(q)
            .saturating_sub(self.direct.value_at_quantile(q))
    }

    fn added_p50(&self) -> u64 {
        self.added(0.5)
    }

    fn added_p99(&self) -> u64 {
        self.added(0.99)
    }

    fn print(&self, out: &mut impl io::Write, calls: u64) -> io::Result<()> {
        writeln!(
            out,
            "{:<10} {:>8} {:>8} {:>8} {:>8}  (µs, {calls} calls, 1 KB echo, {})",
            "run",
            "p50",
            "p99",
            "p99.9",
            "max",
            self.profile.key()
        )?;
        writeln!(out, "{}", row("direct", &self.direct))?;
        writeln!(out, "{}", row("through", &self.through))
    }
}

/// The `wrap` arguments of a profile (the heavy policy needs `--name fx`).
fn wrap_args<'a>(
    root: &Path,
    profile: Profile,
    db: &'a Path,
    fixture: &'a Path,
) -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = vec![
        "--db".into(),
        db.as_os_str().into(),
        "wrap".into(),
        "--headless".into(),
        "--name".into(),
        SERVER.into(),
    ];
    match profile {
        Profile::Passthrough => args.push("--no-policy".into()),
        Profile::FullWaf => {
            args.push("--policy".into());
            args.push(root.join("examples").join("policy-heavy.yaml").into());
        }
    }
    args.push("--".into());
    args.push(fixture.as_os_str().into());
    args.extend(profile.fixture_args().iter().map(Into::into));
    args
}

fn overhead(root: &Path, profile: Profile, calls: u64, warmup: u64) -> io::Result<Overhead> {
    let fixture = exe(root, "ac-fixture");
    let aircurtain = exe(root, "aircurtain");
    let scratch = std::env::temp_dir().join(format!(
        "aircurtain-perf-{}-{}",
        std::process::id(),
        profile.key()
    ));
    std::fs::create_dir_all(&scratch)?;
    let db = scratch.join("perf.db");

    eprintln!(
        "direct: {calls} calls (+{warmup} warm-up) to {}",
        fixture.display()
    );
    let fixture_args: Vec<&OsStr> = profile.fixture_args().iter().map(OsStr::new).collect();
    let mut direct = Peer::spawn(&fixture, &fixture_args, &[])?;
    let direct_h = measure(&mut direct, calls, warmup)?;
    direct.close();

    eprintln!("through: aircurtain wrap --headless ({})", profile.key());
    let args = wrap_args(root, profile, &db, &fixture);
    let args: Vec<&OsStr> = args.iter().map(|a| a.as_os_str()).collect();
    let mut through = Peer::spawn(&aircurtain, &args, &[("AIRCURTAIN_HOME", &scratch)])?;
    let through_h = measure(&mut through, calls, warmup);
    through.close();
    let _ = std::fs::remove_dir_all(&scratch);
    Ok(Overhead {
        profile,
        direct: direct_h,
        through: through_h?,
    })
}

/// One gated metric (lower is better).
struct Metric {
    key: String,
    value: f64,
    unit: &'static str,
    /// The plan §16 budget.
    budget: f64,
    /// Differences below this are noise, whatever the percentage.
    noise: f64,
}

/// Runs the criterion benches and reads each mean (ms).
#[allow(clippy::disallowed_methods)]
fn benches(cargo: &OsStr, root: &Path) -> io::Result<Vec<Metric>> {
    let status = Command::new(cargo)
        .current_dir(root)
        .args([
            "bench",
            "-p",
            "aircurtain-engine",
            "--bench",
            "sanitizer",
            "--bench",
            "catalog_hash",
            "--",
            "--warm-up-time",
            "2",
            "--measurement-time",
            "5",
        ])
        .status()?;
    if !status.success() {
        return Err(io::Error::other("cargo bench failed"));
    }
    let mean_ms = |id: &str| -> io::Result<f64> {
        let path = root
            .join("target")
            .join("criterion")
            .join(id)
            .join("new")
            .join("estimates.json");
        let text = std::fs::read_to_string(&path)
            .map_err(|e| io::Error::other(format!("{}: {e}", path.display())))?;
        let value: Value = serde_json::from_str(&text).map_err(io::Error::other)?;
        value
            .pointer("/mean/point_estimate")
            .and_then(Value::as_f64)
            .map(|ns| ns / 1e6)
            .ok_or_else(|| io::Error::other(format!("{}: no mean", path.display())))
    };
    Ok(vec![
        Metric {
            key: "bench.sanitize_1mib_ms".into(),
            value: mean_ms("sanitize_1mib_mixed")?,
            unit: "ms",
            budget: 5.0,
            noise: 0.3,
        },
        Metric {
            key: "bench.strict_parse_hash_100_tools_ms".into(),
            value: mean_ms("strict_parse_hash_100_tools")?,
            unit: "ms",
            budget: 2.0,
            noise: 0.1,
        },
    ])
}

/// The gzipped UI bundle (KB), via the UI's own size script.
#[allow(clippy::disallowed_methods)]
fn ui_kb(root: &Path) -> io::Result<f64> {
    let ui = root.join("ui");
    if !ui.join("dist").join("index.html").is_file() {
        return Err(io::Error::other(
            "ui/dist is not built: run `cargo xtask build-ui` first",
        ));
    }
    let output = Command::new("node")
        .current_dir(&ui)
        .args(["scripts/size-check.mjs", "--max-kb", "100000"])
        .output()?;
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines()
        .find(|l| l.contains("total (gzip)"))
        .and_then(|l| l.split_whitespace().next())
        .and_then(|n| n.parse().ok())
        .ok_or_else(|| io::Error::other(format!("no total in the size script's output: {text}")))
}

/// RSS (MB) of an idle `wrap --headless` after 5 s.
fn idle_rss_mb(root: &Path) -> io::Result<f64> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let fixture = exe(root, "ac-fixture");
    let scratch = std::env::temp_dir().join(format!("aircurtain-perf-{}-rss", std::process::id()));
    std::fs::create_dir_all(&scratch)?;
    let db = scratch.join("perf.db");
    let args = wrap_args(root, Profile::Passthrough, &db, &fixture);
    let args: Vec<&OsStr> = args.iter().map(|a| a.as_os_str()).collect();
    let mut peer = Peer::spawn(
        &exe(root, "aircurtain"),
        &args,
        &[("AIRCURTAIN_HOME", &scratch)],
    )?;
    peer.initialize()?;
    std::thread::sleep(Duration::from_secs(5));
    let pid = Pid::from_u32(peer.child.id());
    let mut system = System::new().map_err(io::Error::other)?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().with_memory(),
    );
    let bytes = system.process(pid).map(sysinfo::Process::memory);
    peer.close();
    let _ = std::fs::remove_dir_all(&scratch);
    bytes
        .map(|b| b as f64 / (1024.0 * 1024.0))
        .ok_or_else(|| io::Error::other("cannot read the wrap process's memory"))
}

/// Every metric of the gate.
fn measure_all(cargo: &OsStr, root: &Path, calls: u64, warmup: u64) -> io::Result<Vec<Metric>> {
    let mut metrics = Vec::new();
    for profile in [Profile::Passthrough, Profile::FullWaf] {
        let result = overhead(root, profile, calls, warmup)?;
        result.print(&mut io::stderr(), calls)?;
        metrics.push(Metric {
            key: format!("overhead.{}.added_p50_us", profile.key()),
            value: result.added_p50() as f64,
            unit: "µs",
            budget: profile.budget_p99_us() as f64,
            noise: 50.0,
        });
        metrics.push(Metric {
            key: format!("overhead.{}.added_p99_us", profile.key()),
            value: result.added_p99() as f64,
            unit: "µs",
            budget: profile.budget_p99_us() as f64,
            noise: 150.0,
        });
    }
    metrics.extend(benches(cargo, root)?);
    let binary = std::fs::metadata(exe(root, "aircurtain"))?.len() as f64 / (1024.0 * 1024.0);
    metrics.push(Metric {
        key: "size.binary_mb".into(),
        value: binary,
        unit: "MB",
        // Raised from 25 MB (ADR-0008 amendment, 2026-12-05).
        budget: 40.0,
        noise: 0.5,
    });
    metrics.push(Metric {
        key: "size.ui_gzip_kb".into(),
        value: ui_kb(root)?,
        unit: "KB",
        budget: 500.0,
        noise: 10.0,
    });
    metrics.push(Metric {
        key: "rss.wrap_idle_mb".into(),
        value: idle_rss_mb(root)?,
        unit: "MB",
        budget: 30.0,
        noise: 2.0,
    });
    Ok(metrics)
}

/// The verdict of one metric against its budget and baseline.
fn verdict(metric: &Metric, base: Option<f64>) -> Option<String> {
    if metric.value >= metric.budget {
        return Some(format!(
            "over the budget of {} {}",
            metric.budget, metric.unit
        ));
    }
    let base = base?;
    let limit = base * (1.0 + TOLERANCE);
    (metric.value > limit && metric.value - base > metric.noise).then(|| {
        format!(
            "{:+.0}% over the baseline {base:.2} {}",
            (metric.value / base - 1.0) * 100.0,
            metric.unit
        )
    })
}

#[allow(clippy::disallowed_methods)]
fn gate(
    cargo: &OsStr,
    root: &Path,
    calls: u64,
    warmup: u64,
    baseline_path: &Path,
    machine: &str,
    update: bool,
) -> io::Result<u8> {
    if !build(cargo, root)? {
        return Ok(1);
    }
    let metrics = measure_all(cargo, root, calls, warmup)?;
    let mut doc: Value = match std::fs::read_to_string(baseline_path) {
        Ok(text) => serde_json::from_str(&text).map_err(io::Error::other)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => json!({"machines": {}}),
        Err(e) => return Err(e),
    };
    let base = doc
        .pointer(&format!("/machines/{machine}/metrics"))
        .cloned();
    let mut out = io::stdout().lock();
    writeln!(
        out,
        "{:<40} {:>10} {:>10} {:>10}  verdict",
        "metric", "value", "baseline", "budget"
    )?;
    let mut failed = 0;
    for metric in &metrics {
        let base = base
            .as_ref()
            .and_then(|b| b.get(&metric.key))
            .and_then(Value::as_f64);
        // Recording a baseline still enforces the absolute budgets.
        let problem = verdict(metric, if update { None } else { base });
        if problem.is_some() {
            failed += 1;
        }
        writeln!(
            out,
            "{:<40} {:>10.2} {:>10} {:>10}  {}",
            metric.key,
            metric.value,
            base.map_or_else(|| "-".to_owned(), |b| format!("{b:.2}")),
            format!("{} {}", metric.budget, metric.unit),
            problem.as_deref().unwrap_or("ok")
        )?;
    }
    if update && failed > 0 {
        writeln!(
            out,
            "perf gate: {failed} metric(s) over budget; the baseline was not recorded"
        )?;
        return Ok(1);
    }
    if update {
        let values: BTreeMap<&str, f64> = metrics
            .iter()
            .map(|m| (m.key.as_str(), (m.value * 100.0).round() / 100.0))
            .collect();
        if let Some(machines) = doc.as_object_mut().and_then(|d| {
            d.entry("machines")
                .or_insert_with(|| json!({}))
                .as_object_mut()
        }) {
            machines.insert(machine.to_owned(), json!({"metrics": values}));
        }
        let mut text = serde_json::to_string_pretty(&doc).map_err(io::Error::other)?;
        text.push('\n');
        std::fs::write(baseline_path, text)?;
        writeln!(
            out,
            "recorded the baseline of {machine} in {}",
            baseline_path.display()
        )?;
        return Ok(0);
    }
    if base.is_none() {
        writeln!(
            out,
            "no baseline for {machine} in {}: only the absolute budgets were checked \
             (record one with --update-baseline)",
            baseline_path.display()
        )?;
    }
    if failed > 0 {
        writeln!(out, "perf gate: {failed} metric(s) failed")?;
        return Ok(1);
    }
    writeln!(out, "perf gate: passed")?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metric(value: f64) -> Metric {
        Metric {
            key: "m".into(),
            value,
            unit: "ms",
            budget: 5.0,
            noise: 0.3,
        }
    }

    #[test]
    fn verdict_applies_budget_tolerance_and_noise() {
        assert_eq!(verdict(&metric(1.0), None), None);
        assert!(verdict(&metric(5.0), None).unwrap().contains("budget"));
        // +50% but within the noise floor: fine.
        assert_eq!(verdict(&metric(0.6), Some(0.4)), None);
        // +19%: fine.
        assert_eq!(verdict(&metric(2.38), Some(2.0)), None);
        // +25% and over the noise floor: a regression.
        let regressed = verdict(&metric(2.5), Some(2.0)).unwrap();
        assert!(
            regressed.contains("+25% over the baseline 2.00 ms"),
            "{regressed}"
        );
        // Faster is always fine.
        assert_eq!(verdict(&metric(1.0), Some(2.0)), None);
    }
}
