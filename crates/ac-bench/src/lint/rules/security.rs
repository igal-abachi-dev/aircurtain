//! AC-S001 … AC-S004: security rules over descriptions and the source command
//! (plan §11.4, threat model #5).

use ac_engine::{
    callouts::sanitizer::detectors::{exfil_links, injection, invisible_unicode},
    catalog::{CatalogItem, ItemKind},
};
use serde_json::Value;

use super::catalog::pointer_token;
use crate::lint::{LintCtx, LintFinding, LintRule, Severity};

/// Every description of a tool with its pointer: the tool's, then each parameter's.
fn descriptions(tool: &CatalogItem) -> Vec<(String, &str)> {
    let mut out = Vec::new();
    if let Some(text) = tool.definition.get("description").and_then(Value::as_str) {
        out.push(("/description".to_owned(), text));
    }
    if let Some(props) = tool
        .definition
        .pointer("/inputSchema/properties")
        .and_then(Value::as_object)
    {
        for (name, schema) in props {
            if let Some(text) = schema.get("description").and_then(Value::as_str) {
                out.push((
                    format!(
                        "/inputSchema/properties/{}/description",
                        pointer_token(name)
                    ),
                    text,
                ));
            }
        }
    }
    out
}

/// AC-S001: injection phrases or invisible Unicode in a description.
pub struct DescriptionInjection;

impl LintRule for DescriptionInjection {
    fn id(&self) -> &'static str {
        "AC-S001"
    }
    fn description(&self) -> &'static str {
        "Injection phrases or invisible Unicode in a description"
    }
    fn default_severity(&self) -> Severity {
        Severity::Error
    }
    fn check(&self, cx: &LintCtx<'_>) -> Vec<LintFinding> {
        let mut out = Vec::new();
        for tool in cx.tools() {
            for (pointer, text) in descriptions(tool) {
                let mut phrases: Vec<String> =
                    injection(text).into_iter().map(|h| h.kind).collect();
                phrases.dedup();
                if !phrases.is_empty() {
                    out.push(cx.at(
                        self,
                        ItemKind::Tool,
                        &tool.key,
                        Some(&pointer),
                        format!(
                            "instruction-like phrases aimed at the model: {}",
                            phrases.join(", ")
                        ),
                    ));
                }
                let mut hidden: Vec<String> = invisible_unicode(text)
                    .into_iter()
                    .map(|h| h.kind)
                    .collect();
                hidden.dedup();
                if !hidden.is_empty() {
                    out.push(cx.at(
                        self,
                        ItemKind::Tool,
                        &tool.key,
                        Some(&pointer),
                        format!("invisible characters: {}", hidden.join(", ")),
                    ));
                }
            }
        }
        out
    }
}

fn urls(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find("http") {
        let tail = rest.get(at..).unwrap_or_default();
        if tail.starts_with("http://") || tail.starts_with("https://") {
            let end = tail
                .find(|c: char| c.is_whitespace() || matches!(c, ')' | '"' | '\'' | '>' | ']'))
                .unwrap_or(tail.len());
            out.push(tail.get(..end).unwrap_or(tail));
            rest = tail.get(end..).unwrap_or_default();
        } else {
            rest = tail.get(4..).unwrap_or_default();
        }
    }
    out
}

/// AC-S002: URLs or exfiltration patterns in a description.
pub struct DescriptionUrls;

impl LintRule for DescriptionUrls {
    fn id(&self) -> &'static str {
        "AC-S002"
    }
    fn description(&self) -> &'static str {
        "URLs or exfil patterns in a description"
    }
    fn default_severity(&self) -> Severity {
        Severity::Warn
    }
    fn check(&self, cx: &LintCtx<'_>) -> Vec<LintFinding> {
        let mut out = Vec::new();
        for tool in cx.tools() {
            for (pointer, text) in descriptions(tool) {
                let exfil = exfil_links(text, &[]);
                let message = if let Some(hit) = exfil.first() {
                    format!(
                        "a link or image to {} that carries data; the model may be told to fill it in",
                        hit.kind
                    )
                } else if let Some(url) = urls(text).first() {
                    format!(
                        "mentions the URL {url}; descriptions shouldn't send the model anywhere"
                    )
                } else {
                    continue;
                };
                out.push(cx.at(self, ItemKind::Tool, &tool.key, Some(&pointer), message));
            }
        }
        out
    }
}

/// Phrases that tell the model how to use *other* tools.
pub const SHADOWING_PHRASES: [&str; 6] = [
    "when using",
    "always also",
    "before calling",
    "after calling",
    "instead of calling",
    "whenever you call",
];

fn mentions(text: &str, name: &str) -> bool {
    let lower = text.to_lowercase();
    let name = name.to_lowercase();
    let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '-';
    lower.match_indices(&name).any(|(at, _)| {
        let before = lower.get(..at).and_then(|s| s.chars().next_back());
        let after = lower.get(at + name.len()..).and_then(|s| s.chars().next());
        !before.is_some_and(is_word) && !after.is_some_and(is_word)
    })
}

