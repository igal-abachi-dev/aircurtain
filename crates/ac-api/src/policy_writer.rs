//! `PolicyWriter` (plan §9.3.4, §15.8, ADR-0003): comment-preserving edits to
//! `mcp-policy.yaml` from the UI and `policy scaffold`.
//!
//! The YAML is never re-serialized. Each op becomes a minimal text splice:
//! - an indentation-aware line scanner walks the block-style key path
//!   (`servers` → server → `tools` → tool → …);
//! - missing keys are inserted at the end of their parent block, with the file's
//!   indentation;
//! - when the path reaches an inline value (`query: { allow: false }`), that one value is
//!   re-emitted as flow YAML; a single-line flow value can't hold a comment, so nothing
//!   is lost.
//!
//! The result is re-parsed and compared with "old document + op" on the semantic
//! (location-free) form; any mismatch, or a shape the scanner won't touch (multi-line
//! flow, anchors, block values where a scalar goes), yields a [`Preview::Snippet`] to
//! paste by hand instead. [`apply`] writes only if the file still hashes to the preview's
//! `base_sha` (compare-and-swap), after a backup, atomically.

use std::path::{Path, PathBuf};

use ac_engine::{
    fsutil,
    policy::{
        doc::{ParamRule, ServerPolicy, ToolRule},
        load_str,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

/// One edit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(tag = "op", rename_all = "snake_case")]
#[ts(export)]
pub enum PolicyOp {
    /// `servers.<server>.tools.<tool>.allow: true`.
    AllowTool {
        /// The server.
        server: String,
        /// The tool.
        tool: String,
    },
    /// `servers.<server>.tools.<tool>.allow: false`.
    DenyTool {
        /// The server.
        server: String,
        /// The tool.
        tool: String,
    },
    /// `servers.<server>.tools.<tool>.params.<param>: { lock: <value>, hide: <hide> }`.
    LockParam {
        /// The server.
        server: String,
        /// The tool.
        tool: String,
        /// The parameter (a name, or a JSON pointer starting with `/`).
        param: String,
        /// The locked value (may use `${ctx:…}`, `${env:…}`).
        value: String,
        /// Remove it from the schema the host sees.
        hide: bool,
    },
    /// Appends `{ id, rule, message }` to `servers.<server>.tools.<tool>.when`.
    AddCelRule {
        /// The server.
        server: String,
        /// The tool.
        tool: String,
        /// The rule id.
        id: String,
        /// The CEL expression.
        rule: String,
        /// The deny message.
        #[serde(default)]
        message: Option<String>,
    },
    /// Adds `servers.<server>` with `block_yaml` as its body (comments kept).
    AddServer {
        /// The server.
        server: String,
        /// The body, unindented (`tools:` …).
        block_yaml: String,
    },
}

/// What a preview produced.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export)]
pub enum Preview {
    /// A surgical patch.
    Patch {
        /// The whole new file.
        new_text: String,
        /// A unified diff.
        diff: String,
        /// SHA-256 (hex) of the text the patch applies to.
        base_sha: String,
    },
    /// No safe splice: YAML to paste by hand.
    Snippet {
        /// The YAML.
        yaml: String,
        /// Why.
        reason: String,
        /// SHA-256 (hex) of the current text.
        base_sha: String,
    },
}

/// Why a write failed.
#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    /// The file changed since the preview (HTTP 409).
    #[error("the policy file changed on disk since the preview (now {current})")]
    Conflict {
        /// Its hash now.
        current: String,
    },
    /// The ops can't be applied surgically.
    #[error("no safe edit: {0}")]
    NotSurgical(String),
    /// An op is invalid (for example an existing server for `AddServer`).
    #[error("{0}")]
    Invalid(String),
    /// Reading, backing up or writing failed.
    #[error("{0}")]
    Io(String),
}

/// SHA-256 of `text`, hex.
pub fn sha_hex(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

// ---------------------------------------------------------------------------------------
// Flow YAML emitter.

fn plain_ok(s: &str) -> bool {
    let reserved = [
        "true", "false", "null", "yes", "no", "on", "off", "y", "n", "~",
    ];
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'/' | b'-'))
        && !s.starts_with(['-', '.'])
        && !reserved.iter().any(|r| r.eq_ignore_ascii_case(s))
        && s.parse::<f64>().is_err()
}

