//! Byte-exact edits (ADR-0006): the parsers only *locate* an entry's `command` and
//! `args`; the rewrite is a handful of text splices, so every other byte (comments,
//! trailing commas, layout, `${…}` variables) is untouched.
//!
//! - wrap: the `command` literal becomes the aircurtain path, and the prefix
//!   `"wrap", "--name", N, …, "--", <original command literal, verbatim>, ` is inserted
//!   before the first original argument;
//! - unwrap: the original command literal moves back, and exactly that prefix is cut.
//!
//! So `uninstall` after `install` restores the file byte for byte.

use std::ops::Range;

use crate::hosts::entry::{self, EntryKind, ServerEntry, WrapOpts};

/// A string literal: where it is and what it decodes to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lit {
    /// The literal's bytes, quotes included.
    pub span: Range<usize>,
    /// The decoded string.
    pub value: String,
}

/// An `args` array.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocatedArgs {
    /// The array, brackets included.
    pub span: Range<usize>,
    /// Its elements, when all of them are strings.
    pub items: Vec<Lit>,
}

/// The syntax an entry lives in (how a missing `args` is added).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Syntax {
    /// A JSON / JSONC object.
    Json,
    /// A TOML `[table]`.
    TomlTable,
    /// A TOML `{ inline = "table" }`.
    TomlInline,
}

/// An entry and where its editable parts are.
#[derive(Clone, Debug, PartialEq)]
pub struct LocatedEntry {
    /// The keys leading to the servers object (resolved, as written in the file).
    pub container: Vec<String>,
    /// The entry.
    pub entry: ServerEntry,
    /// The `command` literal (stdio entries).
    pub command: Option<Lit>,
    /// The `args` array, if present.
    pub args: Option<LocatedArgs>,
    /// The syntax.
    pub syntax: Syntax,
    /// The whole entry value (JSON objects), for bridging remote entries.
    pub value_span: Option<Range<usize>>,
    /// Why it can't be edited (non-string arguments, say).
    pub problem: Option<String>,
}

impl LocatedEntry {
    /// Whether this entry runs through aircurtain already (wrapped or bridged).
    pub fn is_wrapped(&self) -> bool {
        match &self.entry.kind {
            EntryKind::Stdio { command, args, .. } => {
                entry::is_wrapped(command, args) || entry::bridged_original(command, args).is_some()
            }
            EntryKind::Remote { .. } => false,
        }
    }
}

/// What to do to an entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Run it through aircurtain.
    Wrap(WrapOpts),
    /// Restore the original command (or the original remote entry).
    Unwrap,
    /// Bridge a remote entry through `aircurtain wrap --url`.
    Bridge(WrapOpts),
}

/// Why an edit can't be made.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SpliceError {
    /// The entry isn't a stdio entry with a string `command`.
    #[error("{0}: not a stdio entry with a string command")]
    NotStdio(String),
    /// The entry has a problem recorded at read time.
    #[error("{0}: {1}")]
    Problem(String, String),
    /// Unwrap of an entry that isn't wrapped.
    #[error("{0}: not wrapped by aircurtain")]
    NotWrapped(String),
    /// The entry can't be bridged (not remote, or not in a JSON file).
    #[error("{0}: this remote entry can't be bridged")]
    NotBridgeable(String),
    /// The splices overlap or fall outside the text (a bug).
    #[error("internal edit error")]
    Internal,
}

/// Quotes a string for the entry's syntax.
pub fn quote(syntax: Syntax, value: &str) -> String {
    match syntax {
        Syntax::Json => serde_json::to_string(value).unwrap_or_else(|_| format!("\"{value}\"")),
        Syntax::TomlTable | Syntax::TomlInline => toml_edit::Value::from(value).to_string(),
    }
}

fn joined(parts: &[String]) -> String {
    parts.join(", ")
}

/// The text of an `args` array we add to an entry that had none: `[a,b,c]`. Elements
/// inserted into an existing array are joined with `, ` instead, so unwrap can tell the
/// two apart (an original `"args": []` must come back, not disappear).
fn generated_array(raws: &[&str]) -> String {
    format!("[{}]", raws.join(","))
}

