//! `policy` (plan §9.3, §11.4, §14): check, explain and scaffold `mcp-policy.yaml`.
//!
//! `policy check` loads and compiles the policy (errors as `file:line:col`, exit 2), then
//! runs the AC-P rules:
//! - **AC-P001** a server allows every tool with `"*"` (warn);
//! - **AC-P002** a server named in a host config or a recent session has no entry, so
//!   all its tools are hidden (warn);
//! - **AC-P003** `mode: monitor` is committed (warn; an error with `--ci`).
//!
//! Exit 0 when nothing is an error, 1 when something is, 2 when the policy doesn't load.

use std::{
    collections::BTreeSet,
    io::Write as _,
    path::{Path, PathBuf},
};

use ac_engine::{
    PolicyMode,
    policy::{Diagnostic, PolicyLoader},
};
use serde_json::{Value, json};

use crate::{
    cli::{CheckFormat, GlobalArgs, PolicyFile},
    exit::{ExitCode, Outcome},
    hosts::HostEnv,
    logging::say,
    output, paths,
    policy_locator::{LocateArgs, ModeChoice, locate, parse_ctx},
};

/// How bad a check result is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// Fails the check.
    Error,
    /// Reported only.
    Warning,
}

/// One check result.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Report {
    /// How bad.
    pub level: Level,
    /// `AC-P00x`, or `load` for a load error.
    pub rule: String,
    /// The file.
    pub file: String,
    /// One-based line (0 when unknown).
    pub line: u64,
    /// One-based column (0 when unknown).
    pub column: u64,
    /// The message.
    pub message: String,
}

impl Report {
    fn new(level: Level, rule: &str, at: &Diagnostic) -> Self {
        Self {
            level,
            rule: rule.to_owned(),
            file: at.file.clone(),
            line: at.line,
            column: at.column,
            message: at.message.clone(),
        }
    }
}

impl std::fmt::Display for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let level = match self.level {
            Level::Error => "error",
            Level::Warning => "warning",
        };
        if self.line > 0 {
            write!(f, "{}:{}:{}: ", self.file, self.line, self.column)?;
        } else {
            write!(f, "{}: ", self.file)?;
        }
        write!(f, "{level}[{}]: {}", self.rule, self.message)
    }
}

/// The policy file the `policy` subcommands work on, or a usage error.
pub fn policy_path(file: &PolicyFile) -> Result<PathBuf, String> {
    let cwd = std::env::current_dir().map_err(|e| format!("cannot read the current dir: {e}"))?;
    let args = LocateArgs {
        policy: file.policy.as_deref(),
        no_policy: false,
        workspace: file.workspace.as_deref(),
        locked: false,
    };
    match locate(&args, |name| std::env::var_os(name), &cwd) {
        Ok(ModeChoice::Policy(path)) => Ok(path),
        Ok(ModeChoice::Dev) => Err(
            "no policy file found (--policy, $AIRCURTAIN_POLICY or ./mcp-policy.yaml)".to_owned(),
        ),
        Err(error) => Err(error.to_string()),
    }
}

/// The loader for `path`.
pub fn loader(file: &PolicyFile, path: &Path) -> Result<PolicyLoader, String> {
    let workspace = match &file.workspace {
        Some(dir) => dir.clone(),
        None => path
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf),
    };
    Ok(PolicyLoader {
        path: path.to_path_buf(),
        workspace,
        ctx_overrides: parse_ctx(&file.ctx).map_err(|e| e.to_string())?,
        locked: false,
    })
}

/// The AC-P rules over a policy that loads. `known` are the server names seen in host
/// configs and recent sessions.
pub fn rules(path: &Path, mode: PolicyMode, ci: bool, known: &BTreeSet<String>) -> Vec<Report> {
    ac_engine::policy::rules::check(path, mode, ci, known)
        .into_iter()
        .map(|hit| {
            let level = if hit.error {
                Level::Error
            } else {
                Level::Warning
            };
            Report::new(level, hit.rule, &hit.at)
        })
        .collect()
}