/// A YAML scalar for `s`: plain when unambiguous, else quoted.
pub fn scalar(s: &str) -> String {
    if plain_ok(s) {
        s.to_owned()
    } else if s.chars().any(char::is_control) {
        // JSON escapes are valid YAML double-quoted escapes.
        serde_json::to_string(s).unwrap_or_default()
    } else {
        format!("'{}'", s.replace('\'', "''"))
    }
}

/// `value` as one line of flow YAML.
pub fn flow(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => scalar(s),
        Value::Array(items) if items.is_empty() => "[]".to_owned(),
        Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(flow).collect();
            format!("[{}]", inner.join(", "))
        }
        Value::Object(map) if map.is_empty() => "{}".to_owned(),
        Value::Object(map) => {
            let inner: Vec<String> = map
                .iter()
                .map(|(k, v)| format!("{}: {}", scalar(k), flow(v)))
                .collect();
            format!("{{ {} }}", inner.join(", "))
        }
    }
}

// ---------------------------------------------------------------------------------------
// Line scanner.

#[derive(Clone, Debug)]
struct Line {
    /// Byte offset of the line start.
    start: usize,
    /// Byte offset just past the line's text (before `\r\n` / `\n`).
    end: usize,
    /// Byte offset of the next line.
    next: usize,
    indent: usize,
    /// Content without indentation and trailing comment; `None` for blank/comment lines.
    content: Option<(usize, usize)>,
}

/// The line returned for an index the scanner never produced.
const NO_LINE: Line = Line {
    start: 0,
    end: 0,
    next: 0,
    indent: 0,
    content: None,
};

fn strip_comment(text: &str) -> &str {
    // A `#` starts a comment at the line start or after whitespace, outside quotes.
    let bytes = text.as_bytes();
    let (mut single, mut double) = (false, false);
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        match b {
            b'\'' if !double => single = !single,
            b'"' if !single => double = !double,
            b'\\' if double => i += 1,
            b'#' if !single
                && !double
                && (i == 0 || bytes.get(i - 1).is_some_and(u8::is_ascii_whitespace)) =>
            {
                return text.get(..i).unwrap_or_default().trim_end();
            }
            _ => {}
        }
        i += 1;
    }
    text.trim_end()
}

fn scan(text: &str) -> Vec<Line> {
    let mut out = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let rest = text.get(start..).unwrap_or_default();
        let (len, next) = match rest.find('\n') {
            Some(i) => (i, start + i + 1),
            None => (rest.len(), text.len()),
        };
        let raw = rest.get(..len).unwrap_or_default();
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let indent = raw.len() - raw.trim_start_matches(' ').len();
        let body = strip_comment(&raw[indent..]);
        let content = (!body.is_empty()).then(|| (start + indent, start + indent + body.len()));
        out.push(Line {
            start,
            end: start + raw.len(),
            next,
            indent,
            content,
        });
        start = next;
    }
    out
}

/// A `key:` line: the key and the byte offset (in `text`) where the value starts.
fn key_of(text: &str, line: &Line) -> Option<(String, usize, usize)> {
    let (from, to) = line.content?;
    let body = text.get(from..to).unwrap_or_default();
    if body.starts_with("- ") || body == "-" {
        return None;
    }
    let (key, after) = if let Some(rest) = body.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = rest.char_indices();
        let mut close = None;
        while let Some((i, c)) = chars.next() {
            match c {
                '\\' => {
                    if let Some((_, e)) = chars.next() {
                        out.push(match e {
                            'n' => '\n',
                            't' => '\t',
                            other => other,
                        });
                    }
                }
                '"' => {
                    close = Some(i);
                    break;
                }
                c => out.push(c),
            }
        }
        (out, 1 + close? + 1)
    } else if let Some(rest) = body.strip_prefix('\'') {
        let mut out = String::new();
        let mut i = 0;
        let bytes = rest.as_bytes();
        let close = loop {
            let c = *bytes.get(i)?;
            if c == b'\'' {
                if bytes.get(i + 1) == Some(&b'\'') {
                    out.push('\'');
                    i += 2;
                    continue;
                }
                break i;
            }
            let ch = rest[i..].chars().next()?;
            out.push(ch);
            i += ch.len_utf8();
        };
        (out, 1 + close + 1)
    } else {
        let mut at = None;
        for (i, c) in body.char_indices() {
            if c == ':' && body[i + 1..].chars().next().is_none_or(char::is_whitespace) {
                at = Some(i);
                break;
            }
        }
        let at = at?;
        (body[..at].trim_end().to_owned(), at)
    };
    let tail = &body[after..];
    let tail = tail.strip_prefix(':')?;
    if !(tail.is_empty() || tail.starts_with(char::is_whitespace)) {
        return None;
    }
    let value_from = from + after + 1 + (tail.len() - tail.trim_start().len());
    Some((key, value_from, to))
}

