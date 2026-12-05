//! `lint` (plan §11.4, §11.6, §14): the schema, bloat and security linter.
//!
//! Catalogs come from a live one-shot fetch (`--server S -- COMMAND`, `--url`,
//! `--from-config`), a catalog file (`--catalog`), or the latest definitions in the
//! trace database (the default). The AC-P rules run against `--policy` (default
//! `./mcp-policy.yaml` when present).
//!
//! Exit 0 without `error` findings, 1 with any, 2 on bad usage or an unreadable source.

use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
};

use ac_bench::{
    lint::{LintCtx, LintReport, Linter, PolicyInput, Severity, source},
    report::{sarif::SarifReporter, text::TextReporter},
    tokens::{AnthropicCountTokens, Counted, Heuristic, TokenEstimator},
};
use ac_engine::{
    PolicyMode,
    catalog::{ItemKind, UpstreamCatalog},
    policy::PolicyLoader,
};
use ac_proxy::process::CommandSpec;
use serde_json::Value;

use crate::{
    cli::{GlobalArgs, LintArgs, LintFormat, TokenMode},
    commands::{lock, runtime},
    exit::{ExitCode, Outcome},
    logging::say,
    oneshot::{Target, fetch_catalog},
    output, paths,
    policy_locator::{LocateArgs, ModeChoice, locate},
};

/// One server to lint.
struct Subject {
    name: String,
    catalog: UpstreamCatalog,
    source: Option<CommandSpec>,
}

fn usage(message: impl AsRef<str>) -> Outcome {
    say(message);
    ExitCode::UsageOrConfig.into()
}

fn spec_of(target: &Target) -> Option<CommandSpec> {
    match target {
        Target::Command { argv, env } => {
            let (program, args) = argv.split_first()?;
            Some(CommandSpec {
                program: program.clone(),
                args: args.to_vec(),
                env: env.clone(),
                cwd: None,
            })
        }
        Target::Url(_) => None,
    }
}

/// Fetches each `(name, target)` live.
fn fetch(targets: Vec<(String, Target)>) -> Result<Vec<Subject>, String> {
    let rt = runtime(false).map_err(|_| "cannot start the async runtime".to_owned())?;
    let result = rt.block_on(async {
        let mut out = Vec::new();
        for (name, target) in targets {
            say(format!("fetching {name}…"));
            let fetched = fetch_catalog(&name, &target)
                .await
                .map_err(|e| format!("{name}: {e}"))?;
            let lists: Vec<(ItemKind, &[Value])> = fetched
                .items
                .iter()
                .map(|(kind, items)| (*kind, items.as_slice()))
                .collect();
            out.push(Subject {
                catalog: source::from_lists(lists),
                source: spec_of(&target),
                name,
            });
        }
        Ok(out)
    });
    rt.shutdown_background();
    result
}

/// The latest definitions per server in the trace database.
fn from_db(db: &Path, only: Option<&str>) -> Result<Vec<Subject>, String> {
    if !db.is_file() {
        return Err(format!(
            "no trace database at {}; lint a server with `--server NAME -- COMMAND`, `--url` or `--catalog`",
            db.display()
        ));
    }
    let store = ac_store::Store::open(db).map_err(|e| e.to_string())?;
    let rows = store.latest_snapshots(only).map_err(|e| e.to_string())?;
    let mut lists: BTreeMap<String, BTreeMap<ItemKind, Vec<Value>>> = BTreeMap::new();
    for row in rows {
        let kind = match row.kind.as_str() {
            "tool" => ItemKind::Tool,
            "prompt" => ItemKind::Prompt,
            "resource" => ItemKind::Resource,
            "resource_template" => ItemKind::ResourceTemplate,
            _ => continue,
        };
        if let Ok(item) = serde_json::from_str::<Value>(&row.canonical) {
            lists
                .entry(row.server)
                .or_default()
                .entry(kind)
                .or_default()
                .push(item);
        }
    }
    if lists.is_empty() {
        return Err(match only {
            Some(name) => format!("the trace database has no catalog for {name}"),
            None => "the trace database has no catalogs yet".to_owned(),
        });
    }
    Ok(lists
        .into_iter()
        .map(|(name, kinds)| Subject {
            catalog: source::from_lists(kinds.iter().map(|(k, v)| (*k, v.as_slice()))),
            source: None,
            name,
        })
        .collect())
}

/// The servers the arguments name.
fn subjects(global: &GlobalArgs, args: &LintArgs) -> Result<Vec<Subject>, String> {
    if let Some(path) = &args.catalog {
        let name = args.server.clone().unwrap_or_else(|| {
            path.file_stem()
                .map_or_else(|| "server".to_owned(), |s| s.to_string_lossy().into_owned())
        });
        return Ok(vec![Subject {
            catalog: source::from_file(path)?,
            source: None,
            name,
        }]);
    }
    if let Some(program) = args.command.first() {
        let name = args
            .server
            .clone()
            .unwrap_or_else(|| lock::program_stem(program));
        let target = Target::Command {
            argv: args.command.clone(),
            env: Vec::new(),
        };
        return fetch(vec![(name, target)]);
    }
    if let Some(url) = &args.url {
        let name = args.server.clone().unwrap_or_else(|| lock::url_host(url));
        return fetch(vec![(name, Target::Url(url.clone()))]);
    }
    if let Some(path) = &args.from_config {
        let mut fetches = lock::from_config(path)?;
        if let Some(only) = &args.server {
            fetches.retain(|(name, ..)| name == only);
        }
        if fetches.is_empty() {
            return Err(format!("{}: no stdio servers to lint", path.display()));
        }
        return fetch(
            fetches
                .into_iter()
                .map(|(name, _, target)| (name, target))
                .collect(),
        );
    }
    from_db(
        &paths::db_path(global.db.as_deref()),
        args.server.as_deref(),
    )
}

