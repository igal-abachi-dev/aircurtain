//! `install` / `uninstall` (plan §14, §14.1 "Safe writes", §18): rewrite a host's MCP
//! entries in place, with a backup, an atomic compare-and-swap write and a report.

use std::{
    io::Write as _,
    path::{Path, PathBuf},
};

use crate::{
    cli::{HostId, InstallArgs, Scope, UninstallArgs},
    exit::{ExitCode, Outcome},
    hosts::{
        self, ConfigFile, HostAdapter, HostEnv, HostError,
        entry::{EntryKind, WrapOpts},
        splice::{self, Action, LocatedEntry},
    },
    logging::say,
    output,
};

/// What the command does to each entry.
#[derive(Clone, Debug)]
pub enum Mode {
    /// Wrap stdio entries.
    Install {
        /// The aircurtain command and options.
        opts: WrapOpts,
        /// Only these names (empty: all).
        only: Vec<String>,
        /// `--remote`.
        remote: bool,
    },
    /// Unwrap every wrapped entry.
    Uninstall,
}

/// One report line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// The entry name.
    pub entry: String,
    /// `wrapped`, `bridged`, `unwrapped`, `skipped`, `already wrapped`, `not wrapped`.
    pub action: &'static str,
    /// Why (for skips).
    pub reason: String,
}

fn row(entry: &str, action: &'static str, reason: impl Into<String>) -> Row {
    Row {
        entry: entry.to_owned(),
        action,
        reason: reason.into(),
    }
}

/// Why a remote entry isn't bridged (`None`: it will be).
pub fn remote_reason(located: &LocatedEntry, remote: bool) -> Option<String> {
    if !matches!(located.entry.kind, EntryKind::Remote { .. }) {
        return None;
    }
    if !remote {
        return Some("remote entry (pass --remote to bridge it through aircurtain)".into());
    }
    splice::bridgeable(located).err().map(str::to_owned)
}

/// How a bridged remote entry authenticates, for the report.
fn bridge_note(kind: &EntryKind) -> &'static str {
    match kind {
        EntryKind::Remote {
            headers: Some(h), ..
        } if !h.is_empty() => "static headers",
        _ => {
            "OAuth when the server asks: run `aircurtain auth login <url>` once, or sign in when the host starts it"
        }
    }
}

/// The edits to apply: each entry and what to do to it.
pub type Edits = Vec<(LocatedEntry, Action)>;

/// The report rows and edits for `text`.
pub fn plan(
    adapter: &dyn HostAdapter,
    file: &ConfigFile,
    text: &str,
    mode: &Mode,
) -> Result<(Vec<Row>, Edits), HostError> {
    let mut rows = Vec::new();
    let mut edits = Vec::new();
    for located in adapter.read_entries(file, text)? {
        let name = located.entry.name.clone();
        match mode {
            Mode::Install { opts, only, remote } => {
                if !only.is_empty() && !only.contains(&name) {
                    continue;
                }
                if let EntryKind::Remote { .. } = located.entry.kind {
                    match remote_reason(&located, *remote) {
                        Some(reason) => rows.push(row(&name, "skipped", reason)),
                        None => {
                            rows.push(row(&name, "bridged", bridge_note(&located.entry.kind)));
                            edits.push((located, Action::Bridge(opts.clone())));
                        }
                    }
                } else if let Some(problem) = &located.problem {
                    rows.push(row(&name, "skipped", problem.clone()));
                } else if located.is_wrapped() {
                    rows.push(row(&name, "already wrapped", ""));
                } else {
                    rows.push(row(&name, "wrapped", ""));
                    edits.push((located, Action::Wrap(opts.clone())));
                }
            }
            Mode::Uninstall => {
                if located.is_wrapped() && located.problem.is_none() {
                    rows.push(row(&name, "unwrapped", ""));
                    edits.push((located, Action::Unwrap));
                } else {
                    rows.push(row(&name, "not wrapped", ""));
                }
            }
        }
    }
    Ok((rows, edits))
}

/// The new text for `text`.
pub fn rewrite(
    adapter: &dyn HostAdapter,
    file: &ConfigFile,
    text: &str,
    mode: &Mode,
) -> Result<String, HostError> {
    let (_, edits) = plan(adapter, file, text, mode)?;
    let new = adapter.apply(file, text, &edits)?;
    // The result must still parse to the same set of entries.
    let reread = adapter.read_entries(file, &new)?;
    if reread.len() != adapter.read_entries(file, text)?.len() {
        return Err(HostError::Parse("the edited file lost entries".into()));
    }
    Ok(new)
}

/// A unified diff.
pub fn diff(path: &Path, old: &str, new: &str) -> String {
    let name = path.display().to_string();
    similar::TextDiff::from_lines(old, new)
        .unified_diff()
        .context_radius(2)
        .header(&name, &name)
        .to_string()
}

/// Whether the binary sits in npx's temporary cache (hosts would lose it).
pub fn in_npx_cache(binary: &Path) -> bool {
    let text = binary.display().to_string().replace('\\', "/");
    text.contains("/_npx/")
}

/// The aircurtain binary to put in host configs.
pub fn binary_abs() -> PathBuf {
    std::env::current_exe()
        .map(|exe| ac_engine::fsutil::canonical(&exe))
        .unwrap_or_else(|_| PathBuf::from("aircurtain"))
}

