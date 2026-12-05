//! `audit --catalog servers.yaml` (plan §14, §19 Phase 4): one report over many servers.
//!
//! For each server in the catalog:
//! - **lint**, with the token tax of its `tools/list` (heuristic counts);
//! - a **chaos smoke**: `n = 5`, `k = 5`, the fuzz profile (seeded), each call followed by
//!   a health probe. Only the tools named under `smoke:`, else the read-only ones
//!   (`readOnlyHint`, or a read verb as the name's first word), are called, so an audit
//!   never fires a server's write or delete tools;
//! - a **rug-pull check**: the definitions from the first list are pinned, then compared
//!   with `tools/list` from the same process after the smoke calls, and with a fresh
//!   launch.
//!
//! A server whose `requires:` variables aren't set is skipped and labelled for a person
//! with credentials. Exit 0 when the report is written, 1 when any server's definitions
//! changed, 2 for an unusable catalog, 4 when the report can't be written.

use std::{collections::BTreeMap, fmt::Write as _, io::Write as _, path::Path, sync::Arc};

use ac_bench::{
    chaos::{
        runner::{self, ChaosOptions, ChaosRun, DepsFactory},
        server::BenchTarget,
    },
    lint::{LintCtx, LintFinding, Linter, Severity, source},
    suite::Suite,
    tokens::{Heuristic, TokenEstimator},
};
use ac_engine::{
    NullSink, NullStore, PolicyMode,
    catalog::{CatalogHandle, ItemKind},
    floor::FloorConfig,
    lock::{ServerLock, Source},
    policy::PolicyStore,
};
use ac_proxy::{
    SessionDeps,
    process::{CommandSpec, resolve},
};
use serde::Deserialize;
use serde_json::Value;

use crate::{
    cli::{AuditArgs, AuditFormat},
    commands::{
        init::{is_read_only, smoke_args},
        lock::{compare, pin},
        runtime,
    },
    exit::{ExitCode, Outcome},
    logging::say,
    oneshot::{FetchedCatalog, Target, fetch_catalog},
    output,
    wiring::{Callouts, phase1_pipeline},
};

/// Trials per smoke case, and the k of pass^k.
pub const SMOKE_N: u32 = 5;
/// The seed of the smoke's fuzzing.
pub const SMOKE_SEED: u64 = 42;
/// Lint warnings listed per server (errors are always all listed).
const MAX_WARNINGS: usize = 10;

/// `servers.yaml`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    /// Always 1.
    pub version: u32,
    /// The servers, in report order.
    pub servers: Vec<Entry>,
}

/// One server of the catalog.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// The name in the report.
    pub name: String,
    /// A stdio command (program first).
    #[serde(default)]
    pub command: Option<Vec<String>>,
    /// A Streamable HTTP URL.
    #[serde(default)]
    pub url: Option<String>,
    /// Extra environment for the command.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Variables that must be set (credentials); the server is skipped without them.
    #[serde(default)]
    pub requires: Vec<String>,
    /// The tools the chaos smoke calls (default: the read-only ones).
    #[serde(default)]
    pub smoke: Option<Vec<String>>,
    /// A note shown in the report.
    #[serde(default)]
    pub note: Option<String>,
}

/// The `${NAME}` references in `text`.
fn references(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find("${") {
        let after = rest.get(at + 2..).unwrap_or_default();
        let Some(end) = after.find('}') else { break };
        out.push(after.get(..end).unwrap_or_default().to_owned());
        rest = after.get(end + 1..).unwrap_or_default();
    }
    out
}

/// `text` with each `${NAME}` replaced by the variable's value (`Err(NAME)` when it's
/// unset or empty).
fn expand(text: &str, getenv: &dyn Fn(&str) -> Option<String>) -> Result<String, String> {
    let mut out = text.to_owned();
    for name in references(text) {
        let value = getenv(&name)
            .filter(|v| !v.is_empty())
            .ok_or(name.clone())?;
        out = out.replace(&format!("${{{name}}}"), &value);
    }
    Ok(out)
}

