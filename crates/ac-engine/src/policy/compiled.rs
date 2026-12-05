//! The compiled policy snapshot (plan §9.3.1): an expanded [`PolicyDoc`] turned into
//! lookup structures and CEL programs. Immutable; a reload builds a new one.

use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};

use globset::{GlobBuilder, GlobMatcher};
use indexmap::IndexMap;
use serde_saphyr::Location;

use super::{
    PolicyMode,
    cel::CelProgram,
    doc::{
        AllowDeny, ClientFeatures, DenyStyleDoc, DocMode, FloorYaml, OnOverride, PolicyDoc,
        SanitizerCfg,
    },
    load::{Diagnostic, PolicyError},
};
use crate::verdict::DenyStyle;

/// One compiled `when` rule.
#[derive(Debug)]
pub struct CompiledCel {
    /// The program (its id is the rule id).
    pub program: CelProgram,
    /// Shown when the rule fails.
    pub message: Option<String>,
}

/// One compiled parameter rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledParam {
    /// The locked value, expanded.
    pub lock: Option<String>,
    /// Remove the parameter from the host's schema.
    pub hide: bool,
    /// What to do when the host sets a locked parameter (default `deny` when hidden,
    /// `overwrite` otherwise).
    pub on_override: OnOverride,
    /// Allowed paths, expanded.
    pub allowed_paths: Option<Vec<String>>,
}

/// `hold:`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompiledHold {
    /// How long to wait.
    pub timeout: Duration,
    /// What a timeout means.
    pub on_timeout: AllowDeny,
}

/// One compiled tool rule.
#[derive(Debug)]
pub struct CompiledTool {
    /// The name or glob it was written as.
    pub pattern: String,
    /// Allowed (an absent `allow` on a present rule means allowed).
    pub allow: bool,
    /// Tags for later stages.
    pub tags: Vec<String>,
    /// CEL conditions, in order.
    pub when: Vec<CompiledCel>,
    /// Parameter rules by name.
    pub params: IndexMap<String, CompiledParam>,
    /// Hold for approval.
    pub hold: Option<CompiledHold>,
    /// Validate the final arguments strictly.
    pub strict_args: bool,
}

impl CompiledTool {
    /// Has `tag` (case-insensitive).
    pub fn has_tag(&self, tag: &str) -> bool {
        self.tags.iter().any(|t| t.eq_ignore_ascii_case(tag))
    }
}

/// How a tool name matched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MatchedBy {
    /// The exact name.
    Exact,
    /// A glob (the pattern).
    Glob(String),
    /// The server's `"*"` rule.
    Star,
}

/// The result of [`CompiledPolicy::tool_rule`].
#[derive(Debug)]
pub enum ToolLookup<'a> {
    /// A rule matched.
    Rule {
        /// The rule.
        rule: &'a Arc<CompiledTool>,
        /// How.
        by: MatchedBy,
    },
    /// The server has an entry but no rule matches: denied in policy mode.
    Unlisted,
    /// The server has no entry at all: everything denied in policy mode.
    NoServer,
}

/// A list of names or globs.
#[derive(Debug, Default)]
pub struct NameSet {
    patterns: Vec<(String, GlobMatcher)>,
}

impl NameSet {
    /// Builds from patterns; a bad glob is a diagnostic.
    fn compile(
        patterns: &[String],
        file: &str,
        at: Location,
        what: &str,
        problems: &mut Vec<Diagnostic>,
    ) -> Self {
        let mut out = Vec::new();
        for pattern in patterns {
            match glob(pattern) {
                Ok(matcher) => out.push((pattern.clone(), matcher)),
                Err(error) => problems.push(Diagnostic::at(
                    file,
                    at,
                    format!("{what}: bad pattern {pattern:?}: {error}"),
                )),
            }
        }
        Self { patterns: out }
    }

    /// Any pattern matches.
    pub fn matches(&self, name: &str) -> bool {
        self.patterns.iter().any(|(_, m)| m.is_match(name))
    }

    /// The patterns.
    pub fn patterns(&self) -> impl Iterator<Item = &str> {
        self.patterns.iter().map(|(p, _)| p.as_str())
    }
}

fn glob(pattern: &str) -> Result<GlobMatcher, globset::Error> {
    Ok(GlobBuilder::new(pattern)
        .literal_separator(false)
        .build()?
        .compile_matcher())
}

fn is_glob(pattern: &str) -> bool {
    pattern.contains(['*', '?', '[', '{'])
}

/// One server's compiled rules.
#[derive(Debug, Default)]
pub struct CompiledServer {
    exact: HashMap<String, Arc<CompiledTool>>,
    /// Longest pattern first.
    globs: Vec<(GlobMatcher, Arc<CompiledTool>)>,
    star: Option<Arc<CompiledTool>>,
    /// Allowed prompts; `None` → none.
    pub prompts: Option<NameSet>,
    /// Allowed resource URIs; `None` → none.
    pub resources: Option<NameSet>,
    /// Server→client asks.
    pub client_features: ClientFeatures,
    /// The sanitizer settings.
    pub sanitizer: Option<SanitizerCfg>,
}

