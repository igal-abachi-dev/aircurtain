//! Catalog sources for `lint`: a catalog file (`{tools, prompts, resources,
//! resourceTemplates}`) or the lists a live fetch or a DB snapshot produced.

use std::path::Path;

use ac_engine::catalog::{ItemKind, UpstreamCatalog};
use serde_json::Value;

/// Builds a catalog from complete lists.
pub fn from_lists<'a>(lists: impl IntoIterator<Item = (ItemKind, &'a [Value])>) -> UpstreamCatalog {
    let mut catalog = UpstreamCatalog::default();
    for (kind, items) in lists {
        catalog.apply_page(kind, items, true, true);
    }
    catalog
}

/// Builds a catalog from `{tools:[], prompts:[], resources:[], resourceTemplates:[]}`.
pub fn from_json(value: &Value) -> Result<UpstreamCatalog, String> {
    let Some(object) = value.as_object() else {
        return Err("a catalog is a JSON object with tools, prompts and resources".into());
    };
    let mut catalog = UpstreamCatalog::default();
    for kind in ItemKind::ALL {
        match object.get(kind.result_field()) {
            None | Some(Value::Null) => {}
            Some(Value::Array(items)) => {
                catalog.apply_page(kind, items, true, true);
            }
            Some(_) => return Err(format!("{} must be an array", kind.result_field())),
        }
    }
    Ok(catalog)
}

/// Reads a catalog file.
pub fn from_file(path: &Path) -> Result<UpstreamCatalog, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let value: Value =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    from_json(&value).map_err(|e| format!("{}: {e}", path.display()))
}