impl Entry {
    /// The command or URL, with `${NAME}` references expanded from `getenv`.
    fn target(&self, getenv: &dyn Fn(&str) -> Option<String>) -> Result<Target, String> {
        let missing = |name: String| format!("server {}: ${{{name}}} is not set", self.name);
        match (&self.command, &self.url) {
            (Some(argv), None) if !argv.is_empty() => Ok(Target::Command {
                argv: argv
                    .iter()
                    .map(|a| expand(a, getenv))
                    .collect::<Result<_, _>>()
                    .map_err(missing)?,
                env: self
                    .env
                    .iter()
                    .map(|(k, v)| Ok((k.clone(), expand(v, getenv)?)))
                    .collect::<Result<_, String>>()
                    .map_err(missing)?,
            }),
            (None, Some(url)) => Ok(Target::Url(expand(url, getenv).map_err(missing)?)),
            _ => Err(format!(
                "server {}: give exactly one of a non-empty command or a url",
                self.name
            )),
        }
    }

    /// The variables it needs: `requires:` and every `${NAME}` it references.
    fn needs(&self) -> Vec<String> {
        let mut names = self.requires.clone();
        let texts = self
            .command
            .iter()
            .flatten()
            .chain(self.url.iter())
            .chain(self.env.values());
        for name in texts.flat_map(|t| references(t)) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        names
    }

    fn source(&self) -> Source {
        Source {
            command: self.command.clone(),
            url: self.url.clone(),
        }
    }

    fn launch(&self) -> String {
        match (&self.command, &self.url) {
            (Some(argv), _) => argv.join(" "),
            (None, Some(url)) => url.clone(),
            (None, None) => String::new(),
        }
    }
}

/// Reads and checks the catalog.
pub fn load(path: &Path) -> Result<Catalog, String> {
    let file = path.display().to_string();
    let text = std::fs::read_to_string(path).map_err(|e| format!("{file}: {e}"))?;
    let catalog: Catalog = serde_saphyr::from_str(&text).map_err(|error| {
        let message = error.without_snippet().to_string();
        let message = message.lines().next().unwrap_or_default().trim().to_owned();
        match error.location() {
            Some(at) => format!("{file}:{}:{}: {message}", at.line(), at.column()),
            None => format!("{file}: {message}"),
        }
    })?;
    if catalog.version != 1 {
        return Err(format!("{file}: version must be 1"));
    }
    if catalog.servers.is_empty() {
        return Err(format!("{file}: servers is empty"));
    }
    let mut names = std::collections::BTreeSet::new();
    for entry in &catalog.servers {
        // The shape only: references expand to themselves here.
        entry
            .target(&|name| Some(format!("${{{name}}}")))
            .map_err(|e| format!("{file}: {e}"))?;
        if !names.insert(entry.name.as_str()) {
            return Err(format!("{file}: server {} is listed twice", entry.name));
        }
    }
    Ok(catalog)
}

/// The chaos smoke's outcome.
#[derive(Debug)]
pub enum Smoke {
    /// Not run, and why.
    NotRun(String),
    /// The runner failed.
    Failed(String),
    /// Ran.
    Ran {
        /// Cases (tools called).
        cases: usize,
        /// Trials that passed.
        passed: u32,
        /// Trials.
        trials: u32,
        /// Suite pass^k.
        pass_hat_k: f64,
        /// `case: first failure` for each failing case.
        failures: Vec<String>,
    },
}

/// One audited server.
#[derive(Debug)]
pub struct Audited {
    /// Items per kind.
    pub counts: BTreeMap<ItemKind, usize>,
    /// Estimated tokens of `tools/list`.
    pub tokens: u64,
    /// Lint findings.
    pub findings: Vec<LintFinding>,
    /// The chaos smoke.
    pub smoke: Smoke,
    /// Rug-pull check: drift lines (empty: stable).
    pub drift: Vec<String>,
    /// What the rug-pull check compared.
    pub compared: Vec<&'static str>,
    /// Problems worth a reader's attention (a `smoke:` tool that isn't listed).
    pub notes: Vec<String>,
}

/// A server's row.
#[derive(Debug)]
pub enum ServerOutcome {
    /// `requires:` unset.
    Skipped(Vec<String>),
    /// It could not be listed.
    Failed(String),
    /// Audited.
    Audited(Box<Audited>),
}

