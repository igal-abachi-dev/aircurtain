//! The linter (plan §11.4): rules over one server's catalog, its policy and its source
//! command. Findings carry an `mcp://<server>/<kind>/<name>[#<json-pointer>]` location.

pub mod rules;
pub mod source;

use std::{collections::HashMap, path::Path};

use ac_engine::{
    PolicyMode,
    catalog::{ItemKind, UpstreamCatalog},
};
use ac_proxy::process::resolve::CommandSpec;
use serde::{Deserialize, Serialize};

use crate::tokens::TokenEstimator;

/// How bad a finding is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// Informational.
    Info,
    /// Worth fixing.
    Warn,
    /// Fails `lint` (exit 1).
    Error,
}

impl Severity {
    /// The text name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }

    /// The SARIF `level`.
    pub fn sarif_level(self) -> &'static str {
        match self {
            Self::Info => "note",
            Self::Warn => "warning",
            Self::Error => "error",
        }
    }

    /// Parses `info`, `warn`/`warning`, `error`.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "info" | "note" => Some(Self::Info),
            "warn" | "warning" => Some(Self::Warn),
            "error" => Some(Self::Error),
            _ => None,
        }
    }
}

/// One finding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LintFinding {
    /// The rule id (`AC-L001`).
    pub rule: String,
    /// How bad.
    pub severity: Severity,
    /// `mcp://<server>/<kind>/<name>[#<json-pointer>]`.
    pub location: String,
    /// What and what to do.
    pub message: String,
}

/// The URI segment for a kind.
pub fn kind_segment(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::Tool => "tool",
        ItemKind::Prompt => "prompt",
        ItemKind::Resource => "resource",
        ItemKind::ResourceTemplate => "resource-template",
    }
}

/// Percent-encodes the characters that would break the location's structure.
fn encode(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for c in segment.chars() {
        match c {
            '%' | '/' | '#' | '?' | ' ' => {
                let mut buf = [0_u8; 4];
                for byte in c.encode_utf8(&mut buf).bytes() {
                    out.push_str(&format!("%{byte:02X}"));
                }
            }
            c if c.is_control() => {
                let mut buf = [0_u8; 4];
                for byte in c.encode_utf8(&mut buf).bytes() {
                    out.push_str(&format!("%{byte:02X}"));
                }
            }
            c => out.push(c),
        }
    }
    out
}

/// `mcp://<server>/<kind>/<name>[#<pointer>]`.
pub fn location(server: &str, kind: ItemKind, name: &str, pointer: Option<&str>) -> String {
    let mut out = format!(
        "mcp://{}/{}/{}",
        encode(server),
        kind_segment(kind),
        encode(name)
    );
    if let Some(pointer) = pointer {
        out.push('#');
        out.push_str(pointer);
    }
    out
}

/// `mcp://<server>` (server-wide findings).
pub fn server_location(server: &str) -> String {
    format!("mcp://{}", encode(server))
}

/// The policy a lint run checks (the AC-P rules).
#[derive(Clone, Copy, Debug)]
pub struct PolicyInput<'a> {
    /// The policy file.
    pub path: &'a Path,
    /// Its mode.
    pub mode: PolicyMode,
}

/// What a rule sees.
pub struct LintCtx<'a> {
    /// The server name.
    pub server: &'a str,
    /// Its catalog.
    pub catalog: &'a UpstreamCatalog,
    /// The policy, when one is configured.
    pub policy: Option<PolicyInput<'a>>,
    /// How the server is started, when known.
    pub source: Option<&'a CommandSpec>,
    /// Token counts.
    pub tokens: &'a dyn TokenEstimator,
    /// `--ci`: AC-P003 is an error.
    pub ci: bool,
    /// Other servers' tool names (AC-S003 shadowing across servers).
    pub other_tools: &'a [(String, String)],
}