impl CompiledServer {
    /// Exact name → longest glob → `"*"`.
    pub fn lookup(&self, tool: &str) -> Option<(&Arc<CompiledTool>, MatchedBy)> {
        if let Some(rule) = self.exact.get(tool) {
            return Some((rule, MatchedBy::Exact));
        }
        if let Some((_, rule)) = self.globs.iter().find(|(m, _)| m.is_match(tool)) {
            return Some((rule, MatchedBy::Glob(rule.pattern.clone())));
        }
        self.star.as_ref().map(|rule| (rule, MatchedBy::Star))
    }

    /// Every rule, in no particular order.
    pub fn rules(&self) -> impl Iterator<Item = &Arc<CompiledTool>> {
        self.exact
            .values()
            .chain(self.globs.iter().map(|(_, r)| r))
            .chain(self.star.iter())
    }

    /// Has an explicit `"*"` rule that allows.
    pub fn allows_everything(&self) -> bool {
        self.star.as_ref().is_some_and(|rule| rule.allow)
    }
}

/// Where the policy came from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PolicySource {
    /// The file.
    pub path: PathBuf,
    /// SHA-256 of the file text, hex.
    pub sha256: String,
}

/// A compiled policy snapshot, pinned for a whole frame.
#[derive(Debug, Default)]
pub struct CompiledPolicy {
    /// The mode.
    pub mode: PolicyMode,
    /// How policy denies of `tools/call` are delivered.
    pub deny_style: DenyStyle,
    /// What CEL may read as `env.*`.
    pub env_allow: Vec<String>,
    /// The `ctx` values.
    pub ctx: IndexMap<String, String>,
    /// The floor block (validated tighten-only by the floor config).
    pub floor: Option<FloorYaml>,
    /// The file, when loaded from one.
    pub source: Option<PolicySource>,
    servers: IndexMap<String, CompiledServer>,
}

impl CompiledPolicy {
    /// Dev mode with no rules.
    pub fn dev() -> Self {
        Self {
            mode: PolicyMode::Dev,
            ..Self::default()
        }
    }

    /// Enforcing (`Policy`, `Locked` or `Monitor`); dev mode enforces nothing.
    pub fn enforcing(&self) -> bool {
        self.mode != PolicyMode::Dev
    }

    /// The rule for `tool` on `server`.
    pub fn tool_rule(&self, server: &str, tool: &str) -> ToolLookup<'_> {
        match self.servers.get(server) {
            None => ToolLookup::NoServer,
            Some(rules) => match rules.lookup(tool) {
                Some((rule, by)) => ToolLookup::Rule { rule, by },
                None => ToolLookup::Unlisted,
            },
        }
    }

    /// The matching allowed rule, when the tool is allowed.
    pub fn allowed_rule(&self, server: &str, tool: &str) -> Option<&Arc<CompiledTool>> {
        match self.tool_rule(server, tool) {
            ToolLookup::Rule { rule, .. } if rule.allow => Some(rule),
            _ => None,
        }
    }

    /// The `allowed_paths` of `param` for `tool`.
    pub fn allowed_paths_for(&self, server: &str, tool: &str, param: &str) -> Option<&[String]> {
        match self.tool_rule(server, tool) {
            ToolLookup::Rule { rule, .. } => rule.params.get(param)?.allowed_paths.as_deref(),
            _ => None,
        }
    }

    /// The server's `client_features`; `None` for an unknown server.
    pub fn client_features(&self, server: &str) -> Option<&ClientFeatures> {
        self.servers.get(server).map(|s| &s.client_features)
    }

    /// The server has a `servers.<name>` entry.
    pub fn server_known(&self, server: &str) -> bool {
        self.servers.contains_key(server)
    }

    /// The server's compiled rules.
    pub fn server(&self, server: &str) -> Option<&CompiledServer> {
        self.servers.get(server)
    }

    /// Server names, in file order.
    pub fn server_names(&self) -> impl Iterator<Item = &str> {
        self.servers.keys().map(String::as_str)
    }
}

/// Parses `120s`, `2m`, `500ms`, `1h`.
pub fn parse_duration(text: &str) -> Option<Duration> {
    let text = text.trim();
    let split = text.find(|c: char| !c.is_ascii_digit())?;
    let (digits, unit) = text.split_at(split);
    let n: u64 = digits.parse().ok()?;
    match unit.trim() {
        "ms" => Some(Duration::from_millis(n)),
        "s" => Some(Duration::from_secs(n)),
        "m" => n.checked_mul(60).map(Duration::from_secs),
        "h" => n.checked_mul(3600).map(Duration::from_secs),
        _ => None,
    }
}