/// The config files to edit.
fn files(
    adapter: &dyn HostAdapter,
    env: &HostEnv,
    scope: Option<Scope>,
    config: Option<&Path>,
) -> Vec<ConfigFile> {
    if let Some(config) = config {
        return vec![adapter.custom(config, env)];
    }
    let existing = |scope| {
        adapter
            .locate(scope, env)
            .into_iter()
            .filter(|f| f.path.is_file())
            .collect::<Vec<_>>()
    };
    match scope {
        Some(scope) => existing(scope),
        None => {
            let project = existing(Scope::Project);
            if project.is_empty() {
                existing(Scope::User)
            } else {
                project
            }
        }
    }
}

struct Request<'a> {
    host: HostId,
    scope: Option<Scope>,
    config: Option<&'a Path>,
    workspace: Option<&'a Path>,
    dry_run: bool,
    mode: Mode,
}

fn run(request: &Request<'_>) -> Outcome {
    let adapter = hosts::adapter(request.host);
    let env = HostEnv::from_env(request.workspace);
    let files = files(adapter.as_ref(), &env, request.scope, request.config);
    let host_name = hosts::display_name(request.host);
    if files.is_empty() {
        let looked: Vec<String> = [Scope::Project, Scope::User]
            .into_iter()
            .flat_map(|s| adapter.locate(s, &env))
            .map(|f| f.path.display().to_string())
            .collect();
        say(format!(
            "no {host_name} config found (looked in: {})",
            looked.join(", ")
        ));
        return ExitCode::UsageOrConfig.into();
    }
    let mut out = output::out();
    let mut failed = false;
    let mut changed = false;
    for file in &files {
        for warning in &file.warnings {
            say(format!("{}: {warning}", file.path.display()));
        }
        let text = match std::fs::read_to_string(&file.path) {
            Ok(text) => text,
            Err(error) => {
                say(format!("cannot read {}: {error}", file.path.display()));
                failed = true;
                continue;
            }
        };
        let (rows, new) =
            match plan(adapter.as_ref(), file, &text, &request.mode).and_then(|(rows, _)| {
                Ok((rows, rewrite(adapter.as_ref(), file, &text, &request.mode)?))
            }) {
                Ok(result) => result,
                Err(error) => {
                    say(format!("{}: {error}", file.path.display()));
                    failed = true;
                    continue;
                }
            };
        let readers: Vec<&str> = file.hosts.iter().map(|h| hosts::display_name(*h)).collect();
        let _ = writeln!(out, "{} ({})", file.path.display(), readers.join(" + "));
        let width = rows.iter().map(|r| r.entry.len()).max().unwrap_or(5).max(5);
        for r in &rows {
            let line = format!("  {:width$}  {:15}  {}", r.entry, r.action, r.reason);
            let _ = writeln!(out, "{}", line.trim_end());
        }
        if rows.is_empty() {
            let _ = writeln!(out, "  (no entries)");
        }
        if new == text {
            continue;
        }
        if request.dry_run {
            let _ = write!(out, "{}", diff(&file.path, &text, &new));
            continue;
        }
        match ac_engine::fsutil::backup(&file.path) {
            Ok(backup) => say(format!("backup: {}", backup.display())),
            Err(error) => {
                say(format!(
                    "cannot back up {}: {error}; not editing it",
                    file.path.display()
                ));
                failed = true;
                continue;
            }
        }
        let written = hosts::write_cas(
            &file.path,
            |current| rewrite(adapter.as_ref(), file, current, &request.mode),
            |_| {},
        );
        match written {
            Ok(_) => changed = true,
            Err(error) => {
                say(error.to_string());
                failed = true;
            }
        }
    }
    if request.dry_run {
        say("dry run: nothing was written");
    } else if changed {
        say(format!("restart {host_name} to apply the change"));
    }
    if failed {
        ExitCode::UsageOrConfig.into()
    } else {
        ExitCode::Ok.into()
    }
}

/// `install`.
pub fn install(args: &InstallArgs) -> Outcome {
    let binary = binary_abs();
    if in_npx_cache(&binary) {
        say(format!(
            "warning: {} is in npx's temporary cache and may disappear; install aircurtain permanently (winget, scoop, cargo install, or npm i -g) and run install again",
            binary.display()
        ));
    }
    let absolute = |p: &PathBuf| ac_engine::fsutil::canonical(p);
    // Hosts start servers in a directory of their own choosing (Claude Desktop: its
    // install folder), so the entry names the workspace its policy and lockfile live in:
    // --workspace, else the folder install runs from.
    let workspace = args
        .workspace
        .as_ref()
        .map(absolute)
        .or_else(|| std::env::current_dir().ok().map(|dir| absolute(&dir)));
    if !args.dry_run
        && let Some(dir) = &workspace
    {
        say(format!(
            "wrapped servers read mcp-policy.yaml and mcp.lock.json from {}",
            dir.display()
        ));
    }
    let mode = Mode::Install {
        opts: WrapOpts {
            binary_abs: binary,
            workspace,
            policy: args.policy.as_ref().map(absolute),
        },
        only: args.only.clone(),
        remote: args.remote,
    };
    run(&Request {
        host: args.host,
        scope: args.scope,
        config: args.config.as_deref(),
        workspace: args.workspace.as_deref(),
        dry_run: args.dry_run,
        mode,
    })
}

/// `uninstall`.
pub fn uninstall(args: &UninstallArgs) -> Outcome {
    run(&Request {
        host: args.host,
        scope: args.scope,
        config: args.config.as_deref(),
        workspace: args.workspace.as_deref(),
        dry_run: args.dry_run,
        mode: Mode::Uninstall,
    })
}
