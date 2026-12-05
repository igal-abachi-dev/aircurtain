//! AC-L001 … AC-L012: catalog quality rules (plan §11.4 table).

use std::collections::{BTreeSet, HashMap};

use ac_engine::catalog::{CatalogItem, ItemKind};
use serde_json::Value;

use crate::lint::{LintCtx, LintFinding, LintRule, Severity};

/// A JSON Pointer token (`~` → `~0`, `/` → `~1`).
pub fn pointer_token(name: &str) -> String {
    name.replace('~', "~0").replace('/', "~1")
}

fn description(tool: &CatalogItem) -> &str {
    tool.definition
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn properties(schema: Option<&Value>) -> impl Iterator<Item = (&String, &Value)> {
    schema
        .and_then(|s| s.get("properties"))
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
}

fn input_schema(tool: &CatalogItem) -> Option<&Value> {
    tool.definition.get("inputSchema")
}

/// AC-L001: the whole `tools/list` costs too many tokens.
pub struct TokenTax;

/// Above this many tokens: warn.
pub const TOKEN_TAX_WARN: u64 = 5_000;
/// Above this many tokens: error.
pub const TOKEN_TAX_ERROR: u64 = 15_000;

impl LintRule for TokenTax {
    fn id(&self) -> &'static str {
        "AC-L001"
    }
    fn description(&self) -> &'static str {
        "Total tools/list token tax above budget (warn > 5k, error > 15k tokens)"
    }
    fn default_severity(&self) -> Severity {
        Severity::Warn
    }
    fn check(&self, cx: &LintCtx<'_>) -> Vec<LintFinding> {
        let tools: Vec<&Value> = cx.tools().map(|t| &t.definition).collect();
        let total = cx.tokens.list_tokens(&tools);
        let severity = if total > TOKEN_TAX_ERROR {
            Severity::Error
        } else if total > TOKEN_TAX_WARN {
            Severity::Warn
        } else {
            return Vec::new();
        };
        let mut finding = cx.server_wide(
            self,
            format!(
                "tools/list costs about {total} tokens on every request (budget {TOKEN_TAX_WARN}); hide tools the agent doesn't need with a policy, or shorten descriptions"
            ),
        );
        finding.severity = severity;
        vec![finding]
    }
}

/// AC-L002: one tool costs more than 3× the median.
pub struct TokenOutlier;

impl LintRule for TokenOutlier {
    fn id(&self) -> &'static str {
        "AC-L002"
    }
    fn description(&self) -> &'static str {
        "Per-tool token outlier (more than 3x the median tool)"
    }
    fn default_severity(&self) -> Severity {
        Severity::Warn
    }
    fn check(&self, cx: &LintCtx<'_>) -> Vec<LintFinding> {
        let costs: Vec<(&CatalogItem, u64)> = cx
            .tools()
            .map(|t| (t, cx.tokens.tool_tokens(&t.definition)))
            .collect();
        if costs.len() < 3 {
            return Vec::new();
        }
        let mut sorted: Vec<u64> = costs.iter().map(|(_, c)| *c).collect();
        sorted.sort_unstable();
        let median = sorted.get(sorted.len() / 2).copied().unwrap_or_default();
        costs
            .into_iter()
            .filter(|(_, cost)| *cost > median.saturating_mul(3))
            .map(|(tool, cost)| {
                cx.at(
                    self,
                    ItemKind::Tool,
                    &tool.key,
                    None,
                    format!("costs about {cost} tokens, more than 3x the median tool ({median})"),
                )
            })
            .collect()
    }
}

/// AC-L003: description missing, under 20 or over 1024 characters.
pub struct DescriptionLength;

