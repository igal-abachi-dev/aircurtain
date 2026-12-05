//! `bench chaos` and `bench llm` (plan §11.1, §11.2, §15.9).
//!
//! `bench chaos`: seeded fault injection against a server, through the same pipeline,
//! policy and lock as production. `bench llm`: single-turn routing pass^k of a model over
//! the server's virtualized `tools/list`.
//!
//! Exit codes: 0 when the gates pass (with no gates and no baseline: when every trial
//! passed), 1 when they don't or a token budget stopped the run, 2 for a bad suite, flag
//! or missing API key, 3 when the server can't be started, 4 when the report can't be
//! written.

use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};

use ac_bench::{
    chaos::{
        runner::{self, ChaosOptions, DepsFactory, RunError},
        server::{BenchServer, BenchTarget},
    },
    gate::{Gate, compare},
    lint::{LintCtx, LintReport, Linter, PolicyInput},
    llm::{
        LlmProvider,
        anthropic::AnthropicProvider,
        openai_compat::OpenAiCompatProvider,
        runner::{self as llm_runner, DEFAULT_MODEL, LlmOptions, LlmRunError},
    },
    persist::persist,
    report::{Format, RunReport},
    suite::Suite,
    tokens::{AnthropicCountTokens, Counted, Heuristic, TokenEstimator},
};
use ac_engine::{
    PolicyMode,
    catalog::{CatalogHandle, ItemKind},
    lock::{LockFile, LockSnapshot},
    policy::PolicyStore,
};
use ac_proxy::{
    SessionDeps,
    process::{CommandSpec, resolve},
};
use serde_json::{Value, json};

use crate::{
    cli::{BenchCompareArgs, BenchRunArgs, GlobalArgs, TokenMode},
    commands::runtime,
    exit::{ExitCode, Outcome},
    logging::say,
    output, paths,
    policy_locator::{self, LocateArgs},
    wiring::{Callouts, FloorFlags, Telemetry, floor_config, phase1_pipeline},
};

/// How long the runtime may take to wind down (a blocking stdin or stderr read of a
/// stopped server must not keep the process alive).
const SHUTDOWN: std::time::Duration = std::time::Duration::from_secs(5);

fn usage(message: impl AsRef<str>) -> Outcome {
    say(message);
    ExitCode::UsageOrConfig.into()
}

/// A path from the suite, relative to the suite's directory.
fn beside(suite: &Path, rel: &str) -> PathBuf {
    let rel = Path::new(rel);
    if rel.is_absolute() {
        rel.to_path_buf()
    } else {
        suite.parent().unwrap_or(Path::new(".")).join(rel)
    }
}

fn target(suite: &Suite) -> Result<(BenchTarget, Option<CommandSpec>), Outcome> {
    match (&suite.server.command, &suite.server.url) {
        (Some(argv), _) => {
            let Some((program, args)) = argv.split_first() else {
                return Err(usage("server.command is empty"));
            };
            let spec = CommandSpec {
                program: program.clone(),
                args: args.to_vec(),
                env: Vec::new(),
                cwd: None,
            };
            let path_env = std::env::var_os("PATH").unwrap_or_default();
            match resolve(&spec, &path_env) {
                Ok(cmd) => Ok((BenchTarget::Command(cmd), Some(spec))),
                Err(error) => {
                    say(format!("cannot start {program}: {error}"));
                    Err(ExitCode::Upstream.into())
                }
            }
        }
        (None, Some(url)) => Ok((BenchTarget::Url(url.clone()), None)),
        (None, None) => Err(usage("the suite's server needs a command or a url")),
    }
}

/// The suite's policy (dev without one) and its file.
fn policy(suite: &Suite, file: &Path) -> Result<(Arc<PolicyStore>, Option<PathBuf>), String> {
    let Some(rel) = &suite.server.policy else {
        return Ok((PolicyStore::dev(), None));
    };
    let path = beside(file, rel);
    let cwd = std::env::current_dir().unwrap_or_else(|_| ".".into());
    let locate = LocateArgs {
        policy: Some(&path),
        no_policy: false,
        workspace: None,
        locked: false,
    };
    let opened = policy_locator::locate(&locate, |k| std::env::var_os(k), &cwd)
        .and_then(|choice| policy_locator::open(&choice, &locate, &[], &cwd))
        .map_err(|e| e.to_string())?;
    Ok((opened.store, Some(path)))
}