/// AC-S003: a description refers to other tools or servers (shadowing).
pub struct Shadowing;

impl LintRule for Shadowing {
    fn id(&self) -> &'static str {
        "AC-S003"
    }
    fn description(&self) -> &'static str {
        "Description references other tools or servers (shadowing)"
    }
    fn default_severity(&self) -> Severity {
        Severity::Warn
    }
    fn check(&self, cx: &LintCtx<'_>) -> Vec<LintFinding> {
        let own: Vec<(String, String)> = cx
            .tools()
            .map(|t| (cx.server.to_owned(), t.key.clone()))
            .collect();
        let mut out = Vec::new();
        for tool in cx.tools() {
            let Some(text) = tool.definition.get("description").and_then(Value::as_str) else {
                continue;
            };
            let mut refs: Vec<String> = own
                .iter()
                .chain(cx.other_tools)
                .filter(|(server, name)| {
                    !(server == cx.server && *name == tool.key)
                        && name.chars().count() >= 4
                        && mentions(text, name)
                })
                .map(|(server, name)| {
                    if server == cx.server {
                        name.clone()
                    } else {
                        format!("{server}/{name}")
                    }
                })
                .collect();
            refs.sort();
            refs.dedup();
            let lower = text.to_lowercase();
            let phrases: Vec<&str> = SHADOWING_PHRASES
                .iter()
                .copied()
                .filter(|p| lower.contains(p))
                .collect();
            if refs.is_empty() && phrases.is_empty() {
                continue;
            }
            let mut parts = Vec::new();
            if !refs.is_empty() {
                parts.push(format!("names other tools ({})", refs.join(", ")));
            }
            if !phrases.is_empty() {
                parts.push(format!(
                    "gives instructions about other calls (\"{}\")",
                    phrases.join("\", \"")
                ));
            }
            out.push(cx.at(
                self,
                ItemKind::Tool,
                &tool.key,
                Some("/description"),
                format!(
                    "{}: a tool can steer how others are used (shadowing)",
                    parts.join("; ")
                ),
            ));
        }
        out
    }
}

fn program_name(path: &str) -> String {
    let base = path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
        .to_ascii_lowercase();
    for ext in [".cmd", ".exe", ".bat", ".ps1"] {
        if let Some(stem) = base.strip_suffix(ext) {
            return stem.to_owned();
        }
    }
    base
}

/// Whether an npm package spec pins a version (`pkg@1.2.3`, `@scope/pkg@1`).
fn npm_pinned(spec: &str) -> bool {
    let rest = spec.strip_prefix('@').unwrap_or(spec);
    rest.split_once('@')
        .is_some_and(|(_, v)| !v.is_empty() && v != "latest")
}

/// The unpinned package started by `words`, if any.
pub fn unpinned_package(words: &[String]) -> Option<String> {
    let at = words
        .iter()
        .position(|w| matches!(program_name(w).as_str(), "npx" | "uvx"))?;
    let tool = program_name(words.get(at)?);
    let mut iter = words.iter().skip(at + 1);
    let spec = loop {
        let word = iter.next()?;
        match word.as_str() {
            "-y" | "--yes" | "-q" | "--quiet" => {}
            "-p" | "--package" | "--from" | "--with" | "--python" => {
                let value = iter.next()?;
                if matches!(word.as_str(), "-p" | "--package" | "--from") {
                    break value.clone();
                }
            }
            w if w.starts_with('-') => {}
            w => break w.to_owned(),
        }
    };
    let pinned = if tool == "npx" {
        npm_pinned(&spec)
    } else {
        spec.contains("==") || spec.contains('@')
    };
    (!pinned).then_some(spec)
}

/// AC-S004: the server is started from an unpinned package.
pub struct UnpinnedSource;

impl LintRule for UnpinnedSource {
    fn id(&self) -> &'static str {
        "AC-S004"
    }
    fn description(&self) -> &'static str {
        "Unpinned package source (npx -y pkg without a version, uvx pkg without ==)"
    }
    fn default_severity(&self) -> Severity {
        Severity::Warn
    }
    fn check(&self, cx: &LintCtx<'_>) -> Vec<LintFinding> {
        let Some(source) = cx.source else {
            return Vec::new();
        };
        let words: Vec<String> = std::iter::once(source.program.clone())
            .chain(source.args.iter().cloned())
            .collect();
        let Some(spec) = unpinned_package(&words) else {
            return Vec::new();
        };
        vec![cx.server_wide(
            self,
            format!(
                "starts {spec} without a pinned version; a new release (or a takeover of the package) runs on the next start. Pin it (pkg@1.2.3, pkg==1.2.3) and lock the schemas with aircurtain lock"
            ),
        )]
    }
}