/// A server and its result.
#[derive(Debug)]
pub struct Row {
    /// The catalog entry.
    pub entry: Entry,
    /// What happened.
    pub outcome: ServerOutcome,
}

fn tools_of(fetched: &FetchedCatalog) -> &[Value] {
    fetched
        .items
        .get(&ItemKind::Tool)
        .map_or(&[][..], Vec::as_slice)
}

/// Only the tools of `fetched`, pinned (the in-session list has nothing else to
/// compare).
fn pin_tools(tools: &[Value]) -> Result<ServerLock, String> {
    let only = FetchedCatalog {
        server_info: None,
        instructions: None,
        items: BTreeMap::from([(ItemKind::Tool, tools.to_vec())]),
    };
    pin(Source::default(), &only)
}

/// How the entry is started, as written (unexpanded: lint messages may quote it).
fn spec_of(entry: &Entry) -> Option<CommandSpec> {
    let (program, args) = entry.command.as_ref()?.split_first()?;
    Some(CommandSpec {
        program: program.clone(),
        args: args.to_vec(),
        env: Vec::new(),
        cwd: None,
    })
}

/// A case id from a tool name: `[a-z0-9_-]`.
fn case_id(tool: &str) -> String {
    let id: String = tool
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    if id.is_empty() { "tool".into() } else { id }
}

/// The smoke suite: one case per tool to call, the fuzz profile, a health probe after
/// each call. Returns the suite text and notes about `smoke:` names that aren't listed.
pub fn smoke_suite(entry: &Entry, tools: &[Value]) -> (Option<String>, Vec<String>) {
    let by_name = |name: &str| {
        tools
            .iter()
            .find(|t| t.get("name").and_then(Value::as_str) == Some(name))
    };
    let mut notes = Vec::new();
    let chosen: Vec<&Value> = match &entry.smoke {
        Some(names) => names
            .iter()
            .filter_map(|name| {
                let tool = by_name(name);
                if tool.is_none() {
                    notes.push(format!("smoke tool {name} is not listed"));
                }
                tool
            })
            .collect(),
        None => tools.iter().filter(|t| is_read_only(t)).collect(),
    };
    if chosen.is_empty() {
        return (None, notes);
    }
    let mut text = format!(
        "version: 1\nserver: {{ name: {} }}\n\
         defaults: {{ n: {SMOKE_N}, k: {SMOKE_N}, timeout: 10s, seed: {SMOKE_SEED}, concurrency: 1 }}\n\
         chaos:\n  profiles:\n    fuzz: {{ arg_fuzz: {{ p: 0.5 }} }}\ncases:\n",
        Value::String(entry.name.clone())
    );
    let mut ids = std::collections::BTreeSet::new();
    for tool in chosen {
        let name = tool.get("name").and_then(Value::as_str).unwrap_or_default();
        let mut id = case_id(name);
        while !ids.insert(id.clone()) {
            id.push('_');
        }
        let _ = write!(
            text,
            "  - id: {id}\n    call: {{ tool: {}, args: {} }}\n    chaos: [fuzz]\n    expect: {{ healthy_after: true }}\n",
            Value::String(name.to_owned()),
            smoke_args(tool)
        );
    }
    (Some(text), notes)
}

