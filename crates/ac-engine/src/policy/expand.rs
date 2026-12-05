//! Variable expansion at load time (plan §9.3.1 "Compilation"): `${env:NAME}`,
//! `${ctx:key}` and `${workspace}` in `context` values, `lock` values, `allowed_paths`
//! entries and `roots.expose`.
//!
//! A missing variable is a load error naming the variable and its YAML location; nothing
//! is ever replaced by an empty string. `env_allow` only limits what CEL sees as `env.*`;
//! it does not restrict expansion here.

use std::path::Path;

use indexmap::IndexMap;
use serde_saphyr::{Location, Spanned};

use super::{
    doc::PolicyDoc,
    load::{Diagnostic, PolicyError},
};

/// What expansion reads.
pub struct ExpandEnv<'a> {
    /// The absolute workspace directory.
    pub workspace: &'a Path,
    /// `--ctx key=value` values; they replace the file's `context` entries.
    pub ctx_overrides: &'a IndexMap<String, String>,
    /// The process environment (injectable for tests).
    pub env: &'a dyn Fn(&str) -> Option<String>,
}

impl ExpandEnv<'_> {
    /// `${workspace}`: absolute, with forward slashes.
    fn workspace_text(&self) -> String {
        let absolute =
            std::path::absolute(self.workspace).unwrap_or_else(|_| self.workspace.to_path_buf());
        absolute.to_string_lossy().replace('\\', "/")
    }
}

/// Why one value didn't expand.
enum Missing {
    Var(String),
    Syntax(String),
}

/// Expands one string. `ctx` is `None` while expanding `context` itself.
fn expand_text(
    text: &str,
    env: &ExpandEnv<'_>,
    ctx: Option<&IndexMap<String, String>>,
) -> Result<String, Missing> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        out.push_str(rest.get(..start).unwrap_or_default());
        let after = rest.get(start + 2..).unwrap_or_default();
        let Some(end) = after.find('}') else {
            return Err(Missing::Syntax(format!("unterminated `${{` in {text:?}")));
        };
        let name = after.get(..end).unwrap_or_default();
        let value = match name.split_once(':') {
            None if name == "workspace" => Some(env.workspace_text()),
            Some(("env", var)) if !var.is_empty() => {
                Some((env.env)(var).ok_or_else(|| Missing::Var(format!("${{env:{var}}}")))?)
            }
            Some(("ctx", key)) if !key.is_empty() => match ctx {
                Some(ctx) => Some(
                    ctx.get(key)
                        .cloned()
                        .ok_or_else(|| Missing::Var(format!("${{ctx:{key}}}")))?,
                ),
                None => {
                    return Err(Missing::Syntax(format!(
                        "`${{ctx:{key}}}` can't be used inside `context`"
                    )));
                }
            },
            _ => None,
        };
        let Some(value) = value else {
            return Err(Missing::Syntax(format!(
                "unknown variable `${{{name}}}` (use ${{env:NAME}}, ${{ctx:key}} or ${{workspace}})"
            )));
        };
        out.push_str(&value);
        rest = after.get(end + 1..).unwrap_or_default();
    }
    out.push_str(rest);
    Ok(out)
}

fn diagnostic(file: &str, at: Location, what: &str, missing: Missing) -> Diagnostic {
    match missing {
        Missing::Var(var) => Diagnostic::at(
            file,
            at,
            format!("{what}: {var} is not set; set it, or pass --ctx for ${{ctx:…}} values"),
        ),
        Missing::Syntax(message) => Diagnostic::at(file, at, format!("{what}: {message}")),
    }
}

fn expand_spanned(
    value: &mut Spanned<String>,
    file: &str,
    what: &str,
    env: &ExpandEnv<'_>,
    ctx: Option<&IndexMap<String, String>>,
    problems: &mut Vec<Diagnostic>,
) {
    match expand_text(&value.value, env, ctx) {
        Ok(expanded) => value.value = expanded,
        Err(missing) => problems.push(diagnostic(file, value.referenced, what, missing)),
    }
}

/// Expands every variable in `doc` in place; returns the final `ctx` values.
pub fn expand(
    doc: &mut PolicyDoc,
    file: &str,
    env: &ExpandEnv<'_>,
) -> Result<IndexMap<String, String>, PolicyError> {
    let mut problems = Vec::new();
    for (key, value) in &mut doc.context {
        if let Some(over) = env.ctx_overrides.get(key) {
            value.value.clone_from(over);
        } else {
            expand_spanned(
                value,
                file,
                &format!("context.{key}"),
                env,
                None,
                &mut problems,
            );
        }
    }
    let mut ctx: IndexMap<String, String> = doc
        .context
        .iter()
        .map(|(k, v)| (k.clone(), v.value.clone()))
        .collect();
    for (key, value) in env.ctx_overrides {
        ctx.entry(key.clone()).or_insert_with(|| value.clone());
    }
    for (server, rules) in &mut doc.servers {
        for (tool, rule) in &mut rules.tools {
            for (param, rule) in &mut rule.value.params {
                let what = format!("servers.{server}.tools.{tool}.params.{param}");
                if let Some(lock) = &mut rule.lock {
                    expand_spanned(
                        lock,
                        file,
                        &format!("{what}.lock"),
                        env,
                        Some(&ctx),
                        &mut problems,
                    );
                }
                for path in rule.allowed_paths.iter_mut().flatten() {
                    expand_spanned(
                        path,
                        file,
                        &format!("{what}.allowed_paths"),
                        env,
                        Some(&ctx),
                        &mut problems,
                    );
                }
            }
        }
        if let Some(roots) = rules
            .client_features
            .as_mut()
            .and_then(|features| features.roots.as_mut())
        {
            for root in &mut roots.expose {
                expand_spanned(
                    root,
                    file,
                    &format!("servers.{server}.client_features.roots.expose"),
                    env,
                    Some(&ctx),
                    &mut problems,
                );
            }
        }
    }
    if problems.is_empty() {
        Ok(ctx)
    } else {
        Err(PolicyError(problems))
    }
}
