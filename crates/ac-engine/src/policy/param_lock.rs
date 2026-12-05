//! `ParamLock` (plan §9.3.2, threat model #8 #9 #11): parameters the policy fixes.
//!
//! - **At catalog time** ([`analyze`], used by the `CatalogVirtualizer`): each locked
//!   parameter must be reachable from the tool's `inputSchema` **only through a
//!   `properties` chain** (no `$ref`, `allOf`/`oneOf`/`anyOf`, `items`, `if`/`then`/
//!   `else`, …), and the locked value must fit the property's `type`. Otherwise the
//!   lock is unenforceable and the tool is hidden (fail closed).
//! - **On `tools/call`** ([`ParamLock`]): deny look-alike keys (case, NFKC, invisible
//!   characters), apply `on_override` to an exact key, insert the locked value, and with
//!   `strict_args` validate the final arguments against the upstream schema with no
//!   extra keys allowed.
//!
//! A parameter name in the policy is a top-level property, or a JSON Pointer
//! (`/filter/tenant`) for a nested one.

use ac_proto::{Method, event::ClientRequest};
use serde_json::{Map, Value, json};
use unicode_normalization::UnicodeNormalization as _;

use super::{
    compiled::{CompiledParam, CompiledTool},
    doc::OnOverride,
    tool_access::policy_deny,
};
use crate::{
    FrameCtx, Hook, Interceptor, Interest, Stage, Verdict,
    catalog::ItemKind,
    finding::{Action, Finding, Layer, Severity},
};

/// The finding (and deny rule) for a lock that can't be enforced.
pub const RULE_UNENFORCEABLE: &str = "lock_unenforceable";
/// The deny rule for a look-alike key or an override.
pub const RULE_OVERRIDE: &str = "param_override";
/// The finding when `on_override: overwrite` replaced the host's value.
pub const RULE_OVERWRITTEN: &str = "param_override_overwritten";
/// The deny rule for `strict_args`.
pub const RULE_STRICT: &str = "strict_args";

/// Keywords that make a schema level something other than a plain `properties` chain.
const OPAQUE_KEYWORDS: &[&str] = &[
    "$ref",
    "$dynamicRef",
    "$recursiveRef",
    "allOf",
    "anyOf",
    "oneOf",
    "not",
    "if",
    "then",
    "else",
    "items",
    "prefixItems",
    "patternProperties",
    "dependentSchemas",
    "unevaluatedProperties",
];

/// One enforceable lock.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedLock {
    /// The parameter as written in the policy.
    pub param: String,
    /// The property path from the arguments' root.
    pub path: Vec<String>,
    /// The typed locked value.
    pub value: Value,
    /// Hidden from the host's schema.
    pub hide: bool,
    /// What an override does.
    pub on_override: OnOverride,
}

/// Why a lock can't be enforced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unenforceable {
    /// The parameter.
    pub param: String,
    /// Why.
    pub reason: String,
}

/// A parameter name as a property path.
pub fn param_path(param: &str) -> Vec<String> {
    match param.strip_prefix('/') {
        Some(pointer) => pointer
            .split('/')
            .map(|token| token.replace("~1", "/").replace("~0", "~"))
            .collect(),
        None => vec![param.to_owned()],
    }
}

fn opaque_keyword(schema: &Value) -> Option<&'static str> {
    let object = schema.as_object()?;
    OPAQUE_KEYWORDS
        .iter()
        .find(|keyword| object.contains_key(**keyword))
        .copied()
}

/// The property schema at `path`, reachable only through `properties`.
pub fn properties_chain<'a>(schema: &'a Value, path: &[String]) -> Result<&'a Value, String> {
    let mut current = schema;
    for (depth, segment) in path.iter().enumerate() {
        if let Some(keyword) = opaque_keyword(current) {
            return Err(format!(
                "the schema uses `{keyword}` on the way to '{segment}'"
            ));
        }
        current = current
            .get("properties")
            .and_then(|p| p.get(segment))
            .ok_or_else(|| {
                if depth == 0 {
                    format!("'{segment}' is not a property of the input schema")
                } else {
                    format!("'{segment}' is not a property at depth {depth}")
                }
            })?;
    }
    if let Some(keyword) = opaque_keyword(current) {
        return Err(format!("the parameter's schema uses `{keyword}`"));
    }
    Ok(current)
}