/// Server names from host configs and the last sessions in the trace database.
pub fn known_servers(global: &GlobalArgs) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = crate::commands::doctor::host_entries(&HostEnv::from_env(None))
        .into_iter()
        .map(|(_, _, located)| located.entry.name)
        .collect();
    let db = paths::db_path(global.db.as_deref());
    if db.is_file()
        && let Ok(store) = ac_store::Store::open(&db)
        && let Ok(sessions) = store.sessions(&ac_store::SessionQuery {
            live_only: false,
            limit: Some(50),
        })
    {
        out.extend(sessions.into_iter().filter_map(|s| s.name));
    }
    out
}

fn emit(format: CheckFormat, reports: &[Report]) {
    let mut out = output::out();
    match format {
        CheckFormat::Text => {
            for report in reports {
                let _ = writeln!(out, "{report}");
            }
            let errors = reports.iter().filter(|r| r.level == Level::Error).count();
            let warnings = reports.len() - errors;
            let _ = writeln!(out, "{errors} error(s), {warnings} warning(s)");
        }
        CheckFormat::Json => {
            let errors = reports.iter().filter(|r| r.level == Level::Error).count();
            let body = json!({
                "errors": errors,
                "warnings": reports.len() - errors,
                "diagnostics": reports,
            });
            let _ = writeln!(out, "{body:#}");
        }
    }
}

/// Runs `policy check`.
pub fn check(global: &GlobalArgs, file: &PolicyFile, ci: bool, format: CheckFormat) -> Outcome {
    check_with(file, ci, format, &known_servers(global))
}

/// `policy check` with the known servers given (tests).
pub fn check_with(
    file: &PolicyFile,
    ci: bool,
    format: CheckFormat,
    known: &BTreeSet<String>,
) -> Outcome {
    let path = match policy_path(file) {
        Ok(path) => path,
        Err(message) => {
            say(format!("policy check: {message}"));
            return ExitCode::UsageOrConfig.into();
        }
    };
    let loader = match loader(file, &path) {
        Ok(loader) => loader,
        Err(message) => {
            say(format!("policy check: {message}"));
            return ExitCode::UsageOrConfig.into();
        }
    };
    let policy = match loader.load() {
        Ok(policy) => policy,
        Err(error) => {
            let reports: Vec<Report> = error
                .0
                .iter()
                .map(|d| Report::new(Level::Error, d.rule.as_deref().unwrap_or("load"), d))
                .collect();
            emit(format, &reports);
            return ExitCode::UsageOrConfig.into();
        }
    };
    let reports = rules(&path, policy.mode, ci, known);
    emit(format, &reports);
    if reports.iter().any(|r| r.level == Level::Error) {
        ExitCode::GateOrLockFailure.into()
    } else {
        ExitCode::Ok.into()
    }
}

/// The tool definitions of a catalog file: a JSON array of tools, a `tools/list` result
/// (`{"tools": […]}`), or a whole JSON-RPC response.
pub fn tools_from_file(path: &Path) -> Result<Vec<serde_json::Value>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let tools = value
        .as_array()
        .or_else(|| value.get("tools").and_then(serde_json::Value::as_array))
        .or_else(|| {
            value
                .get("result")
                .and_then(|r| r.get("tools"))
                .and_then(serde_json::Value::as_array)
        })
        .ok_or_else(|| format!("{}: no tools array", path.display()))?;
    Ok(tools.clone())
}

