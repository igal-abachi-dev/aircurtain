//! MCP HTTP headers (2026-07-28; plan §3.1 and §8.6).
//!
//! Header **names** compare case-insensitively and header **values** case-sensitively.
//! The body is always the source of truth: these helpers only encode, decode and validate
//! the headers that mirror it.

use std::collections::HashSet;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::Value;

/// The negotiated protocol version.
pub const MCP_PROTOCOL_VERSION: &str = "MCP-Protocol-Version";
/// Mirrors the JSON-RPC `method`.
pub const MCP_METHOD: &str = "Mcp-Method";
/// Mirrors `params.name` (or `params.uri` for `resources/read`).
pub const MCP_NAME: &str = "Mcp-Name";
/// Prefix of headers mirrored from `x-mcp-header` annotated parameters.
pub const MCP_PARAM_PREFIX: &str = "Mcp-Param-";
/// The legacy session id.
pub const MCP_SESSION_ID: &str = "Mcp-Session-Id";
/// The legacy SSE resumption cursor.
pub const LAST_EVENT_ID: &str = "Last-Event-ID";

/// The schema keyword that requests header mirroring.
pub const X_MCP_HEADER: &str = "x-mcp-header";

const SENTINEL_START: &str = "=?base64?";
const SENTINEL_END: &str = "?=";

/// Why a header value is invalid.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum HeaderError {
    /// A character outside visible ASCII, space and tab (CR, LF and controls included).
    #[error("header value contains characters outside visible ASCII, space and tab")]
    InvalidChars,
    /// The `=?base64?…?=` payload isn't valid standard Base64.
    #[error("invalid Base64 in a =?base64?…?= header value")]
    InvalidBase64,
    /// The decoded Base64 payload isn't UTF-8.
    #[error("the Base64 header payload is not valid UTF-8")]
    InvalidUtf8,
    /// The JSON value can't be mirrored (non-integer number, array or object).
    #[error("a {0} can't be mirrored into a header")]
    UnsupportedType(&'static str),
    /// An integer outside ±(2^53−1).
    #[error("integer {0} is outside the safe range ±(2^53-1)")]
    OutOfRange(String),
}

fn is_plain(c: char) -> bool {
    matches!(c, '\x21'..='\x7e' | ' ' | '\t')
}

fn is_sentinel(s: &str) -> bool {
    s.len() >= SENTINEL_START.len() + SENTINEL_END.len()
        && s.starts_with(SENTINEL_START)
        && s.ends_with(SENTINEL_END)
}

/// Encodes a value for an MCP header. Plain values (visible ASCII, inner spaces/tabs, no
/// leading or trailing whitespace, not sentinel-shaped) pass unchanged; anything else
/// becomes `=?base64?{standard Base64 of the UTF-8 bytes}?=`.
pub fn encode_value(s: &str) -> String {
    let edge_space = s.starts_with([' ', '\t']) || s.ends_with([' ', '\t']);
    if s.chars().all(is_plain) && !edge_space && !is_sentinel(s) {
        return s.to_owned();
    }
    format!(
        "{SENTINEL_START}{}{SENTINEL_END}",
        STANDARD.encode(s.as_bytes())
    )
}

/// Decodes an MCP header value (the inverse of [`encode_value`]).
pub fn decode_value(s: &str) -> Result<String, HeaderError> {
    if is_sentinel(s) {
        let inner = s
            .get(SENTINEL_START.len()..s.len() - SENTINEL_END.len())
            .ok_or(HeaderError::InvalidBase64)?;
        let bytes = STANDARD
            .decode(inner)
            .map_err(|_| HeaderError::InvalidBase64)?;
        return String::from_utf8(bytes).map_err(|_| HeaderError::InvalidUtf8);
    }
    if s.chars().all(is_plain) {
        Ok(s.to_owned())
    } else {
        Err(HeaderError::InvalidChars)
    }
}

/// The largest integer exactly representable in an IEEE double: 2^53 − 1.
pub const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;

/// The header text for a JSON value: a string as itself, a safe integer in decimal, a
/// bool as `true`/`false`, and `null` as no header.
pub fn header_value_for_json(value: &Value) -> Result<Option<String>, HeaderError> {
    match value {
        Value::Null => Ok(None),
        Value::String(text) => Ok(Some(text.clone())),
        Value::Bool(flag) => Ok(Some(flag.to_string())),
        Value::Number(number) => {
            if let Some(int) = number.as_i64() {
                if int.unsigned_abs() > MAX_SAFE_INTEGER.unsigned_abs() {
                    return Err(HeaderError::OutOfRange(int.to_string()));
                }
                return Ok(Some(int.to_string()));
            }
            if number.is_u64() {
                return Err(HeaderError::OutOfRange(number.to_string()));
            }
            // An integral float such as `1.0` is an integer in JSON Schema terms.
            match number.as_f64() {
                Some(float) if float.fract() == 0.0 && float.abs() <= MAX_SAFE_INTEGER as f64 => {
                    Ok(Some(format!("{float:.0}")))
                }
                Some(float) if float.fract() == 0.0 => {
                    Err(HeaderError::OutOfRange(number.to_string()))
                }
                _ => Err(HeaderError::UnsupportedType("non-integer number")),
            }
        }
        Value::Array(_) => Err(HeaderError::UnsupportedType("array")),
        Value::Object(_) => Err(HeaderError::UnsupportedType("object")),
    }
}

/// One parameter mirrored into a header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MirroredParam {
    /// JSON Pointer into `arguments`, for example `/region`.
    pub pointer: String,
    /// The header name, for example `Mcp-Param-Region`.
    pub header: String,
}