/// A mapping node in the block structure.
#[derive(Clone, Copy, Debug)]
struct Node {
    /// The key line (`None` for the document root).
    line: Option<usize>,
    indent: isize,
}

struct Doc<'t> {
    text: &'t str,
    lines: Vec<Line>,
    unit: usize,
}

impl<'t> Doc<'t> {
    /// Line `i` (indexes come from the scanner; [`NO_LINE`] guards the impossible).
    fn line(&self, i: usize) -> &Line {
        self.lines.get(i).unwrap_or(&NO_LINE)
    }

    fn new(text: &'t str) -> Result<Self, WriteError> {
        let lines = scan(text);
        for line in &lines {
            if let Some((from, to)) = line.content {
                let body = text.get(from..to).unwrap_or_default();
                if body.starts_with(['&', '*', '!', '%']) || body == "---" || body == "..." {
                    return Err(WriteError::NotSurgical(
                        "the file uses YAML anchors, tags or document markers".to_owned(),
                    ));
                }
                if line.indent == 0 && body.starts_with(['{', '[']) {
                    return Err(WriteError::NotSurgical(
                        "the file is written in flow style".to_owned(),
                    ));
                }
            }
        }
        let mut unit = 0;
        let mut parent: Option<usize> = None;
        for line in lines.iter().filter(|l| l.content.is_some()) {
            if let Some(p) = parent
                && line.indent > p
            {
                unit = line.indent - p;
                break;
            }
            parent = Some(line.indent);
        }
        Ok(Self {
            text,
            lines,
            unit: if unit == 0 { 2 } else { unit },
        })
    }

    /// The content lines of `node`'s block, as indices.
    fn block(&self, node: Node) -> Vec<usize> {
        let first = node.line.map_or(0, |l| l + 1);
        let mut out = Vec::new();
        for (i, line) in self.lines.iter().enumerate().skip(first) {
            if line.content.is_none() {
                continue;
            }
            if (line.indent as isize) <= node.indent {
                break;
            }
            out.push(i);
        }
        out
    }

    /// The child indent of `node` (from its first child, else parent + unit).
    fn child_indent(&self, node: Node) -> usize {
        match self.block(node).first() {
            Some(&i) => self.line(i).indent,
            None => (node.indent + self.unit as isize).max(0) as usize,
        }
    }

    fn find(&self, node: Node, key: &str) -> Option<usize> {
        let block = self.block(node);
        let indent = block.first().map(|&i| self.line(i).indent)?;
        block.into_iter().find(|&i| {
            self.line(i).indent == indent
                && key_of(self.text, self.line(i)).is_some_and(|(k, ..)| k == key)
        })
    }

    /// The inline value on a key line (`None` when the value is a block or null).
    fn inline(&self, line: usize) -> Option<(usize, usize)> {
        let (_, from, to) = key_of(self.text, self.line(line))?;
        (from < to).then_some((from, to))
    }

    /// Where to insert lines that end `node`'s block.
    fn block_end(&self, node: Node) -> usize {
        match self.block(node).last() {
            Some(&i) => self.line(i).next,
            None => match node.line {
                Some(l) => self.line(l).next,
                None => self.text.len(),
            },
        }
    }
}

fn splice(text: &str, from: usize, to: usize, with: &str) -> String {
    let mut out = String::with_capacity(text.len() + with.len());
    out.push_str(text.get(..from).unwrap_or_default());
    out.push_str(with);
    out.push_str(text.get(to..).unwrap_or_default());
    out
}

