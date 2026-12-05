//! CEL extension functions (plan §9.3.1 "Extension functions"). Each returns a CEL error
//! on bad input and never panics.
//!
//! | Function | Returns |
//! |---|---|
//! | `glob(s, pattern)` | `bool`; `*`, `?`, `[...]`, `{a,b}` (globset) |
//! | `path_within(p, roots)` | `bool`; Windows-aware normalization ([`crate::pathnorm`]) |
//! | `url_host(u)` | the host, lowercase; `""` when unparsable |
//! | `is_public_host(h)` | `bool` ([`crate::netclass`]) |
//! | `json_size(v)` | serialized byte length |
//! | `sql_read_only(sql, dialect)` | `bool` ([`super::sql`]) |

use std::sync::Arc;

use cel::{Context, ExecutionError, Value};

use crate::{netclass, pathnorm};

/// Registers every extension function on a root context.
pub(crate) fn register(context: &mut Context<'_, '_>) {
    // Names are ours and don't collide with the standard library; a collision would
    // only make the function undeclared (an evaluation error, so a deny).
    let _ = context.add_function("glob", glob);
    let _ = context.add_function("path_within", path_within);
    let _ = context.add_function("url_host", url_host);
    let _ = context.add_function("is_public_host", is_public_host);
    let _ = context.add_function("json_size", json_size);
    let _ = context.add_function("sql_read_only", sql_read_only);
}

/// `glob(s, pattern)`.
pub fn glob(text: Arc<String>, pattern: Arc<String>) -> Result<bool, ExecutionError> {
    let matcher = globset::GlobBuilder::new(&pattern)
        .build()
        .map_err(|error| ExecutionError::function_error("glob", error))?
        .compile_matcher();
    Ok(matcher.is_match(text.as_str()))
}

/// `path_within(p, roots)`: `false` for a path the normalizer rejects (traversal, UNC,
/// device paths, …); an error when `roots` isn't a list of strings.
pub fn path_within(path: Arc<String>, roots: Value) -> Result<bool, ExecutionError> {
    let Value::List(items) = roots else {
        return Err(ExecutionError::function_error(
            "path_within",
            "roots must be a list of strings",
        ));
    };
    let mut list = Vec::with_capacity(items.len());
    for item in items.iter() {
        let Value::String(root) = item else {
            return Err(ExecutionError::function_error(
                "path_within",
                "roots must be a list of strings",
            ));
        };
        list.push(root.as_str());
    }
    Ok(pathnorm::normalize(&path, pathnorm::PathStyle::native())
        .map(|norm| pathnorm::path_within(&norm, &list))
        .unwrap_or(false))
}

/// `url_host(u)`.
pub fn url_host(text: Arc<String>) -> String {
    url::Url::parse(&text)
        .ok()
        .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
        .unwrap_or_default()
}

/// `is_public_host(h)`.
pub fn is_public_host(host: Arc<String>) -> bool {
    netclass::is_public_host(&host)
}

/// `json_size(v)`.
pub fn json_size(value: Value) -> Result<i64, ExecutionError> {
    let json = value
        .json()
        .map_err(|error| ExecutionError::function_error("json_size", error.to_string()))?;
    let bytes = serde_json::to_vec(&json)
        .map_err(|error| ExecutionError::function_error("json_size", error))?;
    i64::try_from(bytes.len()).map_err(|error| ExecutionError::function_error("json_size", error))
}

/// `sql_read_only(sql, dialect)`.
pub fn sql_read_only(sql: Arc<String>, dialect: Arc<String>) -> Result<bool, ExecutionError> {
    super::sql::sql_read_only(&sql, &dialect)
        .map_err(|error| ExecutionError::function_error("sql_read_only", error))
}