impl LintRule for DescriptionLength {
    fn id(&self) -> &'static str {
        "AC-L003"
    }
    fn description(&self) -> &'static str {
        "Description missing, under 20 chars, or over 1024 chars"
    }
    fn default_severity(&self) -> Severity {
        Severity::Warn
    }
    fn check(&self, cx: &LintCtx<'_>) -> Vec<LintFinding> {
        cx.tools()
            .filter_map(|tool| {
                let text = description(tool).trim();
                let chars = text.chars().count();
                let message = if text.is_empty() {
                    "has no description; the model picks tools by their descriptions".to_owned()
                } else if chars < 20 {
                    format!("description is only {chars} characters; say what it does and when to use it")
                } else if chars > 1024 {
                    format!("description is {chars} characters (over 1024); move detail into parameter descriptions")
                } else {
                    return None;
                };
                Some(cx.at(self, ItemKind::Tool, &tool.key, Some("/description"), message))
            })
            .collect()
    }
}

/// AC-L004: a parameter without a description.
pub struct ParamDescription;

impl LintRule for ParamDescription {
    fn id(&self) -> &'static str {
        "AC-L004"
    }
    fn description(&self) -> &'static str {
        "Parameter without a description"
    }
    fn default_severity(&self) -> Severity {
        Severity::Warn
    }
    fn check(&self, cx: &LintCtx<'_>) -> Vec<LintFinding> {
        let mut out = Vec::new();
        for tool in cx.tools() {
            for (name, schema) in properties(input_schema(tool)) {
                let described = schema
                    .get("description")
                    .and_then(Value::as_str)
                    .is_some_and(|d| !d.trim().is_empty());
                if !described {
                    out.push(cx.at(
                        self,
                        ItemKind::Tool,
                        &tool.key,
                        Some(&format!("/inputSchema/properties/{}", pointer_token(name))),
                        format!("parameter {name} has no description"),
                    ));
                }
            }
        }
        out
    }
}

/// Whether a parameter name looks like an identifier.
fn id_like(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "id"
        || lower.ends_with("_id")
        || lower.ends_with("-id")
        || name.ends_with("Id")
        || name.ends_with("ID")
        || lower.ends_with("uuid")
        || lower.ends_with("_key")
}

fn schema_type(schema: &Value) -> Vec<&str> {
    match schema.get("type") {
        Some(Value::String(t)) => vec![t.as_str()],
        Some(Value::Array(ts)) => ts.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

/// AC-L005: unconstrained parameters.
pub struct Unconstrained;

impl LintRule for Unconstrained {
    fn id(&self) -> &'static str {
        "AC-L005"
    }
    fn description(&self) -> &'static str {
        "Unconstrained params (ID-like strings without enum/pattern/maxLength; numbers without bounds)"
    }
    fn default_severity(&self) -> Severity {
        Severity::Info
    }
    fn check(&self, cx: &LintCtx<'_>) -> Vec<LintFinding> {
        let mut out = Vec::new();
        for tool in cx.tools() {
            for (name, schema) in properties(input_schema(tool)) {
                let types = schema_type(schema);
                let has = |k: &str| schema.get(k).is_some();
                let message = if types.contains(&"string")
                    && id_like(name)
                    && !(has("enum")
                        || has("pattern")
                        || has("maxLength")
                        || has("format")
                        || has("const"))
                {
                    format!("{name} looks like an identifier but has no enum, pattern or maxLength")
                } else if (types.contains(&"number") || types.contains(&"integer"))
                    && !(has("minimum")
                        || has("maximum")
                        || has("exclusiveMinimum")
                        || has("exclusiveMaximum")
                        || has("enum")
                        || has("const"))
                {
                    format!("{name} is a number without minimum or maximum")
                } else {
                    continue;
                };
                out.push(cx.at(
                    self,
                    ItemKind::Tool,
                    &tool.key,
                    Some(&format!("/inputSchema/properties/{}", pointer_token(name))),
                    message,
                ));
            }
        }
        out
    }
}

