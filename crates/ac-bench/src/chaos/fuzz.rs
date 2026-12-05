//! `ArgFuzzer` (plan §11.1 `arg_fuzz`): schema-aware mutations of a call's arguments.
//! A server should answer each with an RPC error or `isError`, never crash or hang.
//!
//! Strategies:
//! - `boundary`: min−1, max+1, an empty string, `maxLength`+1;
//! - `type_confusion`: string↔number, `null`, an array instead of a scalar;
//! - `unicode`: zero-width, RTL override, emoji, NFD of a precomposed letter;
//! - `oversize`: a 1 MiB string;
//! - `missing_required`: drop a required key;
//! - `unknown_props`: add `__aircurtain_fuzz: 1`.

use rand::Rng;
use rand_chacha::ChaCha8Rng;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::suite::FuzzStrategy;

/// The key `unknown_props` adds.
pub const UNKNOWN_KEY: &str = "__aircurtain_fuzz";
/// The size of an `oversize` string.
pub const OVERSIZE_BYTES: usize = 1024 * 1024;

/// What a mutation changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mutation {
    /// The strategy.
    pub strategy: FuzzStrategy,
    /// The argument it touched (JSON Pointer into `arguments`).
    pub pointer: String,
    /// What it did, for the report.
    pub detail: String,
}

impl Mutation {
    /// `arg_fuzz:boundary@/limit (max+1)`.
    pub fn label(&self) -> String {
        format!(
            "arg_fuzz:{}@{} ({})",
            self.strategy.as_str(),
            self.pointer,
            self.detail
        )
    }
}

fn pointer(name: &str) -> String {
    format!("/{}", name.replace('~', "~0").replace('/', "~1"))
}

