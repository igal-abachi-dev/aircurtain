//! `doctor` (plan §14, §8.7): environment and host-config checks, one line each:
//! `OK | WARN | FAIL  <check>: <detail>`. Exit 1 when any check fails.

use std::{
    ffi::OsString,
    io::Write as _,
    path::{Path, PathBuf},
    time::Duration,
};

use ac_proxy::process::{CommandSpec, ProcessTree, ResolveError, ResolvedCommand, Via, resolve};
use tokio::io::AsyncReadExt as _;

use crate::{
    cli::{GlobalArgs, HostId, Scope},
    commands::{install::in_npx_cache, runtime},
    exit::{ExitCode, Outcome},
    hosts::{self, HostEnv, codex::TRUST_WARNING, entry, splice::LocatedEntry},
    output, paths,
};

/// A check's verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// Fine.
    Ok,
    /// Worth a look.
    Warn,
    /// Broken.
    Fail,
}

impl Level {
    fn label(self) -> &'static str {
        match self {
            Self::Ok => "OK",
            Self::Warn => "WARN",
            Self::Fail => "FAIL",
        }
    }
}

/// One result line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    /// The verdict.
    pub level: Level,
    /// The check's name.
    pub name: String,
    /// What was found.
    pub detail: String,
}

fn check(level: Level, name: &str, detail: impl Into<String>) -> Check {
    Check {
        level,
        name: name.to_owned(),
        detail: detail.into(),
    }
}

/// The UI ports `wrap` tries.
pub const UI_PORTS: std::ops::RangeInclusive<u16> = 6274..=6284;

/// Every entry in every host config that exists, with the file and host it came from.
pub(crate) fn host_entries(env: &HostEnv) -> Vec<(HostId, PathBuf, LocatedEntry)> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for host in [
        HostId::ClaudeDesktop,
        HostId::ClaudeCode,
        HostId::Cursor,
        HostId::Vscode,
        HostId::Codex,
    ] {
        let adapter = hosts::adapter(host);
        for scope in [Scope::Project, Scope::User, Scope::Local] {
            for file in adapter.locate(scope, env) {
                if !seen.insert((file.path.clone(), file.containers.clone())) {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(&file.path) else {
                    continue;
                };
                if let Ok(entries) = adapter.read_entries(&file, &text) {
                    out.extend(entries.into_iter().map(|e| (host, file.path.clone(), e)));
                }
            }
        }
    }
    out
}

/// The server command an entry really runs (the inner one when wrapped).
fn server_spec(located: &LocatedEntry) -> Option<CommandSpec> {
    let entry::EntryKind::Stdio { command, args, .. } = &located.entry.kind else {
        return None;
    };
    let (program, args) = match entry::separator_index(command, args) {
        Some(index) => {
            let rest = args.get(index + 1..)?;
            let (program, args) = rest.split_first()?;
            (program.clone(), args.to_vec())
        }
        None => (command.clone(), args.clone()),
    };
    Some(CommandSpec {
        program,
        args,
        env: Vec::new(),
        cwd: None,
    })
}

/// Check 1: how each server command resolves.
pub fn command_checks(
    entries: &[(HostId, PathBuf, LocatedEntry)],
    path_env: &OsString,
) -> Vec<Check> {
    let mut out = Vec::new();
    for (host, _, located) in entries {
        let Some(spec) = server_spec(located) else {
            continue;
        };
        let name = format!(
            "command {} ({})",
            located.entry.name,
            hosts::display_name(*host)
        );
        if spec.program.contains("${") {
            out.push(check(
                Level::Warn,
                &name,
                format!("{} uses a host variable; not resolved here", spec.program),
            ));
            continue;
        }
        out.push(match resolve(&spec, path_env) {
            Ok(cmd) => {
                let via = match cmd.via {
                    Via::Native => "Native".to_owned(),
                    Via::NodeShim { script } => format!("NodeShim ({})", script.display()),
                    Via::CmdFallback => "CmdFallback".to_owned(),
                };
                check(
                    Level::Ok,
                    &name,
                    format!("{} via {via}", cmd.program.display()),
                )
            }
            Err(error @ ResolveError::UnsafeCmdArgs { .. }) => {
                check(Level::Fail, &name, format!("Error: {error}"))
            }
            Err(error) => check(Level::Warn, &name, format!("Error: {error}")),
        });
    }
    if out.is_empty() {
        out.push(check(
            Level::Ok,
            "commands",
            "no stdio servers in host configs",
        ));
    }
    out
}

