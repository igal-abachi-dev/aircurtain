//! Catalog data: upstream truth, list accumulation, the virtual (host) view and the
//! per-server/session store (plan §7.2 `catalog`, §8.9).

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
};

use ac_proto::{Era, Method};
use indexmap::IndexMap;
use serde_json::Value;

use super::CatalogHandle;

/// The kinds of listable items.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ItemKind {
    /// `tools/list` → `tools`, keyed by `name`.
    Tool,
    /// `prompts/list` → `prompts`, keyed by `name`.
    Prompt,
    /// `resources/list` → `resources`, keyed by `uri`.
    Resource,
    /// `resources/templates/list` → `resourceTemplates`, keyed by `uriTemplate`.
    ResourceTemplate,
}

impl ItemKind {
    /// All kinds.
    pub const ALL: [Self; 4] = [
        Self::Tool,
        Self::Prompt,
        Self::Resource,
        Self::ResourceTemplate,
    ];

    /// The list method.
    pub fn list_method(self) -> Method {
        match self {
            Self::Tool => Method::ToolsList,
            Self::Prompt => Method::PromptsList,
            Self::Resource => Method::ResourcesList,
            Self::ResourceTemplate => Method::ResourceTemplatesList,
        }
    }

    /// The kind a list method returns.
    pub fn from_list_method(method: &Method) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|kind| &kind.list_method() == method)
    }

    /// The kind a call method targets (`resources/read` → `Resource`).
    pub fn from_call_method(method: &Method) -> Option<Self> {
        match method {
            Method::ToolsCall => Some(Self::Tool),
            Method::PromptsGet => Some(Self::Prompt),
            Method::ResourcesRead => Some(Self::Resource),
            _ => None,
        }
    }

    /// The array field of the list result.
    pub fn result_field(self) -> &'static str {
        match self {
            Self::Tool => "tools",
            Self::Prompt => "prompts",
            Self::Resource => "resources",
            Self::ResourceTemplate => "resourceTemplates",
        }
    }

    /// The field that identifies an item.
    pub fn key_field(self) -> &'static str {
        match self {
            Self::Tool | Self::Prompt => "name",
            Self::Resource => "uri",
            Self::ResourceTemplate => "uriTemplate",
        }
    }
}

/// One listed item.
#[derive(Clone, Debug, PartialEq)]
pub struct CatalogItem {
    /// Its kind.
    pub kind: ItemKind,
    /// Its name (or URI).
    pub key: String,
    /// The definition exactly as listed.
    pub definition: Value,
}

/// What changed between two complete lists of one kind.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ListDiff {
    /// New keys, in list order.
    pub added: Vec<String>,
    /// Keys no longer listed, in previous list order.
    pub removed: Vec<String>,
    /// Keys whose definition differs, in list order.
    pub changed: Vec<String>,
}

impl ListDiff {
    /// True when nothing changed.
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.changed.is_empty()
    }
}

type Items = IndexMap<String, CatalogItem>;

/// What the server actually lists, per kind.
#[derive(Clone, Debug, Default)]
pub struct UpstreamCatalog {
    items: HashMap<ItemKind, Items>,
    staging: HashMap<ItemKind, Items>,
}

impl UpstreamCatalog {
    /// Feeds one page of a list result. The first page resets the staging map; the last
    /// page swaps it in and returns the diff against the previous complete list. Items
    /// without a string key are skipped. A page arriving without a first page (a lost
    /// first page) still accumulates.
    pub fn apply_page(
        &mut self,
        kind: ItemKind,
        items: &[Value],
        is_first_page: bool,
        is_last_page: bool,
    ) -> Option<ListDiff> {
        if is_first_page {
            self.staging.insert(kind, Items::new());
        }
        let staging = self.staging.entry(kind).or_default();
        for definition in items {
            let Some(key) = definition.get(kind.key_field()).and_then(Value::as_str) else {
                continue;
            };
            staging.insert(
                key.to_owned(),
                CatalogItem {
                    kind,
                    key: key.to_owned(),
                    definition: definition.clone(),
                },
            );
        }
        if !is_last_page {
            return None;
        }
        let new = self.staging.remove(&kind).unwrap_or_default();
        let old = self.items.insert(kind, new).unwrap_or_default();
        let new = self.items.get(&kind)?;
        Some(diff(&old, new))
    }

    /// One item.
    pub fn get(&self, kind: ItemKind, key: &str) -> Option<&CatalogItem> {
        self.items.get(&kind)?.get(key)
    }