/// Where a generated `args` goes and its exact text, for an entry without one.
fn generated_args(text: &str, syntax: Syntax, command_end: usize, array: &str) -> (usize, String) {
    match syntax {
        Syntax::Json => (command_end, format!(", \"args\": {array}")),
        Syntax::TomlInline => (command_end, format!(", args = {array}")),
        Syntax::TomlTable => match text.get(command_end..).and_then(|rest| rest.find('\n')) {
            Some(newline) => (command_end + newline + 1, format!("args = {array}\n")),
            None => (text.len(), format!("\nargs = {array}")),
        },
    }
}

/// The splices for one action.
pub fn plan(
    text: &str,
    located: &LocatedEntry,
    action: &Action,
) -> Result<Vec<(Range<usize>, String)>, SpliceError> {
    let name = located.entry.name.clone();
    if let Some(problem) = &located.problem {
        return Err(SpliceError::Problem(name, problem.clone()));
    }
    if let Action::Bridge(opts) = action {
        return bridge(text, located, opts);
    }
    let command = located
        .command
        .as_ref()
        .ok_or_else(|| SpliceError::NotStdio(name.clone()))?;
    let raw = |span: &Range<usize>| text.get(span.clone()).ok_or(SpliceError::Internal);
    match action {
        Action::Wrap(opts) => {
            let mut prefix: Vec<String> = entry::wrap_prefix(&name, opts)
                .iter()
                .map(|a| quote(located.syntax, a))
                .collect();
            prefix.push(raw(&command.span)?.to_owned());
            let binary = quote(located.syntax, &opts.binary_abs.display().to_string());
            let mut splices = vec![(command.span.clone(), binary)];
            match &located.args {
                Some(args) => match args.items.first() {
                    Some(first) => splices.push((
                        first.span.start..first.span.start,
                        format!("{}, ", joined(&prefix)),
                    )),
                    None => {
                        let at = args.span.start + 1;
                        splices.push((at..at, joined(&prefix)));
                    }
                },
                None => {
                    let raws: Vec<&str> = prefix.iter().map(String::as_str).collect();
                    let (at, insert) = generated_args(
                        text,
                        located.syntax,
                        command.span.end,
                        &generated_array(&raws),
                    );
                    splices.push((at..at, insert));
                }
            }
            Ok(splices)
        }
        Action::Bridge(_) => Err(SpliceError::Internal),
        Action::Unwrap => {
            let args = located
                .args
                .as_ref()
                .ok_or_else(|| SpliceError::NotWrapped(name.clone()))?;
            let values: Vec<String> = args.items.iter().map(|l| l.value.clone()).collect();
            if let Some(original) = entry::bridged_original(&command.value, &values) {
                let span = located.value_span.clone().ok_or(SpliceError::Internal)?;
                return Ok(vec![(span, original)]);
            }
            let index = entry::separator_index(&command.value, &values)
                .ok_or_else(|| SpliceError::NotWrapped(name.clone()))?;
            let first = args.items.first().ok_or(SpliceError::Internal)?;
            let original = args.items.get(index + 1).ok_or(SpliceError::Internal)?;
            let mut splices = vec![(command.span.clone(), raw(&original.span)?.to_owned())];
            if let Some(next) = args.items.get(index + 2) {
                splices.push((first.span.start..next.span.start, String::new()));
                return Ok(splices);
            }
            // The original had no arguments: either we added the whole `args` (remove it)
            // or it was an empty array (empty it again).
            let raws = args
                .items
                .iter()
                .map(|l| raw(&l.span))
                .collect::<Result<Vec<_>, _>>()?;
            let array = generated_array(&raws);
            if raw(&args.span)? == array {
                let generated = match located.syntax {
                    Syntax::Json | Syntax::TomlInline => {
                        let insert =
                            generated_args(text, located.syntax, command.span.end, &array).1;
                        let range = command.span.end..command.span.end + insert.len();
                        (text.get(range.clone()) == Some(insert.as_str())).then_some(range)
                    }
                    Syntax::TomlTable => {
                        let (at, insert) =
                            generated_args(text, located.syntax, command.span.end, &array);
                        let range = at..at + insert.len();
                        if text.get(range.clone()) == Some(insert.as_str()) {
                            Some(range)
                        } else {
                            // The end-of-file form: a newline, then `args = […]`, nothing after.
                            let tail = format!("\nargs = {array}");
                            text.get(command.span.end..)
                                .and_then(|rest| rest.find('\n'))
                                .map(|n| command.span.end + n)
                                .filter(|&end| text.get(end..) == Some(tail.as_str()))
                                .map(|end| end..text.len())
                        }
                    }
                };
                if let Some(range) = generated {
                    splices.push((range, String::new()));
                    return Ok(splices);
                }
            }
            let last = args.items.get(index + 1).ok_or(SpliceError::Internal)?;
            splices.push((first.span.start..last.span.end, String::new()));
            Ok(splices)
        }
    }
}