/// Words of `text`, lowercased; `snake_case` and `camelCase` split.
fn words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut prev_lower = false;
    for c in text.chars() {
        if c.is_alphanumeric() {
            if c.is_uppercase() && prev_lower && !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            prev_lower = c.is_lowercase() || c.is_ascii_digit();
            current.extend(c.to_lowercase());
        } else {
            prev_lower = false;
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// Word 3-shingles of `text` (the whole word list when shorter).
pub fn shingles(text: &str) -> BTreeSet<String> {
    let words = words(text);
    if words.len() < 3 {
        return std::iter::once(words.join(" "))
            .filter(|s| !s.is_empty())
            .collect();
    }
    words.windows(3).map(|w| w.join(" ")).collect()
}

/// The Jaccard index of two shingle sets.
pub fn jaccard(a: &BTreeSet<String>, b: &BTreeSet<String>) -> f64 {
    let union = a.union(b).count();
    if union == 0 {
        return 0.0;
    }
    let inter = a.intersection(b).count();
    inter as f64 / union as f64
}

/// AC-L006: two tools that read alike.
pub struct Overlap;

/// The similarity at or above which two tools are flagged.
pub const OVERLAP_THRESHOLD: f64 = 0.8;

impl LintRule for Overlap {
    fn id(&self) -> &'static str {
        "AC-L006"
    }
    fn description(&self) -> &'static str {
        "Ambiguous or overlapping tools (3-shingle Jaccard similarity of name + description >= 0.8)"
    }
    fn default_severity(&self) -> Severity {
        Severity::Warn
    }
    fn check(&self, cx: &LintCtx<'_>) -> Vec<LintFinding> {
        let tools: Vec<(&CatalogItem, BTreeSet<String>)> = cx
            .tools()
            .map(|t| (t, shingles(&format!("{} {}", t.key, description(t)))))
            .collect();
        let mut out = Vec::new();
        for (i, (a, sa)) in tools.iter().enumerate() {
            for (b, sb) in tools.iter().skip(i + 1) {
                let similarity = jaccard(sa, sb);
                if similarity >= OVERLAP_THRESHOLD {
                    out.push(cx.at(
                        self,
                        ItemKind::Tool,
                        &b.key,
                        None,
                        format!(
                            "reads like {} (similarity {similarity:.2}); the model may pick the wrong one. Make the descriptions say when to use which",
                            a.key
                        ),
                    ));
                }
            }
        }
        out
    }
}

fn valid_name(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn name_key(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, '_' | '-' | '.'))
        .flat_map(char::to_lowercase)
        .collect()
}

/// AC-L007: invalid or near-duplicate names.
pub struct ToolName;

impl LintRule for ToolName {
    fn id(&self) -> &'static str {
        "AC-L007"
    }
    fn description(&self) -> &'static str {
        "Name violates ^[A-Za-z0-9_.-]{1,128}$, or near-duplicate names"
    }
    fn default_severity(&self) -> Severity {
        Severity::Error
    }
    fn check(&self, cx: &LintCtx<'_>) -> Vec<LintFinding> {
        let mut out = Vec::new();
        let mut seen: HashMap<String, &str> = HashMap::new();
        for tool in cx.tools() {
            if !valid_name(&tool.key) {
                out.push(cx.at(
                    self,
                    ItemKind::Tool,
                    &tool.key,
                    Some("/name"),
                    "name must match ^[A-Za-z0-9_.-]{1,128}$",
                ));
            }
            let key = name_key(&tool.key);
            if let Some(first) = seen.get(&key) {
                out.push(cx.at(
                    self,
                    ItemKind::Tool,
                    &tool.key,
                    Some("/name"),
                    format!("name differs from {first} only in case or separators"),
                ));
            } else {
                seen.insert(key, &tool.key);
            }
        }
        out
    }
}

/// AC-L008: invalid schemas.
pub struct InvalidSchema;

