//! `CommandResolver` (plan §8.7 "Spawning", ADR-0001).
//!
//! On Windows an npm command is usually a `.cmd` shim. Starting it means going through
//! `cmd.exe`, which re-parses the arguments: JSON or URL arguments (`"`, `&`, `%`, `^`)
//! break or, worse, inject. So a recognised npm shim is resolved to `node.exe` plus its
//! JavaScript entry, and any other `.cmd`/`.bat` only runs when every argument is
//! plainly safe.

use std::{
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    sync::OnceLock,
};

use regex::Regex;

/// What the user configured.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandSpec {
    /// The program, as written in the host config.
    pub program: String,
    /// Its arguments.
    pub args: Vec<String>,
    /// Extra environment variables.
    pub env: Vec<(String, String)>,
    /// The working directory.
    pub cwd: Option<PathBuf>,
}

/// How the command will be started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Via {
    /// A native executable, started directly.
    Native,
    /// An npm shim, started as `node.exe <script> <args…>`.
    NodeShim {
        /// The JavaScript entry the shim would have run.
        script: PathBuf,
    },
    /// An unrecognised `.cmd`/`.bat` started through `cmd.exe`; every argument passed
    /// the safe-character check.
    CmdFallback,
}

/// A command ready to spawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedCommand {
    /// The executable.
    pub program: PathBuf,
    /// Its arguments.
    pub args: Vec<OsString>,
    /// Extra environment variables.
    pub env: Vec<(String, String)>,
    /// The working directory.
    pub cwd: Option<PathBuf>,
    /// How it was resolved.
    pub via: Via,
}

/// Why a command can't be started.
#[derive(Debug, thiserror::Error)]
pub enum ResolveError {
    /// The program isn't on PATH (or isn't a file).
    #[error("cannot find `{program}`: {source}")]
    NotFound {
        /// The program.
        program: String,
        /// What `which` said.
        source: which::Error,
    },
    /// The shim's script is missing.
    #[error("the npm shim `{shim}` points at `{script}`, which does not exist")]
    MissingScript {
        /// The shim.
        shim: PathBuf,
        /// The script it names.
        script: PathBuf,
    },
    /// `node` is needed for an npm shim but isn't on PATH.
    #[error("`{shim}` is an npm shim but node.exe was not found next to it or on PATH")]
    NodeNotFound {
        /// The shim.
        shim: PathBuf,
    },
    /// A `.cmd`/`.bat` couldn't be read.
    #[error("cannot read `{path}`: {source}")]
    Read {
        /// The script.
        path: PathBuf,
        /// The I/O error.
        source: std::io::Error,
    },
    /// An argument can't survive `cmd.exe` re-parsing.
    #[error(
        "cannot pass this argument safely through cmd.exe; see `ac doctor` (argument {index}: {arg:?})"
    )]
    UnsafeCmdArgs {
        /// Its position.
        index: usize,
        /// The argument.
        arg: String,
    },
}

/// The ADR-0001 patterns: the `"%dp0%\…" %*` launch line (alone or after `endLocal …
/// "%_prog%"`) and npm's own `SET "NPX_CLI_JS=%~dp0\…"`.
const SHIM_PATTERNS: [&str; 2] = [
    r#"(?im)^(?:[ \t]*endlocal[^\r\n]*?"%_prog%"[ \t]+|[ \t]*)"(?:%dp0%|%~dp0)[\\/]?(?<target>[^"%\r\n]+)"[ \t]+%\*[ \t]*\r?$"#,
    r#"(?im)^[ \t]*set[ \t]+"NPX_CLI_JS=%~dp0[\\/]?(?<target>[^"%\r\n]+)"[ \t]*\r?$"#,
];

/// Characters `cmd.exe` passes through unchanged.
const SAFE_ARG: &str = r"^[A-Za-z0-9_\-./:=@+,]*$";

fn shim_patterns() -> &'static [Regex] {
    static RE: OnceLock<Vec<Regex>> = OnceLock::new();
    RE.get_or_init(|| {
        SHIM_PATTERNS
            .iter()
            .filter_map(|p| Regex::new(p).ok())
            .collect()
    })
}

fn safe_arg() -> Option<&'static Regex> {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    RE.get_or_init(|| Regex::new(SAFE_ARG).ok()).as_ref()
}

