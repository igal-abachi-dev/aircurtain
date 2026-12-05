//! A host config's server entry and the pure wrap/unwrap rewrite (plan §14.1 "How an
//! entry is rewritten").
//!
//! `{command: C, args: A}` becomes `{command: <aircurtain>, args: ["wrap", "--name", N,
//! ("--workspace", W)?, ("--policy", P)?, "--", C, ...A]}`. Everything else (env,
//! cwd, unknown fields, `${…}` variables) is left alone, and unwrapping rebuilds
//! `{C, A}` from what follows the first `--`.
//!
//! A remote entry (`install --remote`) is **bridged**: the whole entry becomes
//! `{command: <aircurtain>, args: ["wrap", "--name", N, …, "--url", U,
//! ("--headers-from-env", "AIRCURTAIN_HEADERS")?, ("--oauth")?, "--remote-entry", B]}`,
//! where B is the original entry's text (base64url), so uninstall can put it back
//! byte for byte. Static headers travel in the entry's `env`, never on the command line.

use std::path::{Path, PathBuf};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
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

/// The hidden `wrap` option that keeps a bridged remote entry's original text.
pub const REMOTE_ENTRY_FLAG: &str = "--remote-entry";
/// The variable a bridged entry's static headers travel in (a JSON object).
pub const HEADERS_ENV: &str = "AIRCURTAIN_HEADERS";

/// `wrap --name N [--workspace W] [--policy P]`.
fn common_prefix(name: &str, opts: &WrapOpts) -> Vec<String> {
    let mut args = vec!["wrap".to_owned(), "--name".to_owned(), name.to_owned()];
    if let Some(workspace) = &opts.workspace {
        args.extend(["--workspace".to_owned(), workspace.display().to_string()]);
    }
    if let Some(policy) = &opts.policy {
        args.extend(["--policy".to_owned(), policy.display().to_string()]);
    }
    args
}

/// The arguments `wrap` inserts, up to and including `--`.
pub fn wrap_prefix(name: &str, opts: &WrapOpts) -> Vec<String> {
    let mut args = common_prefix(name, opts);
    args.push(SEPARATOR.to_owned());
    args
}

/// The arguments of a bridged remote entry. `headers`: its static headers travel in
/// [`HEADERS_ENV`]; without them it signs in with OAuth.
pub fn bridge_args(
    name: &str,
    url: &str,
    headers: bool,
    original: &str,
    opts: &WrapOpts,
) -> Vec<String> {
    let mut args = common_prefix(name, opts);
    args.extend(["--url".to_owned(), url.to_owned()]);
    if headers {
        args.extend(["--headers-from-env".to_owned(), HEADERS_ENV.to_owned()]);
    } else {
        args.push("--oauth".to_owned());
    }
    args.extend([
        REMOTE_ENTRY_FLAG.to_owned(),
        URL_SAFE_NO_PAD.encode(original.as_bytes()),
    ]);
    args
}

fn runs_aircurtain_wrap(command: &str, args: &[String]) -> bool {
    Path::new(command.trim())
        .file_stem()
        .is_some_and(|stem| stem.to_string_lossy().eq_ignore_ascii_case("aircurtain"))
        && args.first().map(String::as_str) == Some("wrap")
}

/// The original text of a bridged remote entry; `None` for anything else.
pub fn bridged_original(command: &str, args: &[String]) -> Option<String> {
    if !runs_aircurtain_wrap(command, args) {
        return None;
    }
    let index = args.iter().position(|a| a == REMOTE_ENTRY_FLAG)?;
    let encoded = args.get(index + 1)?;
    String::from_utf8(URL_SAFE_NO_PAD.decode(encoded).ok()?).ok()
}

/// Whether `command` + `args` already run through aircurtain: the program's file stem
/// is `aircurtain`, the first argument is `wrap`, and a command follows a `--`.
pub fn is_wrapped(command: &str, args: &[String]) -> bool {
    separator_index(command, args).is_some()
}

/// The index of the `--` that precedes the original command, when wrapped.
pub fn separator_index(command: &str, args: &[String]) -> Option<usize> {
    if !runs_aircurtain_wrap(command, args) {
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
    fn bridge_args_keep_the_original_and_no_secrets() {
        let original =
            r#"{"url": "https://x.example/mcp", "headers": {"Authorization": "Bearer t"}}"#;
        let args = bridge_args("x", "https://x.example/mcp", true, original, &opts());
        assert_eq!(
            &args[..9],
            [
                "wrap",
                "--name",
                "x",
                "--policy",
                "mcp-policy.yaml",
                "--url",
                "https://x.example/mcp",
                "--headers-from-env",
                "AIRCURTAIN_HEADERS",
            ]
        );
        assert!(!args.iter().any(|a| a.contains("Bearer")), "{args:?}");
        assert_eq!(
            bridged_original(r"C:\Tools\aircurtain.exe", &args).as_deref(),
            Some(original)
        );
        let oauth = bridge_args("x", "https://x.example/mcp", false, "{}", &opts());
        assert!(oauth.contains(&"--oauth".to_owned()));
        assert_eq!(bridged_original("node", &oauth), None);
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
