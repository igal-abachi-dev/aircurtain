//! JSON / JSONC host configs: locate entries with the jsonc-parser AST (ranges are byte
//! offsets); the edits themselves are [`splice`](crate::hosts::splice)s, so comments,
//! trailing commas and layout survive.

use jsonc_parser::{
    CollectOptions, CommentCollectionStrategy, ParseOptions, ast, common::Ranged as _, parse_to_ast,
};
use serde_json::{Map, Value};

use crate::hosts::{
    HostError, Seg,
    entry::{EntryKind, ServerEntry},
    splice::{Lit, LocatedArgs, LocatedEntry, Syntax},
};

fn to_json(value: &ast::Value<'_>) -> Value {
    match value {
        ast::Value::StringLit(s) => Value::String(s.value.to_string()),
        ast::Value::NumberLit(n) => serde_json::from_str(n.value).unwrap_or(Value::Null),
        ast::Value::BooleanLit(b) => Value::Bool(b.value),
        ast::Value::NullKeyword(_) => Value::Null,
        ast::Value::Array(a) => Value::Array(a.elements.iter().map(to_json).collect()),
        ast::Value::Object(o) => Value::Object(object_map(o)),
    }
}

fn object_map(object: &ast::Object<'_>) -> Map<String, Value> {
    object
        .properties
        .iter()
        .map(|p| (p.name.as_str().to_owned(), to_json(&p.value)))
        .collect()
}

fn lit(value: &ast::Value<'_>) -> Option<Lit> {
    match value {
        ast::Value::StringLit(s) => Some(Lit {
            span: s.range.start..s.range.end,
            value: s.value.to_string(),
        }),
        _ => None,
    }
}

/// Builds one entry from its object.
fn entry(name: &str, object: &ast::Object<'_>, container: &[String]) -> LocatedEntry {
    let get = |key: &str| {
        object
            .properties
            .iter()
            .find(|p| p.name.as_str() == key)
            .map(|p| &p.value)
    };
    let mut problem = None;
    let command = get("command").and_then(|v| {
        let l = lit(v);
        if l.is_none() {
            problem = Some("`command` is not a string".to_owned());
        }
        l
    });
    let args = match get("args") {
        Some(ast::Value::Array(array)) => {
            let items: Vec<Lit> = array.elements.iter().filter_map(lit).collect();
            if items.len() != array.elements.len() {
                problem = Some("`args` has non-string values".to_owned());
            }
            Some(LocatedArgs {
                span: array.range.start..array.range.end,
                items,
            })
        }
        Some(other) => {
            problem = Some("`args` is not an array".to_owned());
            let range = other.range();
            Some(LocatedArgs {
                span: range.start..range.end,
                items: Vec::new(),
            })
        }
        None => None,
    };
    let known = [
        "command",
        "args",
        "env",
        "url",
        "type",
        "headers",
        "headersHelper",
    ];
    let extra: Map<String, Value> = object_map(object)
        .into_iter()
        .filter(|(k, _)| !known.contains(&k.as_str()))
        .collect();
    let string = |key: &str| get(key).and_then(lit).map(|l| l.value);
    let transport_type = string("type");
    let remote_type = transport_type.as_deref().is_some_and(|t| {
        matches!(
            t,
            "http" | "sse" | "ws" | "streamable-http" | "streamableHttp"
        )
    });
    let kind = match (&command, string("url")) {
        (None, Some(url)) => EntryKind::Remote {
            url,
            transport_type,
            headers: match get("headers") {
                Some(ast::Value::Object(o)) => Some(object_map(o)),
                _ => None,
            },
            has_headers_helper: get("headersHelper").is_some(),
            extra,
        },
        (None, None) if remote_type => EntryKind::Remote {
            url: String::new(),
            transport_type,
            headers: None,
            has_headers_helper: get("headersHelper").is_some(),
            extra,
        },
        _ => {
            if command.is_none() && problem.is_none() {
                problem = Some("no `command` or `url`".to_owned());
            }
            EntryKind::Stdio {
                command: command
                    .as_ref()
                    .map(|c| c.value.clone())
                    .unwrap_or_default(),
                args: args
                    .as_ref()
                    .map(|a| a.items.iter().map(|l| l.value.clone()).collect())
                    .unwrap_or_default(),
                env: match get("env") {
                    Some(ast::Value::Object(o)) => Some(object_map(o)),
                    _ => None,
                },
                extra,
            }
        }
    };
    LocatedEntry {
        container: container.to_vec(),
        entry: ServerEntry {
            name: name.to_owned(),
            kind,
        },
        command,
        args,
        syntax: Syntax::Json,
        value_span: Some(object.range.start..object.range.end),
        problem,
    }
}

/// Every entry under each container (missing containers are skipped).
pub fn read(text: &str, containers: &[Vec<Seg>]) -> Result<Vec<LocatedEntry>, HostError> {
    let parsed = parse_to_ast(
        text,
        &CollectOptions {
            comments: CommentCollectionStrategy::Off,
            tokens: false,
        },
        &ParseOptions::default(),
    )
    .map_err(|e| HostError::Parse(e.to_string()))?;
    let Some(root) = parsed.value else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for container in containers {
        let mut node = &root;
        let mut resolved = Vec::new();
        let mut found = true;
        for seg in container {
            let ast::Value::Object(object) = node else {
                found = false;
                break;
            };
            match object
                .properties
                .iter()
                .find(|p| seg.matches(p.name.as_str()))
            {
                Some(prop) => {
                    resolved.push(prop.name.as_str().to_owned());
                    node = &prop.value;
                }
                None => {
                    found = false;
                    break;
                }
            }
        }
        if !found {
            continue;
        }
        if let ast::Value::Object(servers) = node {
            for prop in &servers.properties {
                if let ast::Value::Object(object) = &prop.value {
                    out.push(entry(prop.name.as_str(), object, &resolved));
                }
            }
        }
    }
    Ok(out)
}
