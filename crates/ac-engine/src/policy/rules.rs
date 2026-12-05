//! The AC-P policy rules (plan §11.4), shared by `policy check` and `lint`:
//! - **AC-P001** a server allows every tool with `"*"` (warn);
//! - **AC-P002** a known server has no `servers.<name>` entry, so all its tools are
//!   hidden in policy mode (warn);
//! - **AC-P003** `mode: monitor` is committed (warn; an error under `--ci`).

use std::{collections::BTreeSet, path::Path};

use super::{Diagnostic, load_file};
use crate::PolicyMode;

/// One rule hit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleHit {
    /// `AC-P001` … `AC-P003`.
    pub rule: &'static str,
    /// Whether it fails a check.
    pub error: bool,
    /// The server it is about, if any.
    pub server: Option<String>,
    /// Where and what.
    pub at: Diagnostic,
}

/// The AC-P rules over the policy at `path` (nothing when it doesn't load: the caller
/// reports that). `known` are server names seen in host configs, sessions or the run.
pub fn check(path: &Path, mode: PolicyMode, ci: bool, known: &BTreeSet<String>) -> Vec<RuleHit> {
    let label = path.display().to_string();
    let Ok((doc, text)) = load_file(path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (server, rules) in &doc.servers {
        if let Some(star) = rules.tools.get("*")
            && star.value.allow != Some(false)
        {
            out.push(RuleHit {
                rule: "AC-P001",
                error: false,
                server: Some(server.clone()),
                at: Diagnostic::at(
                    &label,
                    star.referenced,
                    format!(
                        "server '{server}' allows every tool with \"*\"; list the tools it needs (`aircurtain policy scaffold --server {server}`)"
                    ),
                ),
            });
        }
    }
    for server in known {
        if !doc.servers.contains_key(server) {
            out.push(RuleHit {
                rule: "AC-P002",
                error: false,
                server: Some(server.clone()),
                at: Diagnostic::file(
                    &label,
                    format!(
                        "server '{server}' has no entry, so all its tools are hidden; add one with `aircurtain policy scaffold --server {server}`"
                    ),
                ),
            });
        }
    }
    if mode == PolicyMode::Monitor {
        let mut at = Diagnostic::file(
            &label,
            "`mode: monitor` only records what the policy would deny; switch to `enforce` before committing",
        );
        // `mode` is a top-level key: point at its line.
        if let Some(line) = text.lines().position(|l| l.starts_with("mode:")) {
            at.line = u64::try_from(line).unwrap_or(0) + 1;
            at.column = 1;
        }
        out.push(RuleHit {
            rule: "AC-P003",
            error: ci,
            server: None,
            at,
        });
    }
    out
}