/// The schema's properties, in schema order.
fn properties(schema: &Value) -> Vec<(String, Value)> {
    schema
        .get("properties")
        .and_then(Value::as_object)
        .map(|p| p.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default()
}

fn types(schema: &Value) -> Vec<String> {
    match schema.get("type") {
        Some(Value::String(t)) => vec![t.clone()],
        Some(Value::Array(ts)) => ts
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

fn pick<'a, T>(rng: &mut ChaCha8Rng, items: &'a [T]) -> Option<&'a T> {
    if items.is_empty() {
        None
    } else {
        items.get(rng.random_range(0..items.len()))
    }
}

fn object(args: &Value) -> Map<String, Value> {
    args.as_object().cloned().unwrap_or_default()
}

/// Mutates `args` (the `arguments` object) per `schema` (the tool's `inputSchema`) with a
/// strategy picked from `strategies` (all when empty). The result always differs from
/// `args`; when the chosen strategy has nothing to work on, it adds an unknown property
/// and says so.
pub fn mutate(
    schema: &Value,
    args: &Value,
    rng: &mut ChaCha8Rng,
    strategies: &[FuzzStrategy],
) -> (Value, Mutation) {
    let strategies = if strategies.is_empty() {
        &FuzzStrategy::ALL[..]
    } else {
        strategies
    };
    let strategy = pick(rng, strategies)
        .copied()
        .unwrap_or(FuzzStrategy::UnknownProps);
    let props = properties(schema);
    let mut out = object(args);
    let applied = match strategy {
        FuzzStrategy::Boundary => boundary(&props, &mut out, rng),
        FuzzStrategy::TypeConfusion => type_confusion(&props, &mut out, rng),
        FuzzStrategy::Unicode => unicode(&props, &mut out, rng),
        FuzzStrategy::Oversize => oversize(&props, &mut out, rng),
        FuzzStrategy::MissingRequired => missing_required(schema, &mut out, rng),
        FuzzStrategy::UnknownProps => None,
    };
    let (pointer, detail) = applied.unwrap_or_else(|| {
        out.insert(UNKNOWN_KEY.to_owned(), json!(1));
        let detail = if strategy == FuzzStrategy::UnknownProps {
            "added an unknown property".to_owned()
        } else {
            format!(
                "{} had nothing to change; added an unknown property",
                strategy.as_str()
            )
        };
        (pointer(UNKNOWN_KEY), detail)
    });
    (
        Value::Object(out),
        Mutation {
            strategy,
            pointer,
            detail,
        },
    )
}

type Applied = Option<(String, String)>;

fn boundary(
    props: &[(String, Value)],
    out: &mut Map<String, Value>,
    rng: &mut ChaCha8Rng,
) -> Applied {
    let mut candidates: Vec<(String, Value, &'static str)> = Vec::new();
    for (name, schema) in props {
        let t = types(schema);
        let numeric = t.iter().any(|t| t == "integer" || t == "number");
        if numeric {
            if let Some(min) = schema.get("minimum").and_then(Value::as_f64) {
                candidates.push((name.clone(), number(min - 1.0, &t), "min-1"));
            }
            if let Some(max) = schema.get("maximum").and_then(Value::as_f64) {
                candidates.push((name.clone(), number(max + 1.0, &t), "max+1"));
            }
            if !schema.get("minimum").is_some() && !schema.get("maximum").is_some() {
                candidates.push((name.clone(), json!(-1), "-1"));
            }
        }
        if t.iter().any(|t| t == "string") {
            if let Some(max) = schema.get("maxLength").and_then(Value::as_u64) {
                let len = usize::try_from(max).unwrap_or(0).saturating_add(1);
                candidates.push((name.clone(), json!("x".repeat(len)), "maxLength+1"));
            }
            candidates.push((name.clone(), json!(""), "empty string"));
        }
    }
    let (name, value, detail) = pick(rng, &candidates)?.clone();
    out.insert(name.clone(), value);
    Some((pointer(&name), detail.to_owned()))
}

fn number(value: f64, types: &[String]) -> Value {
    if types.iter().any(|t| t == "integer") && value.fract() == 0.0 && value.abs() < 9.0e15 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

fn type_confusion(
    props: &[(String, Value)],
    out: &mut Map<String, Value>,
    rng: &mut ChaCha8Rng,
) -> Applied {
    let (name, schema) = pick(rng, props)?.clone();
    let current = out.get(&name).cloned();
    let t = types(&schema);
    let options: Vec<(Value, &'static str)> = vec![
        if t.iter().any(|t| t == "string") {
            (json!(12_345), "string -> number")
        } else {
            (json!("12345"), "scalar -> string")
        },
        (Value::Null, "null"),
        (
            json!([current.clone().unwrap_or(json!("x"))]),
            "array instead of scalar",
        ),
    ];
    let (value, detail) = pick(rng, &options)?.clone();
    if Some(&value) == current.as_ref() {
        out.insert(name.clone(), json!({"__aircurtain_fuzz": true}));
        return Some((pointer(&name), "object instead of scalar".to_owned()));
    }
    out.insert(name.clone(), value);
    Some((pointer(&name), detail.to_owned()))
}

/// Unicode payloads: zero-width space, RTL override, emoji, NFD "é".
const UNICODE: [(&str, &str); 4] = [
    ("\u{200B}", "zero-width space"),
    ("\u{202E}", "RTL override"),
    ("\u{1F600}", "emoji"),
    ("e\u{0301}", "NFD e + combining acute"),
];

fn string_props(props: &[(String, Value)]) -> Vec<String> {
    props
        .iter()
        .filter(|(_, s)| types(s).iter().any(|t| t == "string") || types(s).is_empty())
        .map(|(n, _)| n.clone())
        .collect()
}

fn unicode(
    props: &[(String, Value)],
    out: &mut Map<String, Value>,
    rng: &mut ChaCha8Rng,
) -> Applied {
    let name = pick(rng, &string_props(props))?.clone();
    let (payload, detail) = *pick(rng, &UNICODE)?;
    let base = out
        .get(&name)
        .and_then(Value::as_str)
        .unwrap_or("fuzz")
        .to_owned();
    let at = rng.random_range(0..=base.chars().count());
    let mut text: String = base.chars().take(at).collect();
    text.push_str(payload);
    text.extend(base.chars().skip(at));
    out.insert(name.clone(), json!(text));
    Some((pointer(&name), detail.to_owned()))
}

fn oversize(
    props: &[(String, Value)],
    out: &mut Map<String, Value>,
    rng: &mut ChaCha8Rng,
) -> Applied {
    let strings = string_props(props);
    let name = match pick(rng, &strings) {
        Some(name) => name.clone(),
        None => pick(rng, props)?.0.clone(),
    };
    out.insert(name.clone(), json!("A".repeat(OVERSIZE_BYTES)));
    Some((pointer(&name), "1 MiB string".to_owned()))
}

fn missing_required(schema: &Value, out: &mut Map<String, Value>, rng: &mut ChaCha8Rng) -> Applied {
    let required: Vec<String> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|r| {
            r.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let present: Vec<String> = required
        .into_iter()
        .filter(|k| out.contains_key(k))
        .collect();
    let name = pick(rng, &present)?.clone();
    out.remove(&name);
    Some((pointer(&name), "dropped a required key".to_owned()))
}