/// Compiles an expanded document. `locked` selects [`PolicyMode::Locked`].
pub fn compile(
    doc: &PolicyDoc,
    ctx: IndexMap<String, String>,
    file: &str,
    locked: bool,
) -> Result<CompiledPolicy, PolicyError> {
    let mut problems = Vec::new();
    let mode = if locked {
        PolicyMode::Locked
    } else if doc.mode == Some(DocMode::Monitor) {
        PolicyMode::Monitor
    } else {
        PolicyMode::Policy
    };
    let mut servers = IndexMap::new();
    for (name, server) in &doc.servers {
        let mut compiled = CompiledServer {
            client_features: server.client_features.clone().unwrap_or_default(),
            sanitizer: server.sanitizer.clone(),
            ..CompiledServer::default()
        };
        let mut globs: Vec<(usize, GlobMatcher, Arc<CompiledTool>)> = Vec::new();
        for (pattern, rule) in &server.tools {
            let at = rule.referenced;
            let doc_rule = &rule.value;
            let mut when = Vec::new();
            for cel in &doc_rule.when {
                match CelProgram::compile(&cel.id, &cel.rule.value) {
                    Ok(program) => when.push(CompiledCel {
                        program,
                        message: cel.message.clone(),
                    }),
                    Err(error) => problems.push(
                        Diagnostic::at(file, cel.rule.referenced, error.to_string())
                            .with_rule(cel.id.clone()),
                    ),
                }
            }
            let params = doc_rule
                .params
                .iter()
                .map(|(param, p)| {
                    let hide = p.hide.unwrap_or(false);
                    let default = if hide {
                        OnOverride::Deny
                    } else {
                        OnOverride::Overwrite
                    };
                    (
                        param.clone(),
                        CompiledParam {
                            lock: p.lock.as_ref().map(|l| l.value.clone()),
                            hide,
                            on_override: p.on_override.unwrap_or(default),
                            allowed_paths: p
                                .allowed_paths
                                .as_ref()
                                .map(|paths| paths.iter().map(|s| s.value.clone()).collect()),
                        },
                    )
                })
                .collect();
            let hold = match &doc_rule.hold {
                None => None,
                Some(hold) => match parse_duration(&hold.timeout) {
                    Some(timeout) => Some(CompiledHold {
                        timeout,
                        on_timeout: hold.on_timeout.unwrap_or(AllowDeny::Deny),
                    }),
                    None => {
                        problems.push(Diagnostic::at(
                            file,
                            at,
                            format!(
                                "servers.{name}.tools.{pattern}.hold.timeout: {:?} is not a duration (use 500ms, 120s, 2m or 1h)",
                                hold.timeout
                            ),
                        ));
                        None
                    }
                },
            };
            let tool = Arc::new(CompiledTool {
                pattern: pattern.clone(),
                allow: doc_rule.allow.unwrap_or(true),
                tags: doc_rule.tags.clone(),
                when,
                params,
                hold,
                strict_args: doc_rule.strict_args.unwrap_or(false),
            });
            if pattern == "*" {
                compiled.star = Some(tool);
            } else if is_glob(pattern) {
                match glob(pattern) {
                    Ok(matcher) => globs.push((pattern.len(), matcher, tool)),
                    Err(error) => problems.push(Diagnostic::at(
                        file,
                        at,
                        format!("servers.{name}.tools: bad pattern {pattern:?}: {error}"),
                    )),
                }
            } else {
                compiled.exact.insert(pattern.clone(), tool);
            }
        }
        // Longest pattern first; ties keep file order (stable sort).
        globs.sort_by_key(|(len, _, _)| std::cmp::Reverse(*len));
        compiled.globs = globs.into_iter().map(|(_, m, t)| (m, t)).collect();
        let unknown = Location::UNKNOWN;
        compiled.prompts = server.prompts.as_ref().map(|list| {
            NameSet::compile(
                &list.allow,
                file,
                unknown,
                &format!("servers.{name}.prompts"),
                &mut problems,
            )
        });
        compiled.resources = server.resources.as_ref().map(|rules| {
            NameSet::compile(
                &rules.allow_uris,
                file,
                unknown,
                &format!("servers.{name}.resources"),
                &mut problems,
            )
        });
        servers.insert(name.clone(), compiled);
    }
    if !problems.is_empty() {
        return Err(PolicyError(problems));
    }
    Ok(CompiledPolicy {
        mode,
        deny_style: match doc.defaults.deny_style {
            DenyStyleDoc::ToolError => DenyStyle::ToolError,
            DenyStyleDoc::RpcError => DenyStyle::RpcError,
        },
        env_allow: doc.env_allow.clone(),
        ctx,
        floor: doc.floor.clone(),
        source: None,
        servers,
    })
}