impl InvalidSchema {
    fn schema_problems(field: &str, schema: &Value) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let at = |p: &str| format!("/{field}{p}");
        if let Err(error) = jsonschema::draft202012::meta::validate(schema) {
            out.push((
                at(&error.instance_path().to_string()),
                format!("{field} is not valid JSON Schema 2020-12: {error}"),
            ));
            return out;
        }
        if let Err(error) = jsonschema::draft202012::new(schema) {
            out.push((at(""), format!("{field} does not compile: {error}")));
        }
        if field == "inputSchema" && schema.get("type").and_then(Value::as_str) != Some("object") {
            out.push((at("/type"), "inputSchema must have type: object".to_owned()));
        }
        let props = schema.get("properties").and_then(Value::as_object);
        if let Some(required) = schema.get("required").and_then(Value::as_array) {
            for (i, name) in required.iter().enumerate() {
                let Some(name) = name.as_str() else { continue };
                if !props.is_some_and(|p| p.contains_key(name)) {
                    out.push((
                        at(&format!("/required/{i}")),
                        format!("required {name:?} is not in properties"),
                    ));
                }
            }
        }
        if field == "inputSchema"
            && let Err(error) = ac_proto::headers::mirrored_params(schema)
        {
            out.push((at(""), format!("invalid x-mcp-header: {error}")));
        }
        out
    }
}

impl LintRule for InvalidSchema {
    fn id(&self) -> &'static str {
        "AC-L008"
    }
    fn description(&self) -> &'static str {
        "Invalid schema (2020-12 meta-validation), required not in properties, invalid x-mcp-header"
    }
    fn default_severity(&self) -> Severity {
        Severity::Error
    }
    fn check(&self, cx: &LintCtx<'_>) -> Vec<LintFinding> {
        let mut out = Vec::new();
        for tool in cx.tools() {
            for field in ["inputSchema", "outputSchema"] {
                let Some(schema) = tool.definition.get(field) else {
                    if field == "inputSchema" {
                        out.push(cx.at(
                            self,
                            ItemKind::Tool,
                            &tool.key,
                            None,
                            "has no inputSchema",
                        ));
                    }
                    continue;
                };
                for (pointer, message) in Self::schema_problems(field, schema) {
                    out.push(cx.at(self, ItemKind::Tool, &tool.key, Some(&pointer), message));
                }
            }
        }
        out
    }
}

/// Name prefixes that suggest a side effect.
pub const MUTATING_PREFIXES: [&str; 8] = [
    "delete_", "drop_", "remove_", "send_", "write_", "update_", "create_", "exec",
];

/// AC-L009: a mutating-sounding name without behaviour hints.
pub struct MutatingHints;

impl LintRule for MutatingHints {
    fn id(&self) -> &'static str {
        "AC-L009"
    }
    fn description(&self) -> &'static str {
        "Mutating-sounding name without destructiveHint/readOnlyHint"
    }
    fn default_severity(&self) -> Severity {
        Severity::Warn
    }
    fn check(&self, cx: &LintCtx<'_>) -> Vec<LintFinding> {
        cx.tools()
            .filter(|tool| {
                let lower = tool.key.to_ascii_lowercase();
                MUTATING_PREFIXES.iter().any(|p| lower.starts_with(p))
            })
            .filter(|tool| {
                let annotations = tool.definition.get("annotations");
                let hinted = |k: &str| annotations.and_then(|a| a.get(k)).is_some_and(Value::is_boolean);
                !(hinted("destructiveHint") || hinted("readOnlyHint"))
            })
            .map(|tool| {
                cx.at(
                    self,
                    ItemKind::Tool,
                    &tool.key,
                    Some("/annotations"),
                    "sounds like it changes something but has no destructiveHint or readOnlyHint annotation",
                )
            })
            .collect()
    }
}

/// The deepest property nesting below `schema` (a flat object is 1).
fn depth(schema: &Value) -> usize {
    let mut deepest = 0;
    if let Some(props) = schema.get("properties").and_then(Value::as_object) {
        for child in props.values() {
            deepest = deepest.max(1 + depth(child));
        }
    }
    if let Some(items) = schema.get("items") {
        deepest = deepest.max(1 + depth(items));
    }
    deepest
}

