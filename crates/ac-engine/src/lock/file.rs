//! The `mcp.lock.json` model (plan §9.2): deterministic to write (maps are sorted,
//! 2-space indentation, a trailing newline) so lockfile diffs stay small and reviewable.

use std::{collections::BTreeMap, path::Path, sync::Arc};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    catalog::ItemKind,
    fsutil::{self, FsError},
    lock::hash::{DEFAULT_EXCLUDE, ItemLock},
};

/// The lockfile format this build reads and writes.
pub const LOCKFILE_VERSION: u64 = 1;

/// The default file name, at the workspace root.
pub const LOCKFILE_NAME: &str = "mcp.lock.json";

/// How the hashes were computed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hashing {
    /// `sha256`.
    pub algorithm: String,
    /// `RFC8785`.
    pub canonicalization: String,
    /// Top-level keys left out of item hashes.
    pub exclude: Vec<String>,
}

impl Default for Hashing {
    fn default() -> Self {
        Self {
            algorithm: "sha256".into(),
            canonicalization: "RFC8785".into(),
            exclude: DEFAULT_EXCLUDE.iter().map(|k| (*k).to_owned()).collect(),
        }
    }
}

/// Where a server came from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    /// The stdio command line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Vec<String>>,
    /// The Streamable HTTP URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// The server's self-description.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerInfo {
    /// `serverInfo.name`.
    pub name: String,
    /// `serverInfo.version`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// Item pins by key.
pub type ItemLocks = BTreeMap<String, ItemLock>;

/// One server's pins.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerLock {
    /// Where it came from.
    #[serde(default)]
    pub source: Source,
    /// Its `serverInfo` (a changed version is a warning).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_info: Option<ServerInfo>,
    /// The hash of its `instructions`, when it sent any.
    #[serde(default)]
    pub instructions: Option<String>,
    /// Tools by name.
    #[serde(default)]
    pub tools: ItemLocks,
    /// Prompts by name.
    #[serde(default)]
    pub prompts: ItemLocks,
    /// Static resources by URI.
    #[serde(default)]
    pub resources: ItemLocks,
    /// Resource templates by URI template.
    #[serde(default)]
    pub resource_templates: ItemLocks,
}

impl ServerLock {
    /// The pins of `kind`.
    pub fn items(&self, kind: ItemKind) -> &ItemLocks {
        match kind {
            ItemKind::Tool => &self.tools,
            ItemKind::Prompt => &self.prompts,
            ItemKind::Resource => &self.resources,
            ItemKind::ResourceTemplate => &self.resource_templates,
        }
    }

    /// The pins of `kind`, mutably.
    pub fn items_mut(&mut self, kind: ItemKind) -> &mut ItemLocks {
        match kind {
            ItemKind::Tool => &mut self.tools,
            ItemKind::Prompt => &mut self.prompts,
            ItemKind::Resource => &mut self.resources,
            ItemKind::ResourceTemplate => &mut self.resource_templates,
        }
    }
}

/// The whole `mcp.lock.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LockFile {
    /// Always [`LOCKFILE_VERSION`].
    pub lockfile_version: u64,
    /// `aircurtain <version>`.
    pub generated_by: String,
    /// How the hashes were computed.
    pub hashing: Hashing,
    /// Servers by name.
    #[serde(default)]
    pub servers: BTreeMap<String, ServerLock>,
}

/// Why a lockfile can't be used.
#[derive(Debug, thiserror::Error)]
pub enum LockFileError {
    /// Reading or writing failed.
    #[error(transparent)]
    Fs(#[from] FsError),
    /// Reading failed.
    #[error("{path}: {source}")]
    Read {
        /// The file.
        path: String,
        /// Why.
        source: std::io::Error,
    },
    /// Not valid lockfile JSON.
    #[error("invalid lockfile: {0}")]
    Parse(String),
    /// A newer format.
    #[error("lockfile version {0} is newer than this aircurtain; upgrade")]
    Newer(u64),
    /// No `lockfileVersion`, or not a supported one.
    #[error("unsupported lockfile version {0}")]
    Unsupported(String),
}

impl LockFile {
    /// An empty lockfile written by `generated_by` (e.g. `aircurtain 0.1.0`).
    pub fn new(generated_by: impl Into<String>) -> Self {
        Self {
            lockfile_version: LOCKFILE_VERSION,
            generated_by: generated_by.into(),
            hashing: Hashing::default(),
            servers: BTreeMap::new(),
        }
    }

    /// Parses lockfile text, checking the version first.
    pub fn parse(text: &str) -> Result<Self, LockFileError> {
        let value: Value =
            serde_json::from_str(text).map_err(|e| LockFileError::Parse(e.to_string()))?;
        match value.get("lockfileVersion") {
            Some(Value::Number(n)) if n.as_u64() == Some(LOCKFILE_VERSION) => {}
            Some(Value::Number(n)) => match n.as_u64() {
                Some(v) if v > LOCKFILE_VERSION => return Err(LockFileError::Newer(v)),
                _ => return Err(LockFileError::Unsupported(n.to_string())),
            },
            Some(other) => return Err(LockFileError::Unsupported(other.to_string())),
            None => return Err(LockFileError::Unsupported("(missing)".into())),
        }
        serde_json::from_value(value).map_err(|e| LockFileError::Parse(e.to_string()))
    }

    /// Reads `path`.
    pub fn read(path: &Path) -> Result<Self, LockFileError> {
        let text = std::fs::read_to_string(path).map_err(|source| LockFileError::Read {
            path: path.display().to_string(),
            source,
        })?;
        Self::parse(&text)
    }

    /// The canonical text: pretty JSON (2 spaces), sorted maps, trailing newline.
    pub fn to_text(&self) -> String {
        let mut text = serde_json::to_string_pretty(self).unwrap_or_default();
        text.push('\n');
        text
    }

    /// Writes [`Self::to_text`] to `path` atomically.
    pub fn write(&self, path: &Path) -> Result<(), LockFileError> {
        fsutil::atomic_write(path, self.to_text().as_bytes())?;
        Ok(())
    }

    /// The immutable lookup view.
    pub fn snapshot(self) -> LockSnapshot {
        LockSnapshot {
            file: Some(Arc::new(self)),
        }
    }
}

/// A lock-file snapshot, pinned for a whole frame. `none()` when there's no lockfile.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LockSnapshot {
    file: Option<Arc<LockFile>>,
}

impl LockSnapshot {
    /// No lock file.
    pub fn none() -> Self {
        Self { file: None }
    }

    /// The lockfile, if any.
    pub fn file(&self) -> Option<&LockFile> {
        self.file.as_deref()
    }

    /// Whether a lockfile is loaded.
    pub fn is_present(&self) -> bool {
        self.file.is_some()
    }

    /// The pins of `server`.
    pub fn server(&self, server: &str) -> Option<&ServerLock> {
        self.file.as_deref()?.servers.get(server)
    }

    /// The pin of `(server, kind, key)`.
    pub fn item(&self, server: &str, kind: ItemKind, key: &str) -> Option<&ItemLock> {
        self.server(server)?.items(kind).get(key)
    }

    /// The top-level keys excluded from item hashes.
    pub fn exclude(&self) -> Vec<&str> {
        match self.file.as_deref() {
            Some(file) => file.hashing.exclude.iter().map(String::as_str).collect(),
            None => DEFAULT_EXCLUDE.to_vec(),
        }
    }
}