/// Runs the smoke against `target`. No lockfile: a definition that changes mid-session
/// stays visible, so the second list shows what the server really sent.
fn run_smoke(suite_text: &str, target: &Target) -> Result<ChaosRun, String> {
    let suite = Suite::parse(suite_text, "audit").map_err(|e| e.to_string())?;
    let target = match target {
        Target::Command { argv, env } => {
            let (program, args) = argv.split_first().ok_or("an empty command")?;
            let spec = CommandSpec {
                program: program.clone(),
                args: args.to_vec(),
                env: env.clone(),
                cwd: None,
            };
            let path_env = std::env::var_os("PATH").unwrap_or_default();
            BenchTarget::Command(
                resolve(&spec, &path_env).map_err(|e| format!("cannot start it: {e}"))?,
            )
        }
        Target::Url(url) => BenchTarget::Url(url.clone()),
    };
    let deps: DepsFactory = Arc::new(move || SessionDeps {
        pipeline: phase1_pipeline(
            Arc::new(NullSink),
            Arc::new(NullStore),
            &FloorConfig::defaults(),
            &Callouts::default(),
        ),
        sink: Arc::new(NullSink),
        store_ctl: Arc::new(NullStore),
        catalog: CatalogHandle::default(),
        holds: None,
        lock: Arc::default(),
        policy: PolicyStore::dev(),
        mocks: Default::default(),
    });
    let opts = ChaosOptions {
        suite_file: "audit".into(),
        suite_text: suite_text.to_owned(),
        n: None,
        k: None,
        seed: None,
        policy_mode: PolicyMode::Dev,
        run_id: ulid::Ulid::new().to_string(),
    };
    let rt = runtime(true).map_err(|_| "cannot start the async runtime".to_owned())?;
    let run = rt.block_on(runner::run(&suite, &target, deps, &opts));
    rt.shutdown_timeout(std::time::Duration::from_secs(5));
    run.map_err(|e| e.to_string())
}

fn summarize(run: &ChaosRun) -> Smoke {
    let report = &run.report;
    let failures = report
        .cases
        .iter()
        .filter_map(|case| {
            let trial = case.trials.iter().find(|t| !t.passed)?;
            let reason = trial
                .reasons
                .first()
                .cloned()
                .unwrap_or_else(|| trial.outcome.clone());
            Some(format!("{}: {reason}", case.id))
        })
        .collect();
    Smoke::Ran {
        cases: report.cases.len(),
        passed: report.summary.passed,
        trials: report.summary.trials,
        pass_hat_k: report.pass_hat_k(SMOKE_N),
        failures,
    }
}

fn fetch(name: &str, target: &Target) -> Result<FetchedCatalog, String> {
    let rt = runtime(false).map_err(|_| "cannot start the async runtime".to_owned())?;
    let fetched = rt.block_on(fetch_catalog(name, target));
    rt.shutdown_timeout(std::time::Duration::from_secs(5));
    fetched
}

/// Lints every listed server (each sees the others' tool names, for AC-S003).
fn lint_all(
    fetched: &[(usize, FetchedCatalog)],
    entries: &[Entry],
) -> Vec<(Vec<LintFinding>, u64)> {
    let linter = Linter::standard();
    let name_of = |i: usize| entries.get(i).map_or("", |e| e.name.as_str());
    let all_tools: Vec<(String, String)> = fetched
        .iter()
        .flat_map(|(i, f)| {
            tools_of(f).iter().filter_map(move |t| {
                Some((name_of(*i).to_owned(), t.get("name")?.as_str()?.to_owned()))
            })
        })
        .collect();
    fetched
        .iter()
        .map(|(i, f)| {
            let name = name_of(*i);
            let catalog = source::from_lists(
                f.items
                    .iter()
                    .map(|(kind, items)| (*kind, items.as_slice())),
            );
            let others: Vec<(String, String)> = all_tools
                .iter()
                .filter(|(server, _)| server != name)
                .cloned()
                .collect();
            let spec = entries.get(*i).and_then(spec_of);
            let cx = LintCtx {
                server: name,
                catalog: &catalog,
                policy: None,
                source: spec.as_ref(),
                tokens: &Heuristic,
                ci: false,
                other_tools: &others,
            };
            let tools: Vec<&Value> = tools_of(f).iter().collect();
            (linter.run(&cx), Heuristic.list_tokens(&tools))
        })
        .collect()
}

