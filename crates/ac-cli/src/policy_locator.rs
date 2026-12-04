//! `PolicyLocator` (plan §9.3.0, threat model #34): which mode `wrap` runs in. An
//! explicitly named policy that is missing never falls back to dev mode.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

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
    /// Phase 1: policy mode isn't built yet (E10-EN01-T01 replaces this).
    #[error("policy mode requires aircurtain v0.2 (backlog E10); found {}", .0.display())]
    PolicyModeUnavailable(PathBuf),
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

/// Phase 1: only dev mode runs. A policy refuses to start instead of being ignored.
pub fn phase1(choice: &ModeChoice) -> Result<(), LocateError> {
    match choice {
        ModeChoice::Dev => Ok(()),
        ModeChoice::Policy(path) => Err(LocateError::PolicyModeUnavailable(path.clone())),
    }
}

/// The dev-mode banner (one stderr line).
pub const DEV_BANNER: &str = "dev mode — no policy, all tools visible";