fn lock(suite: &Suite, file: &Path) -> Result<Arc<LockSnapshot>, String> {
    match &suite.server.lock {
        Some(rel) => {
            let path = beside(file, rel);
            LockFile::read(&path)
                .map(|f| Arc::new(f.snapshot()))
                .map_err(|e| format!("server.lock: {e}"))
        }
        None => Ok(Arc::default()),
    }
}

fn lint(
    suite: &Suite,
    tools: &[Value],
    policy: Option<(&Path, PolicyMode)>,
    source: Option<&CommandSpec>,
) -> LintReport {
    let catalog = ac_bench::lint::source::from_lists([(ItemKind::Tool, tools)]);
    let linter = Linter::standard();
    let tokens = Heuristic;
    let cx = LintCtx {
        server: &suite.server.name,
        catalog: &catalog,
        policy: policy.map(|(path, mode)| PolicyInput { path, mode }),
        source,
        tokens: &tokens,
        ci: false,
        other_tools: &[],
    };
    let refs: Vec<&Value> = tools.iter().collect();
    LintReport {
        findings: linter.run(&cx),
        tool_tokens: vec![(suite.server.name.clone(), tokens.list_tokens(&refs))],
        rules: linter
            .rules()
            .into_iter()
            .map(|(id, text, _)| (id.to_owned(), text.to_owned()))
            .collect(),
    }
}

fn write(
    report: &RunReport,
    format: Format,
    suite_file: &str,
    out: Option<&Path>,
) -> std::io::Result<()> {
    let color =
        out.is_none() && crate::output::is_terminal() && std::env::var_os("NO_COLOR").is_none();
    let mut buffer = Vec::new();
    format
        .reporter(suite_file, color)
        .write(report, &mut buffer)?;
    match out {
        Some(path) => std::fs::write(path, buffer),
        None => {
            let mut stdout = output::out();
            stdout.write_all(&buffer)?;
            stdout.flush()
        }
    }
}

/// Under GitHub Actions (`GITHUB_ACTIONS=true`), whatever the `--format`: the Markdown
/// report is appended to `$GITHUB_STEP_SUMMARY` and `::error` annotations go to stderr
/// (the runner reads workflow commands there too; stdout may be the report). Failures to
/// write them are only logged.
pub fn github_extras(
    report: &RunReport,
    format: Format,
    suite_file: &str,
    env: impl Fn(&str) -> Option<std::ffi::OsString>,
) {
    if env("GITHUB_ACTIONS").as_deref() != Some(std::ffi::OsStr::new("true")) {
        return;
    }
    if format != Format::Github {
        let mut buffer = Vec::new();
        if Format::Github
            .reporter(suite_file, false)
            .write(report, &mut buffer)
            .is_ok()
        {
            let _ = std::io::stderr().write_all(&buffer);
        }
    }
    if let Some(path) = env("GITHUB_STEP_SUMMARY").filter(|p| !p.is_empty()) {
        let mut buffer = Vec::new();
        let written = Format::Markdown
            .reporter(suite_file, false)
            .write(report, &mut buffer)
            .and_then(|()| {
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&path)?
                    .write_all(&buffer)
            });
        if let Err(error) = written {
            tracing::warn!("cannot write the step summary: {error}");
        }
    }
}

/// A report: a JSON report file when `what` names one, else a run id in the trace
/// database.
fn report_ref(global: &GlobalArgs, what: &str) -> Result<RunReport, String> {
    let path = Path::new(what);
    if path.is_file() {
        return std::fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|t| RunReport::from_json(&t))
            .map_err(|e| format!("{what}: {e}"));
    }
    let db = paths::db_path(global.db.as_deref());
    let missing = || format!("{what}: neither a report file nor a stored bench run");
    if !db.is_file() {
        return Err(missing());
    }
    let store = ac_store::Store::open(&db).map_err(|e| format!("{}: {e}", db.display()))?;
    let run = store
        .bench_run(what)
        .map_err(|e| e.to_string())?
        .ok_or_else(missing)?;
    let trials = store.bench_trials(what).map_err(|e| e.to_string())?;
    ac_bench::persist::report_from_rows(&run, &trials)
}