/// Text lines that create `path` (with `value` at its end) at `indent`. A scalar at the
/// end folds into its parent as flow (`export: { allow: true }`), the usual style.
fn chain(path: &[String], value: &Value, indent: usize, unit: usize, newline: &str) -> String {
    let scalar_leaf = !matches!(value, Value::Array(_) | Value::Object(_));
    if scalar_leaf && let [parents @ .., parent, last] = path {
        let mut folded = Map::new();
        folded.insert(last.clone(), value.clone());
        let mut keys = parents.to_vec();
        keys.push(parent.clone());
        return chain(&keys, &Value::Object(folded), indent, unit, newline);
    }
    let mut out = String::new();
    for (depth, key) in path.iter().enumerate() {
        let pad = " ".repeat(indent + depth * unit);
        if depth + 1 == path.len() {
            match value {
                Value::Array(items) if !items.is_empty() => {
                    out.push_str(&format!("{pad}{}:{newline}", scalar(key)));
                    for item in items {
                        out.push_str(&format!(
                            "{pad}{}- {}{newline}",
                            " ".repeat(unit),
                            flow(item)
                        ));
                    }
                }
                _ => out.push_str(&format!("{pad}{}: {}{newline}", scalar(key), flow(value))),
            }
        } else {
            out.push_str(&format!("{pad}{}:{newline}", scalar(key)));
        }
    }
    out
}