/// Audits every entry, in order.
pub fn audit(catalog: Catalog, getenv: impl Fn(&str) -> Option<String>) -> Vec<Row> {
    let entries = catalog.servers;
    let mut fetched = Vec::new();
    let mut failed: BTreeMap<usize, ServerOutcome> = BTreeMap::new();
    for (i, entry) in entries.iter().enumerate() {
        let missing: Vec<String> = entry
            .needs()
            .into_iter()
            .filter(|v| getenv(v).is_none_or(|value| value.is_empty()))
            .collect();
        if !missing.is_empty() {
            say(format!(
                "{}: skipped (needs {})",
                entry.name,
                missing.join(", ")
            ));
            failed.insert(i, ServerOutcome::Skipped(missing));
            continue;
        }
        say(format!("{}: listing…", entry.name));
        match entry.target(&getenv).and_then(|t| fetch(&entry.name, &t)) {
            Ok(catalog) => fetched.push((i, catalog)),
            Err(error) => {
                say(format!("{}: {error}", entry.name));
                failed.insert(i, ServerOutcome::Failed(error));
            }
        }
    }
    let linted = lint_all(&fetched, &entries);
    let mut audited: BTreeMap<usize, ServerOutcome> = BTreeMap::new();
    for ((i, first), (findings, tokens)) in fetched.into_iter().zip(linted) {
        let Some(entry) = entries.get(i) else {
            continue;
        };
        let Ok(target) = entry.target(&getenv) else {
            continue;
        };
        let counts = first
            .items
            .iter()
            .map(|(kind, items)| (*kind, items.len()))
            .collect();
        let mut drift = Vec::new();
        let mut compared = Vec::new();
        let pinned = pin(entry.source(), &first);
        let (suite, mut notes) = smoke_suite(entry, tools_of(&first));
        let smoke = match (&pinned, suite) {
            (Err(error), _) => Smoke::Failed(format!("cannot pin the first list: {error}")),
            (Ok(_), None) => Smoke::NotRun(if entry.smoke.is_some() {
                "none of the smoke tools is listed".into()
            } else {
                "no read-only tools (name some under smoke:)".into()
            }),
            (Ok(_), Some(text)) => {
                say(format!("{}: chaos smoke…", entry.name));
                match run_smoke(&text, &target) {
                    Ok(run) => {
                        if let Some(after) = &run.tools_after
                            && let (Ok(before), Ok(after)) =
                                (pin_tools(tools_of(&first)), pin_tools(after))
                        {
                            compared.push("after the smoke calls");
                            drift.extend(
                                compare(&before, &after)
                                    .lines
                                    .into_iter()
                                    .filter(|l| !l.starts_with('!'))
                                    .map(|l| format!("after the smoke calls: {l}")),
                            );
                        }
                        summarize(&run)
                    }
                    Err(error) => Smoke::Failed(error),
                }
            }
        };
        say(format!("{}: listing again…", entry.name));
        match (&pinned, fetch(&entry.name, &target)) {
            (Ok(pinned), Ok(second)) => match pin(entry.source(), &second) {
                Ok(again) => {
                    compared.push("on a fresh launch");
                    drift.extend(
                        compare(pinned, &again)
                            .lines
                            .into_iter()
                            .filter(|l| !l.starts_with('!'))
                            .map(|l| format!("on a fresh launch: {l}")),
                    );
                }
                Err(error) => notes.push(format!("cannot pin the second list: {error}")),
            },
            (_, Err(error)) => notes.push(format!("the second list failed: {error}")),
            (Err(_), Ok(_)) => {}
        }
        for note in &notes {
            say(format!("{}: {note}", entry.name));
        }
        audited.insert(
            i,
            ServerOutcome::Audited(Box::new(Audited {
                counts,
                tokens,
                findings,
                smoke,
                drift,
                compared,
                notes,
            })),
        );
    }
    entries
        .into_iter()
        .enumerate()
        .map(|(i, entry)| {
            let outcome = audited
                .remove(&i)
                .or_else(|| failed.remove(&i))
                .unwrap_or_else(|| ServerOutcome::Failed("not audited".into()));
            Row { entry, outcome }
        })
        .collect()
}

/// A Markdown table cell: no pipes or line breaks.
fn cell(text: &str) -> String {
    text.replace('|', "\\|").replace(['\r', '\n'], " ")
}

/// `mcp://server/tool/x#/p` → `tool/x#/p`.
fn short_location(location: &str) -> &str {
    location
        .strip_prefix("mcp://")
        .and_then(|rest| rest.split_once('/'))
        .map_or(location, |(_, path)| path)
}

fn severity(s: Severity) -> &'static str {
    match s {
        Severity::Error => "error",
        Severity::Warn => "warn",
        Severity::Info => "info",
    }
}