/// `bench compare A B`: per-case pass^k and p95 of B against A; exit 1 when B regresses
/// (pass^k down by 0.1 or more, or p95 up by 20 % and 5 ms or more), 2 when a run can't
/// be read.
pub fn compare_runs(global: &GlobalArgs, args: &BenchCompareArgs) -> Outcome {
    let (base, new) = match (report_ref(global, &args.a), report_ref(global, &args.b)) {
        (Ok(base), Ok(new)) => (base, new),
        (Err(error), _) | (_, Err(error)) => return usage(error),
    };
    let deltas = compare(&base, &new);
    let regressed: Vec<&ac_bench::gate::CaseDelta> =
        deltas.iter().filter(|d| d.regressed).collect();
    match args.format.as_deref().unwrap_or("text") {
        "json" => {
            let doc = json!({
                "a": args.a,
                "b": args.b,
                "regressed": !regressed.is_empty(),
                "thresholds": {
                    "pass_hat_k_drop": ac_bench::gate::PASS_HAT_K_DROP,
                    "p95_increase": ac_bench::gate::P95_INCREASE,
                    "p95_min_delta_ms": ac_bench::gate::P95_MIN_DELTA_MS,
                },
                "cases": deltas,
            });
            output::line(serde_json::to_string_pretty(&doc).unwrap_or_default());
        }
        "text" => output::line(delta_table(&deltas)),
        other => return usage(format!("unknown --format {other}; use text or json")),
    }
    if regressed.is_empty() {
        say(format!(
            "bench compare: no regressions in {} cases",
            deltas.len()
        ));
        ExitCode::Ok.into()
    } else {
        for delta in &regressed {
            say(format!("regressed: {}", delta.describe()));
        }
        say(format!(
            "bench compare: {} of {} cases regressed",
            regressed.len(),
            deltas.len()
        ));
        ExitCode::GateOrLockFailure.into()
    }
}