fn newline_of(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

/// Inserts `lines` at byte `at`, making sure the previous line is terminated.
fn insert_lines(text: &str, at: usize, lines: &str) -> String {
    let nl = newline_of(text);
    if at == text.len() && !text.is_empty() && !text.ends_with('\n') {
        return format!("{text}{nl}{lines}");
    }
    splice(text, at, at, lines)
}

fn parse_inline(text: &str) -> Result<Value, WriteError> {
    if (text.starts_with('{') && !text.ends_with('}'))
        || (text.starts_with('[') && !text.ends_with(']'))
    {
        return Err(WriteError::NotSurgical(
            "a flow value spans several lines".to_owned(),
        ));
    }
    serde_saphyr::from_str::<Value>(text)
        .map_err(|e| WriteError::NotSurgical(format!("cannot read inline value `{text}`: {e}")))
}

fn set_json(target: &mut Value, path: &[String], value: Value) -> Result<(), WriteError> {
    let Some((first, rest)) = path.split_first() else {
        *target = value;
        return Ok(());
    };
    if target.is_null() {
        *target = Value::Object(Map::new());
    }
    let Some(map) = target.as_object_mut() else {
        return Err(WriteError::NotSurgical(format!(
            "'{first}' is not inside a mapping"
        )));
    };
    set_json(map.entry(first.clone()).or_insert(Value::Null), rest, value)
}

/// Sets the value at `path` (`append` pushes onto a sequence there instead).
fn set(text: &str, path: &[String], value: &Value, append: bool) -> Result<String, WriteError> {
    let doc = Doc::new(text)?;
    let nl = newline_of(text);
    let mut node = Node {
        line: None,
        indent: -1,
    };
    for (i, key) in path.iter().enumerate() {
        let last = i + 1 == path.len();
        let Some(line) = doc.find(node, key) else {
            // Missing: create the rest at the end of this block.
            let leaf = if append {
                json!([value])
            } else {
                value.clone()
            };
            let lines = chain(
                path.get(i..).unwrap_or_default(),
                &leaf,
                doc.child_indent(node),
                doc.unit,
                nl,
            );
            return Ok(insert_lines(text, doc.block_end(node), &lines));
        };
        let here = Node {
            line: Some(line),
            indent: doc.line(line).indent as isize,
        };
        if let Some((from, to)) = doc.inline(line) {
            // An inline value: rewrite it whole.
            let mut current = parse_inline(text.get(from..to).unwrap_or_default())?;
            if append {
                let target = path.get(i + 1..).unwrap_or_default().iter().try_fold(
                    &mut current,
                    |v, k| {
                        if v.is_null() {
                            *v = json!({});
                        }
                        v.as_object_mut()
                            .map(|m| m.entry(k.clone()).or_insert(Value::Null))
                            .ok_or_else(|| {
                                WriteError::NotSurgical(format!("'{k}' is not inside a mapping"))
                            })
                    },
                )?;
                if target.is_null() {
                    *target = json!([]);
                }
                let Some(items) = target.as_array_mut() else {
                    return Err(WriteError::NotSurgical(format!(
                        "'{key}' is not a sequence"
                    )));
                };
                items.push(value.clone());
            } else {
                set_json(
                    &mut current,
                    path.get(i + 1..).unwrap_or_default(),
                    value.clone(),
                )?;
            }
            return Ok(splice(text, from, to, &flow(&current)));
        }
        let children = doc.block(here);
        if last {
            if append {
                let item_indent = match children.first() {
                    Some(&c) => {
                        let (from, to) = doc.line(c).content.unwrap_or_default();
                        let body = text.get(from..to).unwrap_or_default();
                        if !(body.starts_with("- ") || body == "-") {
                            return Err(WriteError::NotSurgical(format!(
                                "'{key}' is not a sequence"
                            )));
                        }
                        doc.line(c).indent
                    }
                    None => doc.line(line).indent + doc.unit,
                };
                let item = format!("{}- {}{nl}", " ".repeat(item_indent), flow(value));
                return Ok(insert_lines(text, doc.block_end(here), &item));
            }
            if !children.is_empty() {
                return Err(WriteError::NotSurgical(format!(
                    "'{key}' holds a block; edit it by hand"
                )));
            }
            // `key:` with nothing (null): put the value inline.
            let l = &doc.line(line);
            let (from, to) = l.content.unwrap_or((l.end, l.end));
            let key_text = text.get(from..to).unwrap_or_default();
            return Ok(splice(
                text,
                from,
                to,
                &format!("{key_text} {}", flow(value)),
            ));
        }
        if children.is_empty() {
            // `key:` with an empty body: nest the rest under it.
            let leaf = if append {
                json!([value])
            } else {
                value.clone()
            };
            let lines = chain(
                path.get(i + 1..).unwrap_or_default(),
                &leaf,
                doc.line(line).indent + doc.unit,
                doc.unit,
                nl,
            );
            return Ok(insert_lines(text, doc.line(line).next, &lines));
        }
        node = here;
    }
    Err(WriteError::Invalid("empty path".to_owned()))
}

fn add_block(text: &str, server: &str, block_yaml: &str) -> Result<String, WriteError> {
    let doc = Doc::new(text)?;
    let nl = newline_of(text);
    let root = Node {
        line: None,
        indent: -1,
    };
    let indent_block = |indent: usize| -> String {
        block_yaml
            .lines()
            .map(|l| {
                if l.trim().is_empty() {
                    nl.to_owned()
                } else {
                    format!("{}{l}{nl}", " ".repeat(indent))
                }
            })
            .collect()
    };
    let Some(servers) = doc.find(root, "servers") else {
        let unit = doc.unit;
        let lines = format!(
            "servers:{nl}{}{}:{nl}{}",
            " ".repeat(unit),
            scalar(server),
            indent_block(unit * 2)
        );
        return Ok(insert_lines(text, doc.block_end(root), &lines));
    };
    let node = Node {
        line: Some(servers),
        indent: doc.line(servers).indent as isize,
    };
    if let Some((from, to)) = doc.inline(servers) {
        if text.get(from..to).unwrap_or_default().trim() != "{}" {
            return Err(WriteError::NotSurgical(
                "`servers` is written in flow style".to_owned(),
            ));
        }
        // `servers: {}` → a block.
        let l = &doc.line(servers);
        let indent = l.indent + doc.unit;
        let lines = format!(
            "servers:{nl}{}{}:{nl}{}",
            " ".repeat(indent),
            scalar(server),
            indent_block(indent + doc.unit)
        );
        return Ok(splice(
            text,
            l.start,
            l.next,
            &format!("{}{lines}", " ".repeat(l.indent)),
        ));
    }
    if doc.find(node, server).is_some() {
        return Err(WriteError::Invalid(format!(
            "server '{server}' already has an entry"
        )));
    }
    let indent = doc.child_indent(node);
    let lines = format!(
        "{}{}:{nl}{}",
        " ".repeat(indent),
        scalar(server),
        indent_block(indent + doc.unit)
    );
    Ok(insert_lines(text, doc.block_end(node), &lines))
}

// ---------------------------------------------------------------------------------------
// Ops.

fn s(v: &str) -> String {
    v.to_owned()
}

fn tool_path(server: &str, tool: &str) -> Vec<String> {
    vec![s("servers"), s(server), s("tools"), s(tool)]
}

/// One op on the text.
fn apply_text(text: &str, op: &PolicyOp) -> Result<String, WriteError> {
    match op {
        PolicyOp::AllowTool { server, tool } | PolicyOp::DenyTool { server, tool } => {
            let mut path = tool_path(server, tool);
            path.push(s("allow"));
            let allow = matches!(op, PolicyOp::AllowTool { .. });
            set(text, &path, &Value::Bool(allow), false)
        }
        PolicyOp::LockParam {
            server,
            tool,
            param,
            value,
            hide,
        } => {
            let mut path = tool_path(server, tool);
            path.extend([s("params"), param.clone()]);
            // Lock first, then hide, each as its own minimal edit.
            let mut lock = path.clone();
            lock.push(s("lock"));
            let text = set(text, &lock, &Value::String(value.clone()), false)?;
            let mut hide_path = path;
            hide_path.push(s("hide"));
            set(&text, &hide_path, &Value::Bool(*hide), false)
        }
        PolicyOp::AddCelRule {
            server,
            tool,
            id,
            rule,
            message,
        } => {
            let mut path = tool_path(server, tool);
            path.push(s("when"));
            let mut item = json!({"id": id, "rule": rule});
            if let (Some(message), Some(object)) = (message, item.as_object_mut()) {
                object.insert("message".to_owned(), json!(message));
            }
            set(text, &path, &item, true)
        }
        PolicyOp::AddServer { server, block_yaml } => add_block(text, server, block_yaml),
    }
}

fn default_json<T: Default + Serialize>() -> Value {
    serde_json::to_value(T::default()).unwrap_or(Value::Null)
}

fn entry<'v>(
    map: &'v mut Value,
    key: &str,
    default: impl FnOnce() -> Value,
) -> Option<&'v mut Value> {
    let obj = map.as_object_mut()?;
    Some(obj.entry(key.to_owned()).or_insert_with(default))
}