/// Check 5: servers not running through aircurtain.
pub fn unwrapped_check(entries: &[(HostId, PathBuf, LocatedEntry)]) -> Check {
    let names: Vec<String> = entries
        .iter()
        .filter(|(_, _, e)| server_spec(e).is_some() && !e.is_wrapped())
        .map(|(host, _, e)| format!("{} ({})", e.entry.name, hosts::display_name(*host)))
        .collect();
    if names.is_empty() {
        check(
            Level::Ok,
            "unwrapped servers",
            "every stdio server runs through aircurtain",
        )
    } else {
        check(
            Level::Warn,
            "unwrapped servers",
            format!("{}; run `aircurtain install --host <id>`", names.join(", ")),
        )
    }
}

/// Check 3: the database is local (SQLite WAL doesn't work on network shares).
pub fn db_check(db: &Path) -> Check {
    let text = db.display().to_string();
    if text.starts_with(r"\\") && !text.starts_with(r"\\?\") || text.starts_with("//") {
        check(
            Level::Fail,
            "database location",
            format!("{text} is on a network share; use a local disk (--db)"),
        )
    } else {
        check(Level::Ok, "database location", text)
    }
}

/// Parses `netsh int ipv4 show excludedportrange protocol=tcp`: every `start end` row.
pub fn parse_excluded_ranges(text: &str) -> Vec<(u16, u16)> {
    text.lines()
        .filter_map(|line| {
            let mut numbers = line.split_whitespace().map(str::parse::<u16>);
            match (numbers.next(), numbers.next()) {
                (Some(Ok(start)), Some(Ok(end))) if start <= end => Some((start, end)),
                _ => None,
            }
        })
        .collect()
}

/// Excluded ranges that overlap the UI ports.
pub fn overlapping(ranges: &[(u16, u16)]) -> Vec<(u16, u16)> {
    ranges
        .iter()
        .copied()
        .filter(|(start, end)| *start <= *UI_PORTS.end() && *end >= *UI_PORTS.start())
        .collect()
}

async fn run_captured(program: &Path, args: &[&str]) -> Option<(Option<i32>, String)> {
    let cmd = ResolvedCommand {
        program: program.to_path_buf(),
        args: args.iter().map(OsString::from).collect(),
        env: Vec::new(),
        cwd: None,
        via: Via::Native,
    };
    let (mut tree, mut stdio) = ProcessTree::spawn(&cmd).ok()?;
    drop(stdio.stdin);
    let mut out = Vec::new();
    let read =
        tokio::time::timeout(Duration::from_secs(10), stdio.stdout.read_to_end(&mut out)).await;
    let exit = if read.is_ok() {
        tree.wait().await
    } else {
        tree.kill().await
    };
    Some((exit.code, String::from_utf8_lossy(&out).into_owned()))
}

/// Check 2: a child can be spawned in a Job Object (kill-on-close process tree).
async fn job_check() -> Check {
    let name = if cfg!(windows) {
        "job object"
    } else {
        "process group"
    };
    let Ok(exe) = std::env::current_exe() else {
        return check(Level::Fail, name, "cannot find our own executable");
    };
    match run_captured(&exe, &["--version"]).await {
        Some((Some(0), _)) => check(Level::Ok, name, "created and closed"),
        Some((code, _)) => check(
            Level::Fail,
            name,
            format!("test child exited with {code:?}"),
        ),
        None => check(Level::Fail, name, "cannot spawn a child in a process tree"),
    }
}

/// Check 4: the UI port is free and not reserved.
async fn port_checks() -> Vec<Check> {
    let mut out = Vec::new();
    let port = *UI_PORTS.start();
    out.push(match std::net::TcpListener::bind(("127.0.0.1", port)) {
        Ok(_) => check(Level::Ok, "UI port", format!("{port} is free")),
        Err(error) => match ac_api::find_hub(&paths::data_dir()).await {
            Some(info) if info.port == port => check(
                Level::Ok,
                "UI port",
                format!("{port} is the running hub (pid {})", info.pid),
            ),
            _ => check(
                Level::Warn,
                "UI port",
                format!(
                    "{port} is taken ({error}); wrap tries {}–{}",
                    port + 1,
                    UI_PORTS.end()
                ),
            ),
        },
    });
    if cfg!(windows) {
        let netsh = which::which("netsh").unwrap_or_else(|_| PathBuf::from("netsh"));
        out.push(
            match run_captured(
                &netsh,
                &["int", "ipv4", "show", "excludedportrange", "protocol=tcp"],
            )
            .await
            {
                Some((Some(0), text)) => {
                    let hits = overlapping(&parse_excluded_ranges(&text));
                    if hits.is_empty() {
                        check(
                            Level::Ok,
                            "excluded port ranges",
                            "6274–6284 are not reserved",
                        )
                    } else {
                        let ranges: Vec<String> =
                            hits.iter().map(|(s, e)| format!("{s}–{e}")).collect();
                        check(
                            Level::Warn,
                            "excluded port ranges",
                            format!(
                                "Windows reserves {} (Hyper-V/WSL); use --ui-port outside them",
                                ranges.join(", ")
                            ),
                        )
                    }
                }
                _ => check(Level::Warn, "excluded port ranges", "could not run netsh"),
            },
        );
    }
    out
}