/// Whether `install --remote` can bridge this entry: a JSON remote entry with a URL,
/// Streamable HTTP (not the old HTTP+SSE or WebSocket), and no `headersHelper`.
pub fn bridgeable(located: &LocatedEntry) -> Result<(), &'static str> {
    let EntryKind::Remote {
        url,
        transport_type,
        has_headers_helper,
        headers,
        ..
    } = &located.entry.kind
    else {
        return Err("not a remote entry");
    };
    match transport_type.as_deref() {
        Some("ws") => return Err("WebSocket transport is not supported"),
        Some("sse") => {
            return Err("the old HTTP+SSE transport is not supported (Streamable HTTP only)");
        }
        _ => {}
    }
    if *has_headers_helper {
        return Err("headers come from a helper at runtime; they can't be bridged");
    }
    if url.is_empty() {
        return Err("no url");
    }
    if located.value_span.is_none() {
        return Err("bridging remote entries isn't supported in this file format yet");
    }
    if headers
        .as_ref()
        .is_some_and(|h| h.values().any(|v| !v.is_string()))
    {
        return Err("a header value is not a string");
    }
    Ok(())
}

/// The splice that replaces a remote entry with its bridge.
fn bridge(
    text: &str,
    located: &LocatedEntry,
    opts: &WrapOpts,
) -> Result<Vec<(Range<usize>, String)>, SpliceError> {
    let name = located.entry.name.clone();
    bridgeable(located).map_err(|_| SpliceError::NotBridgeable(name.clone()))?;
    let (
        EntryKind::Remote {
            url,
            transport_type,
            headers,
            ..
        },
        Some(span),
    ) = (&located.entry.kind, located.value_span.clone())
    else {
        return Err(SpliceError::NotBridgeable(name));
    };
    let original = text.get(span.clone()).ok_or(SpliceError::Internal)?;
    let headers = headers.as_ref().filter(|h| !h.is_empty());
    let args = entry::bridge_args(&name, url, headers.is_some(), original, opts);
    let q = |s: &str| quote(Syntax::Json, s);
    let mut fields = Vec::new();
    if transport_type.is_some() {
        fields.push("\"type\": \"stdio\"".to_owned());
    }
    fields.push(format!(
        "\"command\": {}",
        q(&opts.binary_abs.display().to_string())
    ));
    let args: Vec<String> = args.iter().map(|a| q(a)).collect();
    fields.push(format!("\"args\": [{}]", args.join(", ")));
    if let Some(headers) = headers {
        let json = serde_json::to_string(headers).map_err(|_| SpliceError::Internal)?;
        fields.push(format!(
            "\"env\": {{{}: {}}}",
            q(entry::HEADERS_ENV),
            q(&json)
        ));
    }
    Ok(vec![(span, format!("{{{}}}", fields.join(", ")))])
}

/// Applies non-overlapping splices.
pub fn apply(text: &str, mut splices: Vec<(Range<usize>, String)>) -> Result<String, SpliceError> {
    splices.sort_by_key(|(range, _)| (range.start, range.end));
    let mut out = String::with_capacity(text.len() + 256);
    let mut at = 0;
    for (range, insert) in splices {
        if range.start < at || range.end < range.start {
            return Err(SpliceError::Internal);
        }
        out.push_str(text.get(at..range.start).ok_or(SpliceError::Internal)?);
        out.push_str(&insert);
        at = range.end;
    }
    out.push_str(text.get(at..).ok_or(SpliceError::Internal)?);
    Ok(out)
}