impl LintCtx<'_> {
    /// The tools, in list order.
    pub fn tools(&self) -> impl Iterator<Item = &ac_engine::catalog::CatalogItem> {
        self.catalog.items(ItemKind::Tool)
    }

    /// A finding at an item.
    pub fn at(
        &self,
        rule: &dyn LintRule,
        kind: ItemKind,
        name: &str,
        pointer: Option<&str>,
        message: impl Into<String>,
    ) -> LintFinding {
        LintFinding {
            rule: rule.id().to_owned(),
            severity: rule.default_severity(),
            location: location(self.server, kind, name, pointer),
            message: message.into(),
        }
    }

    /// A server-wide finding.
    pub fn server_wide(&self, rule: &dyn LintRule, message: impl Into<String>) -> LintFinding {
        LintFinding {
            rule: rule.id().to_owned(),
            severity: rule.default_severity(),
            location: server_location(self.server),
            message: message.into(),
        }
    }
}

/// One lint rule.
pub trait LintRule: Send + Sync {
    /// `AC-L001`.
    fn id(&self) -> &'static str;
    /// A one-line description (SARIF rule metadata).
    fn description(&self) -> &'static str;
    /// The severity unless configured otherwise.
    fn default_severity(&self) -> Severity;
    /// The findings.
    fn check(&self, cx: &LintCtx<'_>) -> Vec<LintFinding>;
}

/// A configured severity: a level, or `off`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Override {
    /// Report at this level.
    Level(Severity),
    /// Don't run the rule.
    Off,
}

/// Rules plus per-rule overrides.
pub struct Linter {
    rules: Vec<Box<dyn LintRule>>,
    overrides: HashMap<String, Override>,
}

impl Linter {
    /// A linter over `rules`.
    pub fn new(rules: Vec<Box<dyn LintRule>>) -> Self {
        Self {
            rules,
            overrides: HashMap::new(),
        }
    }

    /// Every built-in rule.
    pub fn standard() -> Self {
        Self::new(rules::all())
    }

    /// Sets a rule's severity (or `Off`).
    #[must_use]
    pub fn with_override(mut self, rule: &str, level: Override) -> Self {
        self.overrides.insert(rule.to_owned(), level);
        self
    }

    /// `(id, description, default severity)` of every rule.
    pub fn rules(&self) -> Vec<(&'static str, &'static str, Severity)> {
        self.rules
            .iter()
            .map(|r| (r.id(), r.description(), r.default_severity()))
            .collect()
    }

    /// Runs every rule; findings sorted by location, then rule.
    pub fn run(&self, cx: &LintCtx<'_>) -> Vec<LintFinding> {
        let mut out = Vec::new();
        for rule in &self.rules {
            let level = self.overrides.get(rule.id()).copied();
            if level == Some(Override::Off) {
                continue;
            }
            for mut finding in rule.check(cx) {
                if let Some(Override::Level(severity)) = level {
                    finding.severity = severity;
                }
                out.push(finding);
            }
        }
        out.sort_by(|a, b| {
            (a.location.as_str(), a.rule.as_str(), a.message.as_str()).cmp(&(
                b.location.as_str(),
                b.rule.as_str(),
                b.message.as_str(),
            ))
        });
        out
    }
}

/// A lint run over one or more servers.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LintReport {
    /// Every finding.
    pub findings: Vec<LintFinding>,
    /// Estimated tokens of each server's `tools/list`.
    pub tool_tokens: Vec<(String, u64)>,
    /// `(id, description)` of each rule that ran (SARIF metadata).
    #[serde(default)]
    pub rules: Vec<(String, String)>,
}

impl LintReport {
    /// Findings at `severity`.
    pub fn count(&self, severity: Severity) -> usize {
        self.findings
            .iter()
            .filter(|f| f.severity == severity)
            .count()
    }

    /// The server of a location (`mcp://<server>/…`).
    pub fn server_of(location: &str) -> &str {
        let rest = location.strip_prefix("mcp://").unwrap_or(location);
        rest.split('/').next().unwrap_or(rest)
    }
}