/// Windows PowerShell and PowerShell 7 on Windows define `ac` as a built-in, read-only
/// alias of `Add-Content`, and an alias wins over any `ac.exe` on PATH.
const POWERSHELL_AC: &str = if cfg!(windows) {
    "; in PowerShell `ac` is the built-in alias of Add-Content, so type `ac.exe` or `aircurtain` there"
} else {
    ""
};

/// Check 7: `ac` on PATH is our launcher.
pub fn shadow_check(matches: &[PathBuf], ours: Option<&Path>) -> Check {
    let Some(first) = matches.first() else {
        return check(
            Level::Ok,
            "ac shadowing",
            format!("`ac` is not on PATH; use `aircurtain`{POWERSHELL_AC}"),
        );
    };
    let canonical = |p: &Path| dunce::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let same_dir = ours.and_then(Path::parent).map(canonical) == first.parent().map(canonical);
    if same_dir {
        check(
            Level::Ok,
            "ac shadowing",
            format!("`ac` is {}{POWERSHELL_AC}", first.display()),
        )
    } else {
        check(
            Level::Warn,
            "ac shadowing",
            format!(
                "`ac` resolves to {}, not aircurtain's launcher; use `aircurtain`",
                first.display()
            ),
        )
    }
}

/// Runs every check.
pub async fn checks(global: &GlobalArgs, env: &HostEnv) -> Vec<Check> {
    let entries = host_entries(env);
    let path_env = std::env::var_os("PATH").unwrap_or_default();
    let mut out = command_checks(&entries, &path_env);
    out.push(job_check().await);
    out.push(db_check(&paths::db_path(global.db.as_deref())));
    out.extend(port_checks().await);
    out.push(unwrapped_check(&entries));
    let exe = std::env::current_exe().ok();
    out.push(match &exe {
        Some(exe) if in_npx_cache(exe) => check(
            Level::Warn,
            "binary path",
            format!(
                "{} is in npx's temporary cache; install aircurtain permanently",
                exe.display()
            ),
        ),
        Some(exe) => check(Level::Ok, "binary path", exe.display().to_string()),
        None => check(Level::Warn, "binary path", "unknown"),
    });
    let matches: Vec<PathBuf> = which::which_all("ac")
        .map(Iterator::collect)
        .unwrap_or_default();
    out.push(shadow_check(&matches, exe.as_deref()));
    let codex_project = env.project.join(".codex").join("config.toml");
    out.push(if codex_project.is_file() {
        check(
            Level::Warn,
            "codex trust",
            format!("{}: {TRUST_WARNING}", codex_project.display()),
        )
    } else {
        check(Level::Ok, "codex trust", "no project Codex config")
    });
    out
}

/// Runs `doctor`.
pub fn run(global: &GlobalArgs) -> Outcome {
    let rt = match runtime(false) {
        Ok(rt) => rt,
        Err(outcome) => return outcome,
    };
    let env = HostEnv::from_env(None);
    let results = rt.block_on(checks(global, &env));
    let mut out = output::out();
    for c in &results {
        let _ = writeln!(out, "{:4}  {}: {}", c.level.label(), c.name, c.detail);
    }
    if results.iter().any(|c| c.level == Level::Fail) {
        ExitCode::GateOrLockFailure.into()
    } else {
        ExitCode::Ok.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On Windows, every `ac` verdict mentions PowerShell's built-in `ac` alias.
    #[test]
    fn shadow_check_mentions_the_powershell_alias_on_windows() {
        let dir = std::env::temp_dir();
        let ours = dir.join("aircurtain.exe");
        for check in [
            shadow_check(&[], Some(&ours)),
            shadow_check(&[dir.join("ac.exe")], Some(&ours)),
        ] {
            assert_eq!(check.level, Level::Ok, "{}", check.detail);
            assert_eq!(
                check.detail.contains("Add-Content"),
                cfg!(windows),
                "{}",
                check.detail
            );
        }
    }
}