/// Why a tool's `x-mcp-header` annotations are invalid. The spec requires HTTP clients
/// to exclude such tools from `tools/list`.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum XMcpHeaderError {
    /// The annotation isn't on a pure `properties` chain from the root.
    #[error("x-mcp-header at {path} is not statically reachable through a properties chain")]
    NotStaticallyReachable {
        /// JSON Pointer into the schema.
        path: String,
    },
    /// The value is empty, not a string, or has non-`tchar` characters.
    #[error("x-mcp-header at {path} must be a non-empty RFC 9110 token")]
    InvalidName {
        /// JSON Pointer into the schema.
        path: String,
    },
    /// The property's `type` isn't `string`, `integer` or `boolean`.
    #[error("x-mcp-header at {path} needs type string, integer or boolean")]
    InvalidType {
        /// JSON Pointer into the schema.
        path: String,
    },
    /// Two annotations name the same header (compared case-insensitively).
    #[error("x-mcp-header {name:?} is used more than once")]
    Duplicate {
        /// The repeated header suffix.
        name: String,
    },
}

/// RFC 9110 `tchar`.
fn is_tchar(c: char) -> bool {
    c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c)
}

/// Keywords whose values are data, not subschemas: an `x-mcp-header` key inside them is
/// ordinary data and never an annotation.
const DATA_KEYWORDS: [&str; 5] = ["const", "default", "enum", "examples", "x-mcp-header"];

/// Escapes one JSON Pointer segment.
fn escape(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}

/// Validates every `x-mcp-header` annotation of a tool's `inputSchema` and returns the
/// mirrored parameters, in schema order.
///
/// Only annotations on a pure `properties → <name> → properties → …` chain from the root
/// count. Any annotation reached through `items`, `oneOf`/`anyOf`/`allOf`, `not`,
/// `if`/`then`/`else`, `$ref`, `$defs`/`definitions` or any other keyword makes the whole
/// schema invalid, as does an annotation on the root itself.
pub fn mirrored_params(input_schema: &Value) -> Result<Vec<MirroredParam>, XMcpHeaderError> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    walk(input_schema, "", "", true, false, &mut out, &mut seen)?;
    Ok(out)
}

/// `node` sits at schema pointer `schema_path` and argument pointer `arg_path`.
/// `on_chain`: reached only through `properties` maps. `is_property`: a property schema.
fn walk(
    node: &Value,
    schema_path: &str,
    arg_path: &str,
    on_chain: bool,
    is_property: bool,
    out: &mut Vec<MirroredParam>,
    seen: &mut HashSet<String>,
) -> Result<(), XMcpHeaderError> {
    match node {
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                let path = format!("{schema_path}/{index}");
                walk(item, &path, arg_path, false, false, out, seen)?;
            }
        }
        Value::Object(object) => {
            if let Some(annotation) = object.get(X_MCP_HEADER) {
                let path = format!("{schema_path}/{X_MCP_HEADER}");
                if !(on_chain && is_property) {
                    return Err(XMcpHeaderError::NotStaticallyReachable { path });
                }
                let name = annotation
                    .as_str()
                    .filter(|name| !name.is_empty() && name.chars().all(is_tchar))
                    .ok_or_else(|| XMcpHeaderError::InvalidName { path: path.clone() })?;
                let typed = matches!(
                    object.get("type").and_then(Value::as_str),
                    Some("string" | "integer" | "boolean")
                );
                if !typed {
                    return Err(XMcpHeaderError::InvalidType { path });
                }
                if !seen.insert(name.to_ascii_lowercase()) {
                    return Err(XMcpHeaderError::Duplicate {
                        name: name.to_owned(),
                    });
                }
                out.push(MirroredParam {
                    pointer: arg_path.to_owned(),
                    header: format!("{MCP_PARAM_PREFIX}{name}"),
                });
            }
            for (key, child) in object {
                if DATA_KEYWORDS.contains(&key.as_str()) {
                    continue;
                }
                let path = format!("{schema_path}/{}", escape(key));
                if key == "properties"
                    && let Value::Object(properties) = child
                {
                    for (name, property) in properties {
                        walk(
                            property,
                            &format!("{path}/{}", escape(name)),
                            &format!("{arg_path}/{}", escape(name)),
                            on_chain,
                            true,
                            out,
                            seen,
                        )?;
                    }
                } else {
                    walk(child, &path, arg_path, false, false, out, seen)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// Composition keywords that make what a node accepts depend on more than its own
/// `properties`; a parameter path through such a node isn't statically resolvable.
const COMPOSITION: [&str; 9] = [
    "$ref",
    "allOf",
    "anyOf",
    "oneOf",
    "not",
    "if",
    "then",
    "else",
    "$dynamicRef",
];

/// True when `pointer` (into the arguments, for example `/a/b`) names a property reached
/// only through `properties` chains, with no composition keyword on the way. ParamLock
/// (E10-EN03-T03) uses this to fail closed on unenforceable locks.
pub fn is_properties_chain_reachable(schema: &Value, pointer: &str) -> bool {
    let Some(rest) = pointer.strip_prefix('/') else {
        return false;
    };
    let mut node = schema;
    for segment in rest.split('/') {
        let name = segment.replace("~1", "/").replace("~0", "~");
        let Some(object) = node.as_object() else {
            return false;
        };
        if COMPOSITION
            .iter()
            .any(|keyword| object.contains_key(*keyword))
        {
            return false;
        }
        match object.get("properties").and_then(|p| p.get(&name)) {
            Some(child) => node = child,
            None => return false,
        }
    }
    node.as_object().is_some_and(|leaf| {
        !COMPOSITION
            .iter()
            .any(|keyword| leaf.contains_key(*keyword))
    })
}