    /// The complete list of one kind, in list order.
    pub fn items(&self, kind: ItemKind) -> impl Iterator<Item = &CatalogItem> {
        self.items.get(&kind).into_iter().flat_map(IndexMap::values)
    }
}

fn diff(old: &Items, new: &Items) -> ListDiff {
    let mut out = ListDiff::default();
    for (key, item) in new {
        match old.get(key) {
            None => out.added.push(key.clone()),
            Some(previous) if previous.definition != item.definition => {
                out.changed.push(key.clone());
            }
            Some(_) => {}
        }
    }
    out.removed = old
        .keys()
        .filter(|key| !new.contains_key(*key))
        .cloned()
        .collect();
    out
}

/// Why an item is withheld from the host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockReason {
    /// Its definition no longer matches the lock file (a rug pull).
    LockMismatch {
        /// The significant fields that changed (`(other)` when only others did).
        fields_changed: Vec<String>,
    },
    /// Locked mode and the item isn't pinned.
    Unpinned,
    /// Hidden by policy.
    Hidden,
    /// Its `x-mcp-header` annotations are invalid (HTTP clients must exclude it).
    InvalidHeaders,
    /// Its text is unsafe (hidden tag characters, an invalid name); the rule says which.
    UnsafeText(String),
}

/// The reason as the host and the model read it, after "`<name>` is blocked: ".
impl std::fmt::Display for BlockReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LockMismatch { fields_changed } => write!(
                f,
                "its definition changed since it was pinned in mcp.lock.json ({}); review the change and re-pin it with `aircurtain lock --update`",
                fields_changed.join(", ")
            ),
            Self::Unpinned => f.write_str("it isn't pinned in mcp.lock.json (--locked)"),
            Self::Hidden => f.write_str("it is hidden by mcp-policy.yaml"),
            Self::InvalidHeaders => f.write_str("its x-mcp-header annotations are invalid"),
            Self::UnsafeText(rule) => write!(f, "its text is unsafe ({rule})"),
        }
    }
}

/// What the host sees, plus what was withheld and why.
#[derive(Clone, Debug, Default)]
pub struct VirtualCatalog {
    /// Visible items, as the host sees them.
    pub visible: IndexMap<(ItemKind, String), Value>,
    /// Withheld items.
    pub blocked: HashMap<(ItemKind, String), BlockReason>,
}

/// One list page as the policy shapes it (E10-EN03-T04): `CatalogCommit` stores the
/// verified `upstream` items, and withholds the `hidden` keys from the host.
#[derive(Clone, Debug, PartialEq)]
pub struct VirtualPage {
    /// The kind.
    pub kind: ItemKind,
    /// The items as they reached the policy stage (after the floor's lock and Unicode
    /// checks), with their real schemas.
    pub upstream: Vec<Value>,
    /// Keys the policy hides.
    pub hidden: Vec<String>,
}

/// The host sees exactly the upstream catalog (dev mode). In policy mode the
/// `CatalogVirtualizer` hands `CatalogCommit` a [`VirtualPage`] instead.
pub fn virtualize_identity(upstream: &UpstreamCatalog) -> VirtualCatalog {
    let mut out = VirtualCatalog::default();
    for kind in ItemKind::ALL {
        for item in upstream.items(kind) {
            out.visible
                .insert((kind, item.key.clone()), item.definition.clone());
        }
    }
    out
}

/// `(server, session)`: the session is `None` in the modern era.
pub type StoreKey = (Arc<str>, Option<Arc<str>>);

/// Catalogs keyed by server, and by session in the legacy era (each legacy session
/// negotiates on its own; modern servers are stateless and share one catalog).
#[derive(Debug, Default)]
pub struct CatalogStore {
    map: Mutex<HashMap<StoreKey, CatalogHandle>>,
}

impl CatalogStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// The store key for a server and session in `era`.
    pub fn key(server: &str, era: &Era, session: &str) -> StoreKey {
        let session = match era {
            Era::Modern(_) => None,
            _ => Some(Arc::from(session)),
        };
        (Arc::from(server), session)
    }

    /// The catalog for a server and session, created cold on first use.
    pub fn get_or_create(&self, server: &str, era: &Era, session: &str) -> CatalogHandle {
        let key = Self::key(server, era, session);
        self.map
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(key)
            .or_default()
            .clone()
    }
}