/// The policy file and its mode, when there is one.
fn policy(args: &LintArgs) -> Result<Option<(PathBuf, PolicyMode)>, String> {
    let cwd = std::env::current_dir().map_err(|e| format!("cannot read the current dir: {e}"))?;
    let locate_args = LocateArgs {
        policy: args.policy.as_deref(),
        no_policy: false,
        workspace: None,
        locked: false,
    };
    let path = match locate(&locate_args, |name| std::env::var_os(name), &cwd) {
        Ok(ModeChoice::Policy(path)) => path,
        Ok(ModeChoice::Dev) => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    let loader = PolicyLoader {
        workspace: path
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf),
        path: path.clone(),
        ctx_overrides: Default::default(),
        locked: false,
    };
    let compiled = loader.load().map_err(|e| e.to_string())?;
    Ok(Some((path, compiled.mode)))
}

/// Anthropic token counts for every tool of every subject.
fn anthropic_counts(args: &LintArgs, subjects: &[Subject]) -> Result<Counted, String> {
    let counter = AnthropicCountTokens::from_env(
        |name| std::env::var(name).ok(),
        std::env::var("ANTHROPIC_BASE_URL").ok().as_deref(),
        &args.tokens_model,
    )
    .map_err(|e| e.to_string())?;
    let rt = runtime(false).map_err(|_| "cannot start the async runtime".to_owned())?;
    let tools: Vec<&Value> = subjects
        .iter()
        .flat_map(|s| s.catalog.items(ItemKind::Tool).map(|t| &t.definition))
        .collect();
    let result = rt
        .block_on(counter.per_tool(&tools))
        .map_err(|e| e.to_string());
    rt.shutdown_background();
    result
}

/// Lints every subject.
fn lint(
    subjects: &[Subject],
    policy: Option<(&Path, PolicyMode)>,
    tokens: &dyn TokenEstimator,
    ci: bool,
) -> LintReport {
    let linter = Linter::standard();
    let all_tools: Vec<(String, String)> = subjects
        .iter()
        .flat_map(|s| {
            s.catalog
                .items(ItemKind::Tool)
                .map(|t| (s.name.clone(), t.key.clone()))
        })
        .collect();
    let mut report = LintReport {
        rules: linter
            .rules()
            .into_iter()
            .map(|(id, text, _)| (id.to_owned(), text.to_owned()))
            .collect(),
        ..LintReport::default()
    };
    for subject in subjects {
        let others: Vec<(String, String)> = all_tools
            .iter()
            .filter(|(server, _)| *server != subject.name)
            .cloned()
            .collect();
        let cx = LintCtx {
            server: &subject.name,
            catalog: &subject.catalog,
            policy: policy.map(|(path, mode)| PolicyInput { path, mode }),
            source: subject.source.as_ref(),
            tokens,
            ci,
            other_tools: &others,
        };
        report.findings.extend(linter.run(&cx));
        let tools: Vec<&Value> = subject
            .catalog
            .items(ItemKind::Tool)
            .map(|t| &t.definition)
            .collect();
        report
            .tool_tokens
            .push((subject.name.clone(), tokens.list_tokens(&tools)));
    }
    report
}

fn write(args: &LintArgs, report: &LintReport, artifact: Option<String>) -> std::io::Result<()> {
    let mut buffer = Vec::new();
    let to_terminal = args.out.is_none() && crate::output::is_terminal();
    match args.format {
        LintFormat::Text => TextReporter {
            color: to_terminal && std::env::var_os("NO_COLOR").is_none(),
        }
        .write_lint(report, &mut buffer)?,
        LintFormat::Json => {
            serde_json::to_writer_pretty(&mut buffer, report)?;
            buffer.push(b'\n');
        }
        LintFormat::Sarif => SarifReporter { artifact }.write_lint(report, &mut buffer)?,
    }
    match &args.out {
        Some(path) => std::fs::write(path, buffer),
        None => {
            let mut out = output::out();
            out.write_all(&buffer)?;
            out.flush()
        }
    }
}

/// `lint`.
pub fn run(global: &GlobalArgs, args: &LintArgs) -> Outcome {
    let policy = match policy(args) {
        Ok(policy) => policy,
        Err(error) => return usage(error),
    };
    let subjects = match subjects(global, args) {
        Ok(subjects) => subjects,
        Err(error) => return usage(error),
    };
    let counted;
    let tokens: &dyn TokenEstimator = match args.tokens {
        TokenMode::Heuristic => &Heuristic,
        TokenMode::Anthropic => match anthropic_counts(args, &subjects) {
            Ok(counts) => {
                counted = counts;
                &counted
            }
            Err(error) => return usage(error),
        },
    };
    let report = lint(
        &subjects,
        policy.as_ref().map(|(p, m)| (p.as_path(), *m)),
        tokens,
        args.ci,
    );
    let artifact = args
        .catalog
        .as_ref()
        .or(args.from_config.as_ref())
        .or(policy.as_ref().map(|(p, _)| p))
        .map(|p| p.display().to_string());
    if let Err(error) = write(args, &report, artifact) {
        say(format!("cannot write the report: {error}"));
        return ExitCode::Internal.into();
    }
    if report.count(Severity::Error) > 0 {
        ExitCode::GateOrLockFailure.into()
    } else {
        ExitCode::Ok.into()
    }
}
