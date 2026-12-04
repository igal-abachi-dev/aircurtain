//! A host config's server entry and the pure wrap/unwrap rewrite (plan §14.1 "How an
//! entry is rewritten").
//!
//! `{command: C, args: A}` becomes `{command: <aircurtain>, args: ["wrap", "--name", N,
//! ("--workspace", W)?, ("--policy", P)?, "--", C, ...A]}`. Everything else (env,
//! cwd, unknown fields, `${…}` variables) is left alone, and unwrapping rebuilds
//! `{C, A}` from what follows the first `--`.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

/// One entry of a host config.
#[derive(Clone, Debug, PartialEq)]
pub struct ServerEntry {
    /// The key it's stored under.
    pub name: String,
    /// What it runs.
    pub kind: EntryKind,
}

/// stdio or remote.
#[derive(Clone, Debug, PartialEq)]
pub enum EntryKind {
    /// A command the host spawns.
    Stdio {
        /// The program.
        command: String,
        /// Its arguments.
        args: Vec<String>,
        /// Extra environment, as written.
        env: Option<Map<String, Value>>,
        /// Every other field.
        extra: Map<String, Value>,
    },
    /// A URL the host connects to.
    Remote {
        /// The URL.
        url: String,
        /// `type` (`http`, `sse`, `ws`, `streamable-http`, …).
        transport_type: Option<String>,
        /// Static headers.
        headers: Option<Map<String, Value>>,
        /// Claude Code's dynamic `headersHelper`.
        has_headers_helper: bool,
        /// Every other field.
        extra: Map<String, Value>,
    },
}

/// What `wrap` puts in front of the server command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WrapOpts {
    /// The absolute path of the aircurtain binary (hosts don't share our `PATH`).
    pub binary_abs: PathBuf,
    /// `--workspace`.
    pub workspace: Option<PathBuf>,
    /// `--policy`.
    pub policy: Option<PathBuf>,
}

/// The separator before the original command.
pub const SEPARATOR: &str = "--";

/// The arguments `wrap` inserts, up to and including `--`.
pub fn wrap_prefix(name: &str, opts: &WrapOpts) -> Vec<String> {
    let mut args = vec!["wrap".to_owned(), "--name".to_owned(), name.to_owned()];
    if let Some(workspace) = &opts.workspace {
        args.extend(["--workspace".to_owned(), workspace.display().to_string()]);
    }
    if let Some(policy) = &opts.policy {
        args.extend(["--policy".to_owned(), policy.display().to_string()]);
    }
    args.push(SEPARATOR.to_owned());
    args
}

/// Whether `command` + `args` already run through aircurtain: the program's file stem
/// is `aircurtain`, the first argument is `wrap`, and a command follows a `--`.
pub fn is_wrapped(command: &str, args: &[String]) -> bool {
    separator_index(command, args).is_some()
}

/// The index of the `--` that precedes the original command, when wrapped.
pub fn separator_index(command: &str, args: &[String]) -> Option<usize> {
    let stem = Path::new(command.trim())
        .file_stem()?
        .to_string_lossy()
        .to_lowercase();
    if stem != "aircurtain" || args.first().map(String::as_str) != Some("wrap") {
        return None;
    }
    let index = args.iter().position(|a| a == SEPARATOR)?;
    (index + 1 < args.len()).then_some(index)
}

/// The wrapped entry; `None` for remote entries and entries already wrapped.
pub fn wrap(entry: &ServerEntry, opts: &WrapOpts) -> Option<ServerEntry> {
    let EntryKind::Stdio {
        command,
        args,
        env,
        extra,
    } = &entry.kind
    else {
        return None;
    };
    if is_wrapped(command, args) {
        return None;
    }
    let mut new_args = wrap_prefix(&entry.name, opts);
    new_args.push(command.clone());
    new_args.extend(args.iter().cloned());
    Some(ServerEntry {
        name: entry.name.clone(),
        kind: EntryKind::Stdio {
            command: opts.binary_abs.display().to_string(),
            args: new_args,
            env: env.clone(),
            extra: extra.clone(),
        },
    })
}

/// The original entry; `None` when it isn't wrapped.
pub fn unwrap(entry: &ServerEntry) -> Option<ServerEntry> {
    let EntryKind::Stdio {
        command,
        args,
        env,
        extra,
    } = &entry.kind
    else {
        return None;
    };
    let index = separator_index(command, args)?;
    let mut rest = args.get(index + 1..)?.iter().cloned();
    let original = rest.next()?;
    Some(ServerEntry {
        name: entry.name.clone(),
        kind: EntryKind::Stdio {
            command: original,
            args: rest.collect(),
            env: env.clone(),
            extra: extra.clone(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts() -> WrapOpts {
        WrapOpts {
            binary_abs: PathBuf::from(r"C:\Tools\aircurtain.exe"),
            workspace: None,
            policy: Some(PathBuf::from("mcp-policy.yaml")),
        }
    }

    #[test]
    fn prefix_has_options_before_separator() {
        assert_eq!(
            wrap_prefix("fs", &opts()),
            ["wrap", "--name", "fs", "--policy", "mcp-policy.yaml", "--"]
        );
    }

    #[test]
    fn only_aircurtain_wrap_counts() {
        let args = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert!(is_wrapped(
            "C:/x/AirCurtain.EXE",
            &args(&["wrap", "--", "node"])
        ));
        assert!(!is_wrapped("node", &args(&["wrap", "--", "node"])));
        assert!(!is_wrapped("aircurtain", &args(&["inspect", "--", "node"])));
        assert!(!is_wrapped("aircurtain", &args(&["wrap", "--"])));
    }
}