/// The row's table cells: tools, token tax, lint errors, lint warnings, chaos,
/// definitions, notes.
fn columns(row: &Row) -> [String; 7] {
    let dash = || "—".to_owned();
    let note = row.entry.note.clone().unwrap_or_default();
    match &row.outcome {
        ServerOutcome::Skipped(missing) => [
            dash(),
            dash(),
            dash(),
            dash(),
            dash(),
            dash(),
            format!(
                "skipped: needs {} (a person with credentials runs it){}",
                missing.join(", "),
                if note.is_empty() {
                    String::new()
                } else {
                    format!("; {note}")
                }
            ),
        ],
        ServerOutcome::Failed(error) => [
            dash(),
            dash(),
            dash(),
            dash(),
            dash(),
            dash(),
            format!(
                "failed: {error}{}",
                if note.is_empty() {
                    String::new()
                } else {
                    format!("; {note}")
                }
            ),
        ],
        ServerOutcome::Audited(a) => {
            let count = |s| a.findings.iter().filter(|f| f.severity == s).count();
            let chaos = match &a.smoke {
                Smoke::NotRun(_) => "not run".to_owned(),
                Smoke::Failed(_) => "failed".to_owned(),
                Smoke::Ran {
                    passed,
                    trials,
                    pass_hat_k,
                    ..
                } => format!("{pass_hat_k:.2} ({passed}/{trials})"),
            };
            let definitions = if a.compared.is_empty() {
                "not checked".to_owned()
            } else if a.drift.is_empty() {
                "stable".to_owned()
            } else {
                "**CHANGED**".to_owned()
            };
            [
                a.counts
                    .get(&ItemKind::Tool)
                    .copied()
                    .unwrap_or(0)
                    .to_string(),
                a.tokens.to_string(),
                count(Severity::Error).to_string(),
                count(Severity::Warn).to_string(),
                chaos,
                definitions,
                note,
            ]
        }
    }
}

const HEADERS: [&str; 8] = [
    "Server",
    "Tools",
    "Token tax",
    "Lint errors",
    "Lint warnings",
    "Chaos pass^5",
    "Definitions",
    "Notes",
];

fn intro(catalog_name: &str) -> String {
    format!(
        "Audited with aircurtain {} from `{catalog_name}`: lint with the token tax of \
         `tools/list` (heuristic token counts); a chaos smoke (n = {SMOKE_N}, k = {SMOKE_N}, \
         arguments fuzzed in half the trials, seed {SMOKE_SEED}, a health probe after each \
         call) that calls only the tools named under `smoke:`, else the read-only ones; and a \
         rug-pull check that pins the first list and compares it with `tools/list` after the \
         smoke calls and with a fresh launch.",
        env!("CARGO_PKG_VERSION")
    )
}

/// The details of one audited server, as Markdown list items.
fn details(a: &Audited) -> Vec<String> {
    let mut out = Vec::new();
    let errors: Vec<&LintFinding> = a
        .findings
        .iter()
        .filter(|f| f.severity == Severity::Error)
        .collect();
    let warnings: Vec<&LintFinding> = a
        .findings
        .iter()
        .filter(|f| f.severity == Severity::Warn)
        .collect();
    out.push(format!(
        "Lint: {} errors, {} warnings, {} tokens for `tools/list`.",
        errors.len(),
        warnings.len(),
        a.tokens
    ));
    for f in errors.iter().chain(warnings.iter().take(MAX_WARNINGS)) {
        out.push(format!(
            "  - `{}` {} `{}`: {}",
            f.rule,
            severity(f.severity),
            short_location(&f.location),
            f.message.replace(['\r', '\n'], " ")
        ));
    }
    if warnings.len() > MAX_WARNINGS {
        out.push(format!(
            "  - … and {} more warnings (run `aircurtain lint` for all).",
            warnings.len() - MAX_WARNINGS
        ));
    }
    match &a.smoke {
        Smoke::NotRun(reason) => out.push(format!("Chaos smoke: not run: {reason}.")),
        Smoke::Failed(error) => out.push(format!("Chaos smoke: failed: {error}.")),
        Smoke::Ran {
            cases,
            passed,
            trials,
            pass_hat_k,
            failures,
        } => {
            out.push(format!(
                "Chaos smoke: {cases} {} called, {passed}/{trials} trials passed, \
                 pass^{SMOKE_N} {pass_hat_k:.2}.",
                if *cases == 1 { "tool" } else { "tools" }
            ));
            for failure in failures {
                out.push(format!("  - {}", failure.replace(['\r', '\n'], " ")));
            }
        }
    }
    for note in &a.notes {
        out.push(format!("Note: {note}."));
    }
    if a.compared.is_empty() {
        out.push("Definitions: not checked.".into());
    } else if a.drift.is_empty() {
        out.push(format!(
            "Definitions: stable ({}).",
            a.compared.join(" and ")
        ));
    } else {
        out.push("Definitions: **changed** (a possible rug-pull):".into());
        for line in &a.drift {
            out.push(format!("  - {line}"));
        }
    }
    out
}