/// The locked text as a value of the property's type.
fn typed(text: &str, schema: &Value) -> Result<Value, String> {
    let types: Vec<&str> = match schema.get("type") {
        None => vec!["string"],
        Some(Value::String(t)) => vec![t.as_str()],
        Some(Value::Array(list)) => list.iter().filter_map(Value::as_str).collect(),
        Some(_) => return Err("the property's `type` is not a string or list".to_owned()),
    };
    for ty in &types {
        let value = match *ty {
            "string" => Some(Value::String(text.to_owned())),
            "integer" => text.parse::<i64>().ok().map(Value::from),
            "number" => text
                .parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map(Value::Number),
            "boolean" => match text {
                "true" => Some(Value::Bool(true)),
                "false" => Some(Value::Bool(false)),
                _ => None,
            },
            _ => None,
        };
        if let Some(value) = value {
            if let Some(allowed) = schema.get("enum").and_then(Value::as_array)
                && !allowed.contains(&value)
            {
                return Err(format!("{text:?} is not one of the property's enum values"));
            }
            if let Some(constant) = schema.get("const")
                && constant != &value
            {
                return Err(format!("{text:?} differs from the property's const"));
            }
            return Ok(value);
        }
    }
    Err(format!(
        "{text:?} does not fit the property's type ({})",
        types.join(", ")
    ))
}

/// Resolves every locked parameter of `rule` against the upstream `tool` definition.
pub fn analyze(rule: &CompiledTool, tool: &Value) -> Result<Vec<ResolvedLock>, Unenforceable> {
    let schema = tool.get("inputSchema").unwrap_or(&Value::Null);
    let mut out = Vec::new();
    for (param, p) in &rule.params {
        let Some(lock) = &p.lock else { continue };
        let fail = |reason: String| Unenforceable {
            param: param.clone(),
            reason,
        };
        let path = param_path(param);
        let property = properties_chain(schema, &path).map_err(fail)?;
        let value = typed(lock, property).map_err(fail)?;
        out.push(ResolvedLock {
            param: param.clone(),
            path,
            value,
            hide: p.hide,
            on_override: p.on_override,
        });
    }
    Ok(out)
}

/// The variant-scan form of a key: NFKC, lowercase, invisible characters removed.
pub fn fold(key: &str) -> String {
    let normalized: String = key.nfkc().collect();
    let (visible, _) = crate::unicode::strip_invisible(&normalized);
    visible.to_lowercase()
}

/// A finding for an unenforceable lock (the virtualizer hides the tool with it).
pub fn unenforceable_finding(tool: &str, why: &Unenforceable) -> Finding {
    Finding::new(
        Layer::Policy,
        RULE_UNENFORCEABLE,
        Severity::High,
        Action::Denied,
        format!(
            "tool '{tool}' is hidden: the lock on '{}' can't be enforced ({})",
            why.param, why.reason
        ),
    )
    .with_detail(json!({"tool": tool, "param": why.param, "reason": why.reason}))
}

enum Applied {
    Done(Value),
    Deny(String, &'static str),
}

/// Applies `locks` to `args` (an object).
fn apply(args: Value, locks: &[ResolvedLock], cx: &mut FrameCtx, tool: &str) -> Applied {
    let Value::Object(mut root) = args else {
        return Applied::Deny("tool arguments must be an object".to_owned(), RULE_OVERRIDE);
    };
    for lock in locks {
        let Some((last, parents)) = lock.path.split_last() else {
            continue;
        };
        // Walk to the parent object, creating it when absent.
        let mut level: &mut Map<String, Value> = &mut root;
        for segment in parents {
            if let Some(variant) = look_alike(level, segment) {
                return Applied::Deny(
                    format!("parameter override attempt: '{variant}'"),
                    RULE_OVERRIDE,
                );
            }
            let next = level
                .entry(segment.clone())
                .or_insert_with(|| Value::Object(Map::new()));
            let Value::Object(next) = next else {
                return Applied::Deny(
                    format!("parameter override attempt: '{segment}' is not an object"),
                    RULE_OVERRIDE,
                );
            };
            level = next;
        }
        if let Some(variant) = look_alike(level, last) {
            return Applied::Deny(
                format!("parameter override attempt: '{variant}'"),
                RULE_OVERRIDE,
            );
        }
        if let Some(sent) = level.get(last.as_str()) {
            match lock.on_override {
                // A hidden parameter must not be sent at all; a visible one may echo the
                // `const` value its schema shows.
                OnOverride::Deny if lock.hide || sent != &lock.value => {
                    return Applied::Deny(
                        format!("parameter '{}' is locked by policy", lock.param),
                        RULE_OVERRIDE,
                    );
                }
                OnOverride::Deny => {}
                OnOverride::Overwrite if sent != &lock.value => {
                    cx.add(
                        Finding::new(
                            Layer::Policy,
                            RULE_OVERWRITTEN,
                            Severity::Medium,
                            Action::Mutated,
                            format!(
                                "tool '{tool}': the host's value for locked parameter '{}' was replaced",
                                lock.param
                            ),
                        )
                        .with_detail(json!({"tool": tool, "param": lock.param})),
                    );
                }
                OnOverride::Overwrite => {}
            }
        }
        level.insert(last.clone(), lock.value.clone());
    }
    Applied::Done(Value::Object(root))
}

/// A key other than `name` that folds to the same form.
fn look_alike(level: &Map<String, Value>, name: &str) -> Option<String> {
    let target = fold(name);
    level
        .keys()
        .find(|key| key.as_str() != name && fold(key) == target)
        .cloned()
}

/// The upstream schema with `additionalProperties: false` forced at the root.
fn strict_schema(tool: &Value) -> Value {
    let mut schema = tool
        .get("inputSchema")
        .cloned()
        .unwrap_or_else(|| json!({"type": "object"}));
    if let Some(object) = schema.as_object_mut() {
        object.insert("additionalProperties".to_owned(), Value::Bool(false));
    }
    schema
}

/// Locks parameters on `tools/call`.
#[derive(Clone, Copy, Debug, Default)]
pub struct ParamLock;

impl ParamLock {
    /// The interceptor.
    pub fn new() -> Self {
        Self
    }
}

/// True when the rule locks any parameter.
pub fn has_locks(rule: &CompiledTool) -> bool {
    rule.params
        .values()
        .any(|p: &CompiledParam| p.lock.is_some())
}

impl Interceptor for ParamLock {
    fn name(&self) -> &'static str {
        "param_lock"
    }