/// Whether `text` looks like a generated npm/pnpm shim (it locates itself with
/// `%~dp0`). Hand-written scripts that merely mention a `.js` file aren't trusted.
fn is_generated_shim(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("%~dp0") && (lower.contains(":find_dp0") || lower.contains("npx_cli_js"))
}

/// The shim's target, relative to the shim's folder, if `text` is a recognised
/// generated shim. Plain string work: tested on every OS.
pub fn parse_shim(text: &str) -> Option<String> {
    if !is_generated_shim(text) {
        return None;
    }
    shim_patterns().iter().find_map(|re| {
        re.captures(text)
            .and_then(|caps| caps.name("target"))
            .map(|m| m.as_str().trim().to_owned())
    })
}

/// Whether a shim target is a JavaScript entry.
pub fn is_js_entry(target: &str) -> bool {
    let lower = target.to_ascii_lowercase();
    [".js", ".cjs", ".mjs"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

/// Whether every argument survives `cmd.exe`; the first that doesn't is returned.
pub fn check_cmd_args(args: &[String]) -> Result<(), ResolveError> {
    for (index, arg) in args.iter().enumerate() {
        if !safe_arg().is_some_and(|re| re.is_match(arg)) {
            return Err(ResolveError::UnsafeCmdArgs {
                index,
                arg: arg.clone(),
            });
        }
    }
    Ok(())
}

fn is_cmd_script(path: &Path) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
}

/// Joins a shim-relative target (`..\npm\bin\npx-cli.js`) to the shim's folder and
/// normalises it to a plain absolute path. ADR-0001: Node fails on the `\\?\` prefix
/// `std::fs::canonicalize` returns, so `dunce` is used.
fn shim_target(dir: &Path, target: &str) -> PathBuf {
    let joined = target
        .split(['\\', '/'])
        .filter(|part| !part.is_empty())
        .fold(dir.to_path_buf(), |path, part| path.join(part));
    dunce::canonicalize(&joined).unwrap_or(joined)
}

/// Resolves `spec` against `path_env` (a `PATH` value).
pub fn resolve(spec: &CommandSpec, path_env: &OsStr) -> Result<ResolvedCommand, ResolveError> {
    let cwd = match &spec.cwd {
        Some(cwd) => cwd.clone(),
        None => std::env::current_dir().unwrap_or_default(),
    };
    let found = which::which_in(&spec.program, Some(path_env), &cwd).map_err(|source| {
        ResolveError::NotFound {
            program: spec.program.clone(),
            source,
        }
    })?;
    let program = dunce::canonicalize(&found).unwrap_or(found);
    let native = |program: PathBuf| ResolvedCommand {
        program,
        args: spec.args.iter().map(OsString::from).collect(),
        env: spec.env.clone(),
        cwd: spec.cwd.clone(),
        via: Via::Native,
    };
    if !is_cmd_script(&program) {
        return Ok(native(program));
    }
    let text = std::fs::read(&program).map_err(|source| ResolveError::Read {
        path: program.clone(),
        source,
    })?;
    let text = String::from_utf8_lossy(&text);
    let dir = program.parent().map(Path::to_path_buf).unwrap_or_default();
    if let Some(target) = parse_shim(&text) {
        let script = shim_target(&dir, &target);
        if is_js_entry(&target) {
            if !script.is_file() {
                return Err(ResolveError::MissingScript {
                    shim: program,
                    script,
                });
            }
            let local_node = dir.join("node.exe");
            let node = if local_node.is_file() {
                local_node
            } else {
                which::which_in("node", Some(path_env), &cwd).map_err(|_| {
                    ResolveError::NodeNotFound {
                        shim: program.clone(),
                    }
                })?
            };
            let mut args = vec![script.clone().into_os_string()];
            args.extend(spec.args.iter().map(OsString::from));
            return Ok(ResolvedCommand {
                program: node,
                args,
                env: spec.env.clone(),
                cwd: spec.cwd.clone(),
                via: Via::NodeShim { script },
            });
        }
        // pnpm's shim calls its own native entry: run that directly when it exists.
        let exe = script.with_extension("exe");
        if exe.is_file() {
            return Ok(native(exe));
        }
    }
    check_cmd_args(&spec.args)?;
    Ok(ResolvedCommand {
        via: Via::CmdFallback,
        ..native(program)
    })
}