/// The latest recorded tool definitions of `server` in the trace database.
pub fn tools_from_db(global: &GlobalArgs, server: &str) -> Result<Vec<serde_json::Value>, String> {
    let db = paths::db_path(global.db.as_deref());
    if !db.is_file() {
        return Err(format!(
            "no trace database at {} (pass --catalog FILE)",
            db.display()
        ));
    }
    let store = ac_store::Store::open(&db).map_err(|e| e.to_string())?;
    let rows = store
        .latest_snapshots(Some(server))
        .map_err(|e| e.to_string())?;
    let tools: Vec<serde_json::Value> = rows
        .into_iter()
        .filter(|r| r.kind == "tool")
        .filter_map(|r| serde_json::from_str(&r.canonical).ok())
        .collect();
    if tools.is_empty() {
        return Err(format!(
            "no recorded tools for server '{server}' (run it through aircurtain once, or pass --catalog FILE)"
        ));
    }
    Ok(tools)
}

/// The explain trace as text.
pub fn render_explanation(
    explanation: &ac_engine::policy::explain::Explanation,
    server: &str,
    tool: &str,
) -> String {
    use ac_engine::policy::explain::Final;
    use std::fmt::Write as _;

    let mut out = String::new();
    let _ = writeln!(out, "tools/call {server}.{tool}");
    for step in &explanation.steps {
        let stage = match step.stage {
            ac_engine::Stage::FloorPre | ac_engine::Stage::FloorPost => "floor",
            ac_engine::Stage::Policy => "policy",
            ac_engine::Stage::Callout => "callout",
        };
        let _ = write!(
            out,
            "  {stage:<7} {:<22} {:<8}",
            step.interceptor, step.verdict
        );
        if let Some(rule) = &step.rule {
            let _ = write!(out, " [{rule}]");
        }
        if let Some(message) = &step.message {
            let _ = write!(out, " {message}");
        }
        out.push('\n');
    }
    match &explanation.final_ {
        Final::Forwarded { request } => {
            let _ = writeln!(out, "result: forwarded to the server");
            let arguments = request
                .pointer("/params/arguments")
                .cloned()
                .unwrap_or(Value::Null);
            let _ = writeln!(out, "  arguments: {arguments}");
        }
        Final::Answered { reply } => {
            let message = reply
                .pointer("/error/message")
                .and_then(Value::as_str)
                .or_else(|| {
                    reply
                        .pointer("/result/content/0/text")
                        .and_then(Value::as_str)
                })
                .unwrap_or_default();
            let _ = writeln!(out, "result: denied: {message}");
        }
        Final::Dropped => {
            let _ = writeln!(out, "result: dropped");
        }
        Final::Held => {
            let _ = writeln!(out, "result: held for approval");
        }
    }
    if !explanation.findings.is_empty() {
        let _ = writeln!(out, "findings:");
        for f in &explanation.findings {
            let _ = writeln!(
                out,
                "  {} {} {:?} ({:?}): {}",
                f.layer.as_str(),
                f.rule,
                f.severity,
                f.action,
                f.message
            );
        }
    }
    out
}

/// Runs `policy explain`.
pub fn explain(
    global: &GlobalArgs,
    file: &PolicyFile,
    server: &str,
    tool: &str,
    args: Option<&str>,
    catalog: Option<&Path>,
    as_json: bool,
) -> Outcome {
    let fail = |message: String| -> Outcome {
        say(format!("policy explain: {message}"));
        ExitCode::UsageOrConfig.into()
    };
    let path = match policy_path(file) {
        Ok(path) => path,
        Err(message) => return fail(message),
    };
    let policy = match loader(file, &path).and_then(|l| l.load().map_err(|e| e.to_string())) {
        Ok(policy) => std::sync::Arc::new(policy),
        Err(message) => return fail(message),
    };
    let args: serde_json::Value = match args {
        None => json!({}),
        Some(text) => match serde_json::from_str(text) {
            Ok(v) => v,
            Err(e) => return fail(format!("--args is not JSON: {e}")),
        },
    };
    let tools = match catalog {
        Some(file) => tools_from_file(file),
        None => tools_from_db(global, server),
    };
    let tools = match tools {
        Ok(tools) => tools,
        Err(message) => return fail(message),
    };
    let explanation = ac_engine::policy::explain::explain(policy, &tools, server, tool, &args);
    let mut out = output::out();
    if as_json {
        let _ = writeln!(
            out,
            "{:#}",
            serde_json::to_value(&explanation).unwrap_or_default()
        );
    } else {
        let _ = write!(out, "{}", render_explanation(&explanation, server, tool));
    }
    ExitCode::Ok.into()
}

