//! `PolicyLocator` (plan §9.3.0, threat model #34): which mode `wrap` and `proxy` run in.
//! An explicitly named policy that is missing or invalid never falls back to dev mode.
//!
//! | Found | Mode |
//! |---|---|
//! | `--no-policy`, or nothing | dev (one stderr line) |
//! | a policy file | policy, or monitor when the file says `mode: monitor` |
//! | a policy file + `--locked` | locked; also needs the lockfile |

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::Arc,
};

use ac_engine::{
    PolicyMode,
    lock::LOCKFILE_NAME,
    policy::{PolicyError, PolicyLoader, PolicyStore},
};
use indexmap::IndexMap;

/// The policy file environment variable.
pub const POLICY_ENV: &str = "AIRCURTAIN_POLICY";
/// The file discovered in the workspace.
pub const WORKSPACE_POLICY: &str = "mcp-policy.yaml";

/// The mode to run in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModeChoice {
    /// No policy: everything visible, everything recorded.
    Dev,
    /// Enforce this policy file.
    Policy(PathBuf),
}

/// The inputs.
#[derive(Clone, Debug, Default)]
pub struct LocateArgs<'a> {
    /// `--policy`.
    pub policy: Option<&'a Path>,
    /// `--no-policy`.
    pub no_policy: bool,
    /// `--workspace` (default: the current directory).
    pub workspace: Option<&'a Path>,
    /// `--locked`.
    pub locked: bool,
}

/// Why `wrap` must not start (exit 2).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LocateError {
    /// A named policy file doesn't exist.
    #[error("policy file not found: {}; aircurtain will not fall back to dev mode", .0.display())]
    Missing(PathBuf),
    /// `--locked` without a policy.
    #[error(
        "--locked needs a policy file (--policy, ${POLICY_ENV} or <workspace>/{WORKSPACE_POLICY})"
    )]
    LockedNeedsPolicy,
    /// `--locked` without a lockfile.
    #[error("--locked needs a lockfile: {} not found (create it with `aircurtain lock`)", .0.display())]
    LockedNeedsLockfile(PathBuf),
    /// The policy doesn't load.
    #[error("{0}\naircurtain will not start with an invalid policy")]
    Invalid(PolicyError),
    /// A `--ctx` value isn't `key=value`.
    #[error("--ctx {0:?}: expected key=value")]
    BadCtx(String),
}

/// The discovery order: `--no-policy`, `--policy`, `$AIRCURTAIN_POLICY`,
/// `<workspace>/mcp-policy.yaml`, else dev mode.
pub fn locate(
    args: &LocateArgs<'_>,
    env: impl Fn(&str) -> Option<OsString>,
    cwd: &Path,
) -> Result<ModeChoice, LocateError> {
    let absolute = |p: &Path| {
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            cwd.join(p)
        }
    };
    let named = |p: PathBuf| {
        if p.is_file() {
            Ok(ModeChoice::Policy(p))
        } else {
            Err(LocateError::Missing(p))
        }
    };
    let choice = if args.no_policy {
        ModeChoice::Dev
    } else if let Some(policy) = args.policy {
        named(absolute(policy))?
    } else if let Some(policy) = env(POLICY_ENV).filter(|v| !v.is_empty()) {
        named(absolute(Path::new(&policy)))?
    } else {
        let workspace = args.workspace.map_or_else(|| cwd.to_path_buf(), absolute);
        let candidate = workspace.join(WORKSPACE_POLICY);
        if candidate.is_file() {
            ModeChoice::Policy(candidate)
        } else {
            ModeChoice::Dev
        }
    };
    if args.locked && choice == ModeChoice::Dev {
        return Err(LocateError::LockedNeedsPolicy);
    }
    Ok(choice)
}

/// Parses repeated `--ctx key=value`.
pub fn parse_ctx(values: &[String]) -> Result<IndexMap<String, String>, LocateError> {
    let mut out = IndexMap::new();
    for value in values {
        match value.split_once('=') {
            Some((key, v)) if !key.trim().is_empty() => {
                out.insert(key.trim().to_owned(), v.to_owned());
            }
            _ => return Err(LocateError::BadCtx(value.clone())),
        }
    }
    Ok(out)
}

/// A started mode.
#[derive(Debug)]
pub struct Opened {
    /// The live policy (dev: no rules).
    pub store: Arc<PolicyStore>,
    /// The lockfile `--locked` requires, when locked.
    pub lockfile: Option<PathBuf>,
}

impl Opened {
    /// The mode.
    pub fn mode(&self) -> PolicyMode {
        self.store.current().mode
    }
}

/// Loads the chosen policy. In locked mode the lockfile must exist too.
pub fn open(
    choice: &ModeChoice,
    args: &LocateArgs<'_>,
    ctx: &[String],
    cwd: &Path,
) -> Result<Opened, LocateError> {
    let ctx_overrides = parse_ctx(ctx)?;
    let workspace = match args.workspace {
        Some(dir) if dir.is_absolute() => dir.to_path_buf(),
        Some(dir) => cwd.join(dir),
        None => cwd.to_path_buf(),
    };
    match choice {
        ModeChoice::Dev => Ok(Opened {
            store: PolicyStore::dev(),
            lockfile: None,
        }),
        ModeChoice::Policy(path) => {
            let lockfile = if args.locked {
                let lockfile = workspace.join(LOCKFILE_NAME);
                if !lockfile.is_file() {
                    return Err(LocateError::LockedNeedsLockfile(lockfile));
                }
                Some(lockfile)
            } else {
                None
            };
            let store = PolicyStore::open(PolicyLoader {
                path: path.clone(),
                workspace,
                ctx_overrides,
                locked: args.locked,
            })
            .map_err(LocateError::Invalid)?;
            Ok(Opened { store, lockfile })
        }
    }
}

/// The dev-mode banner (one stderr line).
pub const DEV_BANNER: &str = "dev mode — no policy, all tools visible";

/// The one startup line for `mode`.
pub fn startup_line(mode: PolicyMode, policy: Option<&Path>) -> String {
    let file = policy.map_or_else(String::new, |p| p.display().to_string());
    match mode {
        PolicyMode::Dev => DEV_BANNER.to_owned(),
        PolicyMode::Policy => format!("policy mode — {file}; unlisted tools are denied"),
        PolicyMode::Monitor => {
            format!("monitor mode — {file}; policy denies are recorded, not enforced")
        }
        PolicyMode::Locked => {
            format!("locked mode — {file}; unpinned or drifted items are blocked")
        }
    }
}
