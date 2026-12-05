//! TOML host configs (Codex): locate entries with `toml_edit::Document` spans; the
//! edits are [`splice`](crate::hosts::splice)s, so comments and layout survive.

use serde_json::{Map, Value};
use toml_edit::{Document, Item, TableLike};

use crate::hosts::{
    HostError, Seg,
    entry::{EntryKind, ServerEntry},
    splice::{Lit, LocatedArgs, LocatedEntry, Syntax},
};

fn to_json(item: &Item) -> Value {
    match item {
        Item::Value(value) => value_json(value),
        Item::Table(t) => Value::Object(table_map(t)),
        Item::ArrayOfTables(a) => {
            Value::Array(a.iter().map(|t| Value::Object(table_map(t))).collect())
        }
        Item::None => Value::Null,
    }
}

fn value_json(value: &toml_edit::Value) -> Value {
    match value {
        toml_edit::Value::String(s) => Value::String(s.value().clone()),
        toml_edit::Value::Integer(i) => Value::from(*i.value()),
        toml_edit::Value::Float(f) => {
            serde_json::Number::from_f64(*f.value()).map_or(Value::Null, Value::Number)
        }
        toml_edit::Value::Boolean(b) => Value::Bool(*b.value()),
        toml_edit::Value::Datetime(d) => Value::String(d.value().to_string()),
        toml_edit::Value::Array(a) => Value::Array(a.iter().map(value_json).collect()),
        toml_edit::Value::InlineTable(t) => Value::Object(table_map(t)),
    }
}

fn table_map(table: &dyn TableLike) -> Map<String, Value> {
    table
        .iter()
        .map(|(k, v)| (k.to_owned(), to_json(v)))
        .collect()
}

fn lit(item: &Item) -> Option<Lit> {
    let value = item.as_value()?;
    let s = value.as_str()?;
    Some(Lit {
        span: value.span()?,
        value: s.to_owned(),
    })
}

fn entry(name: &str, item: &Item, table: &dyn TableLike, container: &[String]) -> LocatedEntry {
    let syntax = if item.is_table() {
        Syntax::TomlTable
    } else {
        Syntax::TomlInline
    };
    let mut problem = None;
    let command = table.get("command").and_then(|v| {
        let l = lit(v);
        if l.is_none() {
            problem = Some("`command` is not a string".to_owned());
        }
        l
    });
    let args = table.get("args").map(|item| match item.as_array() {
        Some(array) => {
            let items: Vec<Lit> = array
                .iter()
                .filter_map(|v| {
                    Some(Lit {
                        span: v.span()?,
                        value: v.as_str()?.to_owned(),
                    })
                })
                .collect();
            if items.len() != array.len() {
                problem = Some("`args` has non-string values".to_owned());
            }
            LocatedArgs {
                span: array.span().unwrap_or(0..0),
                items,
            }
        }
        None => {
            problem = Some("`args` is not an array".to_owned());
            LocatedArgs {
                span: item.span().unwrap_or(0..0),
                items: Vec::new(),
            }
        }
    });
    let known = [
        "command",
        "args",
        "env",
        "url",
        "http_headers",
        "bearer_token_env_var",
    ];
    let extra: Map<String, Value> = table_map(table)
        .into_iter()
        .filter(|(k, _)| !known.contains(&k.as_str()))
        .collect();
    let url = table.get("url").and_then(lit).map(|l| l.value);
    let kind = match (&command, url) {
        (None, Some(url)) => EntryKind::Remote {
            url,
            transport_type: Some("http".to_owned()),
            headers: table.get("http_headers").and_then(|h| match to_json(h) {
                Value::Object(map) => Some(map),
                _ => None,
            }),
            has_headers_helper: table.get("bearer_token_env_var").is_some(),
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
                env: table.get("env").and_then(|e| match to_json(e) {
                    Value::Object(map) => Some(map),
                    _ => None,
                }),
                extra,
            }
        }
    };
    if (command.is_some() && command.as_ref().is_some_and(|c| c.span.is_empty()))
        || args.as_ref().is_some_and(|a| a.span.is_empty())
    {
        problem = Some("entry location unknown (dotted keys?)".to_owned());
    }
    LocatedEntry {
        container: container.to_vec(),
        entry: ServerEntry {
            name: name.to_owned(),
            kind,
        },
        command,
        args,
        syntax,
        value_span: None,
        problem,
    }
}

/// Every entry under each container.
pub fn read(text: &str, containers: &[Vec<Seg>]) -> Result<Vec<LocatedEntry>, HostError> {
    let doc = Document::parse(text).map_err(|e| HostError::Parse(e.to_string()))?;
    let mut out = Vec::new();
    for container in containers {
        let mut table: &dyn TableLike = doc.as_table();
        let mut resolved = Vec::new();
        let mut found = true;
        for seg in container {
            let next = table.iter().find(|(k, _)| seg.matches(k));
            match next.and_then(|(k, item)| Some((k, item.as_table_like()?))) {
                Some((k, t)) => {
                    resolved.push(k.to_owned());
                    table = t;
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
        for (name, item) in table.iter() {
            if let Some(entry_table) = item.as_table_like() {
                out.push(entry(name, item, entry_table, &resolved));
            }
        }
    }
    Ok(out)
}