fn delta_table(deltas: &[ac_bench::gate::CaseDelta]) -> String {
    use ac_bench::report::{millis, ratio};
    let cell = |v: Option<f64>| v.map_or_else(|| "-".to_owned(), ratio);
    let mut rows = vec![[
        "case".to_owned(),
        "k".to_owned(),
        "pass^k A".to_owned(),
        "pass^k B".to_owned(),
        "delta".to_owned(),
        "p95 A".to_owned(),
        "p95 B".to_owned(),
        String::new(),
    ]];
    for d in deltas {
        let delta = match (d.base_pass_hat_k, d.new_pass_hat_k) {
            (Some(a), Some(b)) => format!("{:+.2}", b - a),
            (None, Some(_)) => "new".to_owned(),
            _ => "removed".to_owned(),
        };
        rows.push([
            d.case.clone(),
            d.k.to_string(),
            cell(d.base_pass_hat_k),
            cell(d.new_pass_hat_k),
            delta,
            millis(d.base_p95_ms),
            millis(d.new_p95_ms),
            if d.regressed {
                "REGRESSED".to_owned()
            } else {
                String::new()
            },
        ]);
    }
    let mut widths = [0_usize; 8];
    for row in &rows {
        for (w, c) in widths.iter_mut().zip(row) {
            *w = (*w).max(c.chars().count());
        }
    }
    rows.iter()
        .map(|row| {
            row.iter()
                .zip(widths)
                .map(|(c, w)| format!("{c:<w$}"))
                .collect::<Vec<_>>()
                .join("  ")
                .trim_end()
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The suite and the flags, checked.
struct Loaded {
    suite: Suite,
    text: String,
    file: String,
    format: Format,
    baseline: Option<RunReport>,
}

fn load(global: &GlobalArgs, args: &BenchRunArgs) -> Result<Loaded, Outcome> {
    let file = args.file.display().to_string();
    let text =
        std::fs::read_to_string(&args.file).map_err(|error| usage(format!("{file}: {error}")))?;
    let suite = Suite::parse(&text, &file).map_err(|error| usage(error.to_string()))?;
    let format = match args.format.as_deref() {
        None => Format::Text,
        Some(name) => Format::parse(name).ok_or_else(|| {
            usage(format!(
                "unknown --format {name}; use text, json, junit, sarif, markdown or github"
            ))
        })?,
    };
    let baseline = match &args.baseline {
        Some(what) => Some(
            report_ref(global, &what.to_string_lossy())
                .map_err(|error| usage(format!("--baseline {error}")))?,
        ),
        None => None,
    };
    Ok(Loaded {
        suite,
        text,
        file,
        format,
        baseline,
    })
}

/// The server side: target, pipeline factory, telemetry.
struct Harness {
    target: BenchTarget,
    source: Option<CommandSpec>,
    policy_file: Option<PathBuf>,
    mode: PolicyMode,
    deps: DepsFactory,
    telemetry: Telemetry,
}

fn harness(global: &GlobalArgs, args: &BenchRunArgs, suite: &Suite) -> Result<Harness, Outcome> {
    let (policy_store, policy_file) = policy(suite, &args.file).map_err(usage)?;
    let lock = lock(suite, &args.file).map_err(usage)?;
    let flags = FloorFlags {
        allow_private_net: &[],
        ssrf_resolve: false,
        max_frame_bytes: None,
        max_inflight: None,
        unsafe_ignore_lock: false,
    };
    let floor = floor_config(flags, policy_store.current().floor.as_ref()).map_err(usage)?;
    let (target, source) = target(suite)?;
    let mode = policy_store.current().mode;
    let telemetry = Telemetry::open(&paths::db_path(global.db.as_deref()), Vec::new());
    let (sink, store_ctl) = (telemetry.sink.clone(), telemetry.store_ctl.clone());
    // No approval broker: a bench has nobody to approve a `hold:`.
    let callouts = Callouts::default();
    let deps: DepsFactory = Arc::new(move || SessionDeps {
        pipeline: phase1_pipeline(sink.clone(), store_ctl.clone(), &floor, &callouts),
        sink: sink.clone(),
        store_ctl: store_ctl.clone(),
        catalog: CatalogHandle::default(),
        holds: None,
        lock: lock.clone(),
        policy: policy_store.clone(),
        mocks: callouts.mocks.clone(),
    });
    Ok(Harness {
        target,
        source,
        policy_file,
        mode,
        deps,
        telemetry,
    })
}

/// Lint, baseline, gates, persist, output, exit code.
fn finish(
    loaded: &Loaded,
    args: &BenchRunArgs,
    harness: &Harness,
    mut report: RunReport,
    tools: &[Value],
) -> Outcome {
    let suite = &loaded.suite;
    let what = report.kind.as_str();
    if suite.gates.lint.is_some() {
        report.lint = Some(lint(
            suite,
            tools,
            harness.policy_file.as_deref().map(|p| (p, harness.mode)),
            harness.source.as_ref(),
        ));
    }
    if let Some(base) = &loaded.baseline {
        report.baseline = compare(base, &report);
    }
    let mut gates = Gate::evaluate(&report, &suite.gates);
    let gated = suite.gates.pass_hat_k.is_some()
        || suite.gates.latency_p95_ms.is_some()
        || suite.gates.lint.is_some()
        || loaded.baseline.is_some();
    if !gated {
        // No gates: every trial must pass; say so in the report, so the summary and
        // the exit code agree.
        let failed: usize = report
            .cases
            .iter()
            .map(|c| c.trials.iter().filter(|t| !t.passed).count())
            .sum();
        if failed > 0 {
            gates.passed = false;
            gates.violations.push(ac_bench::gate::Violation {
                gate: "trials".into(),
                message: format!("{failed} trials failed (no gates set: every trial must pass)"),
            });
        }
    }
    let passed = gates.passed;
    report.gates = Some(gates);
    let config = json!({
        "file": loaded.file,
        "server": suite.server.name,
        "seed": report.seed,
        "n": report.n,
        "k": report.k,
        "model": report.model,
        "effort": report.effort,
    });
    let telemetry = &harness.telemetry;
    if !persist(&report, &config, telemetry.store_ctl.as_ref()) && telemetry.writer.is_some() {
        say("the run could not be saved to the trace database");
    }
    telemetry.close();
    say(format!(
        "bench {what}: {}/{} trials passed, pass^{} = {:.2}{}",
        report.summary.passed,
        report.summary.trials,
        report.k,
        report.pass_hat_k(report.k),
        if passed { "" } else { " - FAILED" }
    ));
    if args.redact_timing {
        report.redact_timing();
    }
    if let Err(error) = write(&report, loaded.format, &loaded.file, args.out.as_deref()) {
        say(format!("cannot write the report: {error}"));
        return ExitCode::Internal.into();
    }
    github_extras(&report, loaded.format, &loaded.file, |k| {
        std::env::var_os(k)
    });
    if passed {
        ExitCode::Ok.into()
    } else {
        ExitCode::GateOrLockFailure.into()
    }
}

/// `bench chaos`.
pub fn chaos(global: &GlobalArgs, args: &BenchRunArgs) -> Outcome {
    let loaded = match load(global, args) {
        Ok(loaded) => loaded,
        Err(outcome) => return outcome,
    };
    let suite = &loaded.suite;
    if let Err(error) = runner::check_suite(suite) {
        return usage(format!("{}: {error}", loaded.file));
    }
    let opts = ChaosOptions {
        suite_file: loaded.file.clone(),
        suite_text: loaded.text.clone(),
        n: args.n,
        k: args.k,
        seed: args.seed,
        policy_mode: PolicyMode::Dev,
        run_id: ulid::Ulid::new().to_string(),
    };
    if args.dry_run {
        for (case, attempt, faults) in runner::plan(suite, &opts) {
            let faults = if faults.is_empty() {
                "no faults".to_owned()
            } else {
                faults.join(", ")
            };
            output::line(format!("{case} #{attempt}: {faults}"));
        }
        return ExitCode::Ok.into();
    }
    let harness = match harness(global, args, suite) {
        Ok(harness) => harness,
        Err(outcome) => return outcome,
    };
    let opts = ChaosOptions {
        policy_mode: harness.mode,
        ..opts
    };
    let rt = match runtime(true) {
        Ok(rt) => rt,
        Err(outcome) => return outcome,
    };
    let run = rt.block_on(runner::run(
        suite,
        &harness.target,
        harness.deps.clone(),
        &opts,
    ));
    rt.shutdown_timeout(SHUTDOWN);
    match run {
        Ok(run) => finish(&loaded, args, &harness, run.report, &run.tools),
        Err(RunError::Suite(error)) => {
            harness.telemetry.close();
            usage(error)
        }
        Err(RunError::Server(error)) => {
            harness.telemetry.close();
            say(error);
            ExitCode::Upstream.into()
        }
    }
}

/// The suite's provider.
fn provider(suite: &Suite) -> Result<Box<dyn LlmProvider>, String> {
    let llm = llm_runner::spec(suite).map_err(|e| e.to_string())?;
    let model = llm.model.as_deref().unwrap_or(DEFAULT_MODEL);
    let env = |name: &str| std::env::var(name).ok();
    match llm.provider.as_str() {
        "anthropic" => {
            let mut provider = AnthropicProvider::from_env(env, llm.base_url.as_deref(), model)
                .map_err(|e| e.to_string())?
                .effort(llm.effort.as_deref());
            if let Some(version) = &llm.anthropic_version {
                provider = provider.version(version);
            }
            Ok(Box::new(provider))
        }
        "openai_compat" | "openai" => {
            let base_url = llm
                .base_url
                .as_deref()
                .ok_or("llm.base_url is required for an OpenAI-compatible provider")?;
            Ok(Box::new(
                OpenAiCompatProvider::from_env(env, base_url, model).map_err(|e| e.to_string())?,
            ))
        }
        other => Err(format!(
            "unknown llm.provider {other}; use anthropic or openai_compat"
        )),
    }
}

/// `bench llm --dry-run`: the estimate, printed.
fn estimate(
    loaded: &Loaded,
    args: &BenchRunArgs,
    opts: &LlmOptions,
    tools: &[Value],
    rt: &tokio::runtime::Runtime,
) -> Outcome {
    let suite = &loaded.suite;
    let counted: Counted;
    let tokens: &dyn TokenEstimator = match args.tokens {
        TokenMode::Heuristic => &Heuristic,
        TokenMode::Anthropic => {
            let model = suite
                .llm
                .as_ref()
                .and_then(|l| l.model.as_deref())
                .unwrap_or(DEFAULT_MODEL);
            let base = suite.llm.as_ref().and_then(|l| l.base_url.as_deref());
            let counter =
                match AnthropicCountTokens::from_env(|k| std::env::var(k).ok(), base, model) {
                    Ok(counter) => counter,
                    Err(error) => return usage(error.to_string()),
                };
            let refs: Vec<&Value> = tools.iter().collect();
            match rt.block_on(counter.per_tool(&refs)) {
                Ok(c) => {
                    counted = c;
                    &counted
                }
                Err(error) => return usage(format!("count_tokens: {error}")),
            }
        }
    };
    let estimate = match llm_runner::estimate(suite, tools, opts, tokens) {
        Ok(estimate) => estimate,
        Err(error) => return usage(error.to_string()),
    };
    for (case, n, per) in &estimate.cases {
        output::line(format!(
            "{case}: {n} requests x ~{per} input tokens = ~{}",
            u64::from(*n) * per
        ));
    }
    output::line(format!(
        "total: {} requests, ~{} input tokens before prompt caching (output up to 1024 per request)",
        estimate.requests(),
        estimate.input_tokens()
    ));
    ExitCode::Ok.into()
}

/// `bench llm`.
pub fn llm(global: &GlobalArgs, args: &BenchRunArgs) -> Outcome {
    let loaded = match load(global, args) {
        Ok(loaded) => loaded,
        Err(outcome) => return outcome,
    };
    let suite = &loaded.suite;
    if let Err(error) = llm_runner::check_suite(suite) {
        return usage(format!("{}: {error}", loaded.file));
    }
    // The key is checked before anything starts (a dry run needs none).
    let provider = if args.dry_run {
        None
    } else {
        match provider(suite) {
            Ok(provider) => Some(provider),
            Err(error) => return usage(error),
        }
    };
    let opts = LlmOptions {
        suite_file: loaded.file.clone(),
        suite_text: loaded.text.clone(),
        n: args.n,
        k: args.k,
        seed: args.seed,
        run_id: ulid::Ulid::new().to_string(),
        max_input_tokens: args.max_input_tokens,
        max_output_tokens: args.max_output_tokens,
    };
    let harness = match harness(global, args, suite) {
        Ok(harness) => harness,
        Err(outcome) => return outcome,
    };
    let rt = match runtime(true) {
        Ok(rt) => rt,
        Err(outcome) => return outcome,
    };
    // The virtualized tools/list: what the host would see through the policy.
    let started = rt.block_on(async {
        let server = BenchServer::start(
            &harness.target,
            &suite.server.name,
            harness.mode,
            (harness.deps)(),
            runner::STARTUP_TIMEOUT,
        )
        .await?;
        let tools = server.tools.clone();
        server.stop().await;
        Ok::<_, String>(tools)
    });
    let tools = match started {
        Ok(tools) => tools,
        Err(error) => {
            rt.shutdown_timeout(SHUTDOWN);
            harness.telemetry.close();
            say(error);
            return ExitCode::Upstream.into();
        }
    };
    let Some(provider) = provider else {
        let outcome = estimate(&loaded, args, &opts, &tools, &rt);
        rt.shutdown_timeout(SHUTDOWN);
        harness.telemetry.close();
        return outcome;
    };
    let run = rt.block_on(llm_runner::run(suite, &tools, provider.as_ref(), &opts));
    rt.shutdown_timeout(SHUTDOWN);
    match run {
        Ok(run) => {
            say(format!(
                "bench llm: {} input, {} cached, {} output tokens; {} retries",
                run.usage.input, run.usage.cache_read, run.usage.output, run.retries
            ));
            finish(&loaded, args, &harness, run.report, &tools)
        }
        Err(LlmRunError::Suite(error)) => {
            harness.telemetry.close();
            usage(error)
        }
        Err(LlmRunError::Budget(error)) => {
            harness.telemetry.close();
            say(format!("bench llm: {error}"));
            ExitCode::GateOrLockFailure.into()
        }
    }
}