/// The body of a `servers.<name>` block listing every tool explicitly, each under a
/// comment with the first line of its description (invisible characters revealed).
pub fn scaffold_block(tools: &[serde_json::Value]) -> String {
    use ac_api::policy_writer::scalar;
    use std::fmt::Write as _;

    let mut named: Vec<(&str, &serde_json::Value)> = tools
        .iter()
        .filter_map(|t| Some((t.get("name")?.as_str()?, t)))
        .collect();
    named.sort_by(|a, b| a.0.cmp(b.0));
    named.dedup_by(|a, b| a.0 == b.0);
    let mut out = String::from("tools:\n");
    for (name, tool) in named {
        let first = tool
            .get("description")
            .and_then(serde_json::Value::as_str)
            .and_then(|d| d.lines().map(str::trim).find(|l| !l.is_empty()))
            .map(ac_engine::unicode::reveal);
        if let Some(first) = first {
            let mut line: String = first.chars().take(100).collect();
            if first.chars().count() > 100 {
                line.push('…');
            }
            let _ = writeln!(out, "  # {line}");
        }
        let _ = writeln!(
            out,
            "  {}: {{ allow: true }}",
            scalar(&ac_engine::unicode::reveal(name))
        );
    }
    out
}

/// Runs `policy scaffold`.
pub fn scaffold(
    global: &GlobalArgs,
    file: &PolicyFile,
    server: &str,
    catalog: Option<&Path>,
    print: bool,
    yes: bool,
) -> Outcome {
    use ac_api::policy_writer::{PolicyOp, Preview, apply, preview, scalar};

    let fail = |message: String| -> Outcome {
        say(format!("policy scaffold: {message}"));
        ExitCode::UsageOrConfig.into()
    };
    let tools = match catalog {
        Some(file) => tools_from_file(file),
        None => tools_from_db(global, server),
    };
    let tools = match tools {
        Ok(tools) => tools,
        Err(message) => return fail(message),
    };
    let block = scaffold_block(&tools);
    let mut out = output::out();
    if print {
        let body: String = block.lines().map(|l| format!("    {l}\n")).collect();
        let _ = write!(out, "servers:\n  {}:\n{body}", scalar(server));
        return ExitCode::Ok.into();
    }
    let path = match policy_path(file) {
        Ok(path) => path,
        Err(message) => return fail(format!("{message}; use --print to see the block")),
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) => return fail(format!("{}: {e}", path.display())),
    };
    let ops = vec![PolicyOp::AddServer {
        server: server.to_owned(),
        block_yaml: block,
    }];
    let (diff, base_sha) = match preview(&text, &ops) {
        Ok(Preview::Patch { diff, base_sha, .. }) => (diff, base_sha),
        Ok(Preview::Snippet { yaml, reason, .. }) => {
            say(format!(
                "policy scaffold: can't edit {} safely ({reason}); paste this instead:",
                path.display()
            ));
            let _ = write!(out, "{yaml}");
            return ExitCode::GateOrLockFailure.into();
        }
        Err(e) => return fail(e.to_string()),
    };
    let _ = write!(out, "{diff}");
    if !yes {
        say(format!(
            "policy scaffold: preview only; run again with --yes to write {}",
            path.display()
        ));
        return ExitCode::Ok.into();
    }
    match apply(&path, &ops, &base_sha) {
        Ok(applied) => {
            say(format!(
                "policy scaffold: wrote {} (backup: {})",
                path.display(),
                applied.backup.display()
            ));
            ExitCode::Ok.into()
        }
        Err(e) => fail(e.to_string()),
    }
}