/// The report as Markdown.
pub fn markdown(rows: &[Row], catalog_name: &str) -> String {
    let mut out = String::from("# aircurtain audit\n\n");
    out.push_str(&intro(catalog_name));
    out.push_str("\n\n| ");
    out.push_str(&HEADERS.join(" | "));
    out.push_str(" |\n|");
    out.push_str(&"---|".repeat(HEADERS.len()));
    out.push('\n');
    for row in rows {
        let cols = columns(row);
        let _ = writeln!(
            out,
            "| {} | {} |",
            cell(&row.entry.name),
            cols.iter().map(|c| cell(c)).collect::<Vec<_>>().join(" | ")
        );
    }
    for row in rows {
        let ServerOutcome::Audited(a) = &row.outcome else {
            continue;
        };
        let _ = write!(out, "\n## {}\n\n", row.entry.name);
        let _ = writeln!(out, "- Launch: `{}`", row.entry.launch());
        for line in details(a) {
            if line.starts_with("  ") {
                let _ = writeln!(out, "{line}");
            } else {
                let _ = writeln!(out, "- {line}");
            }
        }
    }
    out
}

fn html_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Markdown `code` and `**bold**` spans of a detail line as HTML (the rest escaped).
fn html_inline(text: &str) -> String {
    let mut out = String::new();
    for (i, part) in text.split('`').enumerate() {
        if i % 2 == 1 {
            let _ = write!(out, "<code>{}</code>", html_escape(part));
        } else {
            for (j, bold) in html_escape(part).split("**").enumerate() {
                if j % 2 == 1 {
                    let _ = write!(out, "<strong>{bold}</strong>");
                } else {
                    out.push_str(bold);
                }
            }
        }
    }
    out
}