fn tool_json<'v>(sem: &'v mut Value, server: &str, tool: &str) -> Option<&'v mut Value> {
    let servers = entry(sem, "servers", || json!({}))?;
    let server = entry(servers, server, default_json::<ServerPolicy>)?;
    let tools = entry(server, "tools", || json!({}))?;
    entry(tools, tool, default_json::<ToolRule>)
}

/// "old document + op" on the semantic form.
fn apply_semantic(sem: &mut Value, op: &PolicyOp) -> Option<()> {
    match op {
        PolicyOp::AllowTool { server, tool } => {
            tool_json(sem, server, tool)?["allow"] = json!(true);
        }
        PolicyOp::DenyTool { server, tool } => {
            tool_json(sem, server, tool)?["allow"] = json!(false);
        }
        PolicyOp::LockParam {
            server,
            tool,
            param,
            value,
            hide,
        } => {
            let rule = tool_json(sem, server, tool)?;
            let params = entry(rule, "params", || json!({}))?;
            let p = entry(params, param, default_json::<ParamRule>)?;
            p["lock"] = json!(value);
            p["hide"] = json!(hide);
        }
        PolicyOp::AddCelRule {
            server,
            tool,
            id,
            rule,
            message,
        } => {
            let t = tool_json(sem, server, tool)?;
            let when = entry(t, "when", || json!([]))?;
            when.as_array_mut()?
                .push(json!({"id": id, "rule": rule, "message": message}));
        }
        PolicyOp::AddServer { server, block_yaml } => {
            let body: ServerPolicy = serde_saphyr::from_str(block_yaml).ok()?;
            let servers = entry(sem, "servers", || json!({}))?;
            servers
                .as_object_mut()?
                .insert(server.clone(), serde_json::to_value(body).ok()?);
        }
    }
    Some(())
}

