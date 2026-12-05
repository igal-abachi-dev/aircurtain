//! Loading `mcp-policy.yaml`: parse, then validate what serde can't express. Every
//! error carries `file:line:col` (ADR-0003). A bad file never becomes a policy.

use std::{fmt, path::Path};

use serde_saphyr::Location;

use super::doc::PolicyDoc;

/// One problem in a policy file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    /// The file, as given.
    pub file: String,
    /// One-based line (0 when unknown).
    pub line: u64,
    /// One-based column (0 when unknown).
    pub column: u64,
    /// What is wrong and what to do.
    pub message: String,
    /// The CEL rule id, for rule errors.
    pub rule: Option<String>,
}

impl Diagnostic {
    /// A diagnostic at `at`.
    pub fn at(file: &str, at: Location, message: impl Into<String>) -> Self {
        Self {
            file: file.to_owned(),
            line: at.line(),
            column: at.column(),
            message: message.into(),
            rule: None,
        }
    }

    /// A diagnostic for the whole file.
    pub fn file(file: &str, message: impl Into<String>) -> Self {
        Self {
            file: file.to_owned(),
            line: 0,
            column: 0,
            message: message.into(),
            rule: None,
        }
    }

    /// Names the CEL rule.
    #[must_use]
    pub fn with_rule(mut self, rule: impl Into<String>) -> Self {
        self.rule = Some(rule.into());
        self
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.line == 0 {
            write!(f, "{}: ", self.file)?;
        } else {
            write!(f, "{}:{}:{}: ", self.file, self.line, self.column)?;
        }
        if let Some(rule) = &self.rule {
            write!(f, "rule {rule}: ")?;
        }
        f.write_str(&self.message)
    }
}

/// A policy that can't be used, with every problem found.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub struct PolicyError(pub Vec<Diagnostic>);

impl PolicyError {
    /// One diagnostic.
    pub fn one(diagnostic: Diagnostic) -> Self {
        Self(vec![diagnostic])
    }
}

impl fmt::Display for PolicyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, diagnostic) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str("\n")?;
            }
            write!(f, "{diagnostic}")?;
        }
        Ok(())
    }
}

/// The message of a serde-saphyr error without its location prefix and snippet.
fn message_of(error: &serde_saphyr::Error) -> String {
    let text = error.without_snippet().to_string();
    let first = text.lines().next().unwrap_or_default().trim();
    // Drop a leading "line N column M:"-style prefix when present; the diagnostic has it.
    let trimmed = first
        .strip_prefix("error: ")
        .unwrap_or(first)
        .trim_start_matches(|c: char| c.is_ascii_digit() || c == ':')
        .trim();
    if trimmed.is_empty() {
        first.to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Parses and validates a policy document. `file` labels diagnostics.
pub fn load_str(text: &str, file: &str) -> Result<PolicyDoc, PolicyError> {
    let doc: PolicyDoc = serde_saphyr::from_str(text).map_err(|error| {
        let diagnostic = match error.location() {
            Some(at) => Diagnostic::at(file, at, message_of(&error)),
            None => Diagnostic::file(file, message_of(&error)),
        };
        PolicyError::one(diagnostic)
    })?;
    let mut problems = Vec::new();
    if doc.version.value != 1 {
        problems.push(Diagnostic::at(
            file,
            doc.version.referenced,
            format!(
                "version {} is not supported; this aircurtain reads version 1",
                doc.version.value
            ),
        ));
    }
    if let Some(unknown) = &doc.defaults.unknown_tools {
        problems.push(Diagnostic::at(
            file,
            unknown.referenced,
            "`defaults.unknown_tools` is not supported: in policy mode unlisted tools are \
             denied; allow a whole server explicitly with `tools: { \"*\": { allow: true } }`",
        ));
    }
    for (server, rules) in &doc.servers {
        for (tool, rule) in &rules.tools {
            for param in rule.value.params.keys() {
                if param.is_empty() {
                    problems.push(Diagnostic::at(
                        file,
                        rule.referenced,
                        format!("servers.{server}.tools.{tool}: an empty parameter name"),
                    ));
                }
            }
            let mut ids = std::collections::HashSet::new();
            for cel in &rule.value.when {
                if !ids.insert(cel.id.as_str()) {
                    problems.push(
                        Diagnostic::at(
                            file,
                            cel.rule.referenced,
                            format!("servers.{server}.tools.{tool}: duplicate rule id"),
                        )
                        .with_rule(cel.id.clone()),
                    );
                }
            }
        }
    }
    if problems.is_empty() {
        Ok(doc)
    } else {
        Err(PolicyError(problems))
    }
}

/// Reads and loads `path`.
pub fn load_file(path: &Path) -> Result<(PolicyDoc, String), PolicyError> {
    let label = path.display().to_string();
    let text = std::fs::read_to_string(path).map_err(|error| {
        PolicyError::one(Diagnostic::file(&label, format!("cannot read: {error}")))
    })?;
    let doc = load_str(&text, &label)?;
    Ok((doc, text))
}