fn big_enums(schema: &Value, pointer: &str, out: &mut Vec<(String, usize)>) {
    if let Some(values) = schema.get("enum").and_then(Value::as_array)
        && values.len() > 50
    {
        out.push((pointer.to_owned(), values.len()));
    }
    if let Some(props) = schema.get("properties").and_then(Value::as_object) {
        for (name, child) in props {
            big_enums(
                child,
                &format!("{pointer}/properties/{}", pointer_token(name)),
                out,
            );
        }
    }
    if let Some(items) = schema.get("items") {
        big_enums(items, &format!("{pointer}/items"), out);
    }
}

/// AC-L010: an enum over 50 values, or nesting deeper than 5.
pub struct SchemaSize;

impl LintRule for SchemaSize {
    fn id(&self) -> &'static str {
        "AC-L010"
    }
    fn description(&self) -> &'static str {
        "Enum over 50 values, or schema nesting deeper than 5"
    }
    fn default_severity(&self) -> Severity {
        Severity::Info
    }
    fn check(&self, cx: &LintCtx<'_>) -> Vec<LintFinding> {
        let mut out = Vec::new();
        for tool in cx.tools() {
            let Some(schema) = input_schema(tool) else {
                continue;
            };
            let mut enums = Vec::new();
            big_enums(schema, "/inputSchema", &mut enums);
            for (pointer, n) in enums {
                out.push(cx.at(
                    self,
                    ItemKind::Tool,
                    &tool.key,
                    Some(&pointer),
                    format!(
                        "enum has {n} values (over 50); consider a free-form field with validation"
                    ),
                ));
            }
            let nesting = depth(schema);
            if nesting > 5 {
                out.push(cx.at(
                    self,
                    ItemKind::Tool,
                    &tool.key,
                    Some("/inputSchema"),
                    format!("schema nests {nesting} levels deep (over 5)"),
                ));
            }
        }
        out
    }
}

/// AC-L011: structured output without an `outputSchema`.
///
/// A catalog doesn't show results, so the rule reads the description: one that says the
/// tool returns JSON or an object, without an `outputSchema`, is flagged.
pub struct OutputSchema;

impl LintRule for OutputSchema {
    fn id(&self) -> &'static str {
        "AC-L011"
    }
    fn description(&self) -> &'static str {
        "Structured output without outputSchema"
    }
    fn default_severity(&self) -> Severity {
        Severity::Info
    }
    fn check(&self, cx: &LintCtx<'_>) -> Vec<LintFinding> {
        cx.tools()
            .filter(|tool| tool.definition.get("outputSchema").is_none())
            .filter(|tool| {
                let words = words(description(tool));
                let returns = words
                    .iter()
                    .position(|w| matches!(w.as_str(), "returns" | "return" | "outputs" | "responds"));
                returns.is_some_and(|at| {
                    words.iter().skip(at).any(|w| {
                        matches!(w.as_str(), "json" | "object" | "objects" | "structured")
                    })
                })
            })
            .map(|tool| {
                cx.at(
                    self,
                    ItemKind::Tool,
                    &tool.key,
                    None,
                    "describes structured output but has no outputSchema; add one so clients can validate structuredContent",
                )
            })
            .collect()
    }
}

/// AC-L012: more than 40 tools.
pub struct TooManyTools;

impl LintRule for TooManyTools {
    fn id(&self) -> &'static str {
        "AC-L012"
    }
    fn description(&self) -> &'static str {
        "Over 40 tools: suggest virtualization via policy"
    }
    fn default_severity(&self) -> Severity {
        Severity::Info
    }
    fn check(&self, cx: &LintCtx<'_>) -> Vec<LintFinding> {
        let n = cx.tools().count();
        if n <= 40 {
            return Vec::new();
        }
        vec![cx.server_wide(
            self,
            format!("lists {n} tools (over 40); expose only what the agent needs with a policy allowlist (aircurtain policy scaffold)"),
        )]
    }
}