/// The YAML to paste for `op` (the snippet fallback).
pub fn snippet(op: &PolicyOp) -> String {
    let nl = "\n";
    match op {
        PolicyOp::AllowTool { server, tool } | PolicyOp::DenyTool { server, tool } => {
            let mut path = tool_path(server, tool);
            path.push(s("allow"));
            chain(
                &path,
                &json!(matches!(op, PolicyOp::AllowTool { .. })),
                0,
                2,
                nl,
            )
        }
        PolicyOp::LockParam {
            server,
            tool,
            param,
            value,
            hide,
        } => {
            let mut path = tool_path(server, tool);
            path.extend([s("params"), param.clone()]);
            chain(&path, &json!({"lock": value, "hide": hide}), 0, 2, nl)
        }
        PolicyOp::AddCelRule {
            server,
            tool,
            id,
            rule,
            message,
        } => {
            let mut path = tool_path(server, tool);
            path.push(s("when"));
            let mut item = json!({"id": id, "rule": rule});
            if let (Some(message), Some(object)) = (message, item.as_object_mut()) {
                object.insert("message".to_owned(), json!(message));
            }
            chain(&path, &json!([item]), 0, 2, nl)
        }
        PolicyOp::AddServer { server, block_yaml } => {
            let body: String = block_yaml.lines().map(|l| format!("    {l}\n")).collect();
            format!("servers:\n  {}:\n{body}", scalar(server))
        }
    }
}

fn unified(old: &str, new: &str) -> String {
    similar::TextDiff::from_lines(old, new)
        .unified_diff()
        .context_radius(3)
        .header("mcp-policy.yaml", "mcp-policy.yaml")
        .to_string()
}

/// Previews `ops` on `text`. `Err` only for invalid ops (for example an existing server
/// for `AddServer`) or a file that doesn't load; anything merely unsafe to splice is a
/// [`Preview::Snippet`].
pub fn preview(text: &str, ops: &[PolicyOp]) -> Result<Preview, WriteError> {
    let base_sha = sha_hex(text);
    let old = load_str(text, "mcp-policy.yaml")
        .map_err(|e| WriteError::Invalid(format!("the current policy doesn't load: {e}")))?;
    let fallback = |reason: String| Preview::Snippet {
        yaml: ops.iter().map(snippet).collect::<Vec<_>>().join("\n"),
        reason,
        base_sha: base_sha.clone(),
    };
    let mut expected = old.semantic();
    let mut new_text = text.to_owned();
    for op in ops {
        if let PolicyOp::AddServer { server, block_yaml } = op {
            if old.servers.contains_key(server) {
                return Err(WriteError::Invalid(format!(
                    "server '{server}' already has an entry"
                )));
            }
            if let Err(e) = serde_saphyr::from_str::<ServerPolicy>(block_yaml) {
                return Err(WriteError::Invalid(format!(
                    "the server block is invalid: {e}"
                )));
            }
        }
        if apply_semantic(&mut expected, op).is_none() {
            return Ok(fallback(
                "the op doesn't fit the document's shape".to_owned(),
            ));
        }
        new_text = match apply_text(&new_text, op) {
            Ok(t) => t,
            Err(WriteError::NotSurgical(reason)) => return Ok(fallback(reason)),
            Err(e) => return Err(e),
        };
    }
    match load_str(&new_text, "mcp-policy.yaml") {
        Ok(doc) if doc.semantic() == expected => Ok(Preview::Patch {
            diff: unified(text, &new_text),
            new_text,
            base_sha,
        }),
        Ok(_) => Ok(fallback(
            "the splice didn't produce exactly the requested change".to_owned(),
        )),
        Err(e) => Ok(fallback(format!("the spliced file doesn't load: {e}"))),
    }
}

/// What [`apply`] wrote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Applied {
    /// The new file hash.
    pub sha: String,
    /// The backup of the previous version.
    pub backup: PathBuf,
}

/// Applies `ops` to the file at `path` if it still hashes to `base_sha`.
pub fn apply(path: &Path, ops: &[PolicyOp], base_sha: &str) -> Result<Applied, WriteError> {
    let text = std::fs::read_to_string(path).map_err(|e| WriteError::Io(e.to_string()))?;
    let current = sha_hex(&text);
    if current != base_sha {
        return Err(WriteError::Conflict { current });
    }
    match preview(&text, ops)? {
        Preview::Patch { new_text, .. } => {
            let backup = fsutil::backup(path).map_err(|e| WriteError::Io(e.to_string()))?;
            fsutil::atomic_write(path, new_text.as_bytes())
                .map_err(|e| WriteError::Io(e.to_string()))?;
            Ok(Applied {
                sha: sha_hex(&new_text),
                backup,
            })
        }
        Preview::Snippet { reason, .. } => Err(WriteError::NotSurgical(reason)),
    }
}
