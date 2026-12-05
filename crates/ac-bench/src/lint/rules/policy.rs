//! AC-P001 … AC-P003 in the linter: the shared rules from
//! [`ac_engine::policy::rules`], limited to the server being linted.

use std::collections::BTreeSet;

use crate::lint::{LintCtx, LintFinding, LintRule, Severity};

fn hits(cx: &LintCtx<'_>, rule: &str) -> Vec<LintFinding> {
    let Some(policy) = cx.policy else {
        return Vec::new();
    };
    let known = BTreeSet::from([cx.server.to_owned()]);
    ac_engine::policy::rules::check(policy.path, policy.mode, cx.ci, &known)
        .into_iter()
        .filter(|hit| hit.rule == rule)
        .filter(|hit| hit.server.as_deref().is_none_or(|s| s == cx.server))
        .map(|hit| {
            let at = &hit.at;
            let place = if at.line > 0 {
                format!("{}:{}:{}", at.file, at.line, at.column)
            } else {
                at.file.clone()
            };
            LintFinding {
                rule: hit.rule.to_owned(),
                severity: if hit.error {
                    Severity::Error
                } else {
                    Severity::Warn
                },
                location: crate::lint::server_location(cx.server),
                message: format!("{place}: {}", at.message),
            }
        })
        .collect()
}

macro_rules! policy_rule {
    ($name:ident, $id:literal, $text:literal) => {
        #[doc = $text]
        pub struct $name;

        impl LintRule for $name {
            fn id(&self) -> &'static str {
                $id
            }
            fn description(&self) -> &'static str {
                $text
            }
            fn default_severity(&self) -> Severity {
                Severity::Warn
            }
            fn check(&self, cx: &LintCtx<'_>) -> Vec<LintFinding> {
                hits(cx, $id)
            }
        }
    };
}

policy_rule!(
    AllowsEverything,
    "AC-P001",
    "Policy allows every tool of a server via \"*\""
);
policy_rule!(
    NoServerEntry,
    "AC-P002",
    "Wrapped server has no servers.<name> entry in policy mode (all its tools hidden)"
);
policy_rule!(
    MonitorCommitted,
    "AC-P003",
    "mode: monitor committed (an error under --ci)"
);