/// The report as a standalone HTML page.
pub fn html(rows: &[Row], catalog_name: &str) -> String {
    let mut out = String::from(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
         <title>aircurtain audit</title>\n<style>body{font-family:system-ui,sans-serif;\
         margin:2rem;max-width:72rem}table{border-collapse:collapse}td,th{border:1px solid \
         #ccc;padding:.3rem .6rem;text-align:left;vertical-align:top}code{font-size:.9em}\
         </style></head>\n<body>\n<h1>aircurtain audit</h1>\n",
    );
    let _ = writeln!(out, "<p>{}</p>", html_inline(&intro(catalog_name)));
    out.push_str("<table>\n<tr>");
    for header in HEADERS {
        let _ = write!(out, "<th>{}</th>", html_escape(header));
    }
    out.push_str("</tr>\n");
    for row in rows {
        let _ = write!(out, "<tr><td>{}</td>", html_escape(&row.entry.name));
        for col in columns(row) {
            let _ = write!(out, "<td>{}</td>", html_inline(&col));
        }
        out.push_str("</tr>\n");
    }
    out.push_str("</table>\n");
    for row in rows {
        let ServerOutcome::Audited(a) = &row.outcome else {
            continue;
        };
        let _ = writeln!(out, "<h2>{}</h2>\n<ul>", html_escape(&row.entry.name));
        let _ = writeln!(
            out,
            "<li>Launch: <code>{}</code></li>",
            html_escape(&row.entry.launch())
        );
        let mut nested = false;
        for line in details(a) {
            if let Some(item) = line.strip_prefix("  - ") {
                if !nested {
                    out.push_str("<ul>\n");
                    nested = true;
                }
                let _ = writeln!(out, "<li>{}</li>", html_inline(item));
            } else {
                if nested {
                    out.push_str("</ul>\n");
                    nested = false;
                }
                let _ = writeln!(out, "<li>{}</li>", html_inline(&line));
            }
        }
        if nested {
            out.push_str("</ul>\n");
        }
        out.push_str("</ul>\n");
    }
    out.push_str("</body></html>\n");
    out
}

/// `audit`.
pub fn run(args: &AuditArgs) -> Outcome {
    let catalog = match load(&args.catalog) {
        Ok(catalog) => catalog,
        Err(error) => {
            say(error);
            return ExitCode::UsageOrConfig.into();
        }
    };
    let catalog_name = args.catalog.file_name().map_or_else(
        || args.catalog.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    let rows = audit(catalog, |k| std::env::var(k).ok());
    let text = match args.format {
        AuditFormat::Markdown => markdown(&rows, &catalog_name),
        AuditFormat::Html => html(&rows, &catalog_name),
    };
    let written = match &args.out {
        Some(path) => std::fs::write(path, &text),
        None => {
            let mut out = output::out();
            out.write_all(text.as_bytes()).and_then(|()| out.flush())
        }
    };
    if let Err(error) = written {
        say(format!("cannot write the report: {error}"));
        return ExitCode::Internal.into();
    }
    let count = |f: fn(&ServerOutcome) -> bool| rows.iter().filter(|r| f(&r.outcome)).count();
    let changed: Vec<&str> = rows
        .iter()
        .filter(|r| matches!(&r.outcome, ServerOutcome::Audited(a) if !a.drift.is_empty()))
        .map(|r| r.entry.name.as_str())
        .collect();
    say(format!(
        "audit: {} audited, {} skipped, {} failed{}",
        count(|o| matches!(o, ServerOutcome::Audited(_))),
        count(|o| matches!(o, ServerOutcome::Skipped(_))),
        count(|o| matches!(o, ServerOutcome::Failed(_))),
        if let Some(out) = &args.out {
            format!("; wrote {}", out.display())
        } else {
            String::new()
        }
    ));
    if changed.is_empty() {
        ExitCode::Ok.into()
    } else {
        say(format!("definitions changed: {}", changed.join(", ")));
        ExitCode::GateOrLockFailure.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_references_from_the_environment() {
        let env = |name: &str| match name {
            "DB" => Some("postgres://u:p@h/db".to_owned()),
            "EMPTY" => Some(String::new()),
            _ => None,
        };
        assert_eq!(references("a ${DB} b ${X}"), ["DB", "X"]);
        assert_eq!(
            expand("--url=${DB}", &env).unwrap(),
            "--url=postgres://u:p@h/db"
        );
        assert_eq!(expand("plain", &env).unwrap(), "plain");
        assert_eq!(expand("${EMPTY}", &env).unwrap_err(), "EMPTY");
        assert_eq!(expand("${NOPE}", &env).unwrap_err(), "NOPE");
        let entry: Entry = serde_saphyr::from_str(
            "{ name: pg, command: [npx, server, '${DB}'], env: { K: '${KEY}' }, requires: [TOKEN] }",
        )
        .unwrap();
        assert_eq!(entry.needs(), ["TOKEN", "DB", "KEY"]);
        // The report shows the command as written, never the expanded secret.
        assert_eq!(entry.launch(), "npx server ${DB}");
        let with_key = |name: &str| env(name).or_else(|| (name == "KEY").then(|| "k".into()));
        let Target::Command { argv, env } = entry.target(&with_key).unwrap() else {
            panic!("a command")
        };
        assert_eq!(argv, ["npx", "server", "postgres://u:p@h/db"]);
        assert_eq!(env, [("K".to_owned(), "k".to_owned())]);
    }

    #[test]
    fn example_top20_catalog_loads() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/audit/servers.yaml");
        let catalog = load(&path).unwrap();
        assert_eq!(catalog.servers.len(), 20);
        let credential_free = catalog
            .servers
            .iter()
            .filter(|e| e.needs().is_empty())
            .count();
        assert!(credential_free >= 5, "{credential_free}");
    }
}