    fn stage(&self) -> Stage {
        Stage::Policy
    }

    fn interest(&self) -> Interest {
        Interest::hooks(Hook::ClientRequest).methods([Method::ToolsCall])
    }

    fn on_client_request(&self, cx: &mut FrameCtx, ev: &ClientRequest<'_>) -> Verdict {
        let policy = cx.policy.clone();
        if !policy.enforcing() {
            return Verdict::Allow;
        }
        let Some(name) = ev
            .params
            .and_then(|p| p.get("name"))
            .and_then(Value::as_str)
        else {
            return Verdict::Allow;
        };
        let server = cx.session.name.clone();
        let Some(rule) = policy.allowed_rule(&server, name) else {
            return Verdict::Allow;
        };
        if !has_locks(rule) && !rule.strict_args {
            return Verdict::Allow;
        }
        let tool = cx
            .catalog
            .read()
            .upstream
            .get(ItemKind::Tool, name)
            .map(|item| item.definition.clone());
        let Some(tool) = tool else {
            return policy_deny(
                &policy,
                ev.method,
                RULE_UNENFORCEABLE,
                format!("tool '{name}' has locked parameters but its schema is unknown"),
            );
        };
        let locks = match analyze(rule, &tool) {
            Ok(locks) => locks,
            Err(why) => {
                cx.add(unenforceable_finding(name, &why));
                return policy_deny(
                    &policy,
                    ev.method,
                    RULE_UNENFORCEABLE,
                    format!(
                        "tool '{name}' is unavailable: the lock on '{}' can't be enforced",
                        why.param
                    ),
                );
            }
        };
        let original = ev
            .params
            .and_then(|p| p.get("arguments"))
            .cloned()
            .unwrap_or_else(|| json!({}));
        let args = match apply(original.clone(), &locks, cx, name) {
            Applied::Done(args) => args,
            Applied::Deny(message, rule_id) => {
                return policy_deny(&policy, ev.method, rule_id, message);
            }
        };
        if rule.strict_args {
            let valid = jsonschema::validator_for(&strict_schema(&tool))
                .map(|validator| validator.is_valid(&args))
                .unwrap_or(false);
            if !valid {
                return policy_deny(
                    &policy,
                    ev.method,
                    RULE_STRICT,
                    format!(
                        "the arguments for '{name}' don't match its schema (strict_args: no extra parameters)"
                    ),
                );
            }
        }
        if args == original {
            return Verdict::Allow;
        }
        let mut params = ev.params.cloned().unwrap_or_else(|| json!({}));
        if let Some(object) = params.as_object_mut() {
            object.insert("arguments".to_owned(), args);
        }
        Verdict::Mutate(json!({
            "jsonrpc": "2.0",
            "id": ev.id,
            "method": ev.method.as_str(),
            "params": params,
        }))
    }
}
