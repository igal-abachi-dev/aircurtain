//! Host config adapters (plan §14.1, ADR-0006): where each AI tool keeps its MCP servers
//! and how to rewrite them in place.

pub mod claude_code;
pub mod claude_desktop;
pub mod codex;
pub mod cursor;
pub mod entry;
pub mod jsonc_edit;
pub mod splice;
pub mod toml_doc;
pub mod vscode;

use std::path::{Path, PathBuf};

pub use crate::cli::{HostId, Scope};
use crate::hosts::splice::{Action, LocatedEntry};

/// Why a host config can't be read or edited.
#[derive(Debug, thiserror::Error)]
pub enum HostError {
    /// The file doesn't parse.
    #[error("cannot parse: {0}")]
    Parse(String),
    /// An edit failed.
    #[error(transparent)]
    Splice(#[from] splice::SpliceError),
    /// Reading or writing failed.
    #[error("{0}")]
    Io(String),
    /// The file kept changing under us.
    #[error("{} kept changing while we edited it; close the host and retry", .0.display())]
    Contended(PathBuf),
}

/// One step of the key path to a servers object.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Seg {
    /// A literal key.
    Key(String),
    /// A key naming a project directory (Claude Code's `projects`), compared with
    /// separators and (on Windows) case normalized.
    Project(PathBuf),
}

impl Seg {
    /// A literal key.
    pub fn key(key: &str) -> Self {
        Self::Key(key.to_owned())
    }

    /// Whether a key in the file is this step.
    pub fn matches(&self, key: &str) -> bool {
        match self {
            Self::Key(k) => k == key,
            Self::Project(dir) => normalize(&dir.display().to_string()) == normalize(key),
        }
    }
}

fn normalize(path: &str) -> String {
    let path = path.replace('\\', "/");
    let path = path.trim_end_matches('/').to_owned();
    if cfg!(windows) {
        path.to_lowercase()
    } else {
        path
    }
}

/// The file format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// JSON / JSONC.
    Json,
    /// TOML.
    Toml,
}

/// A config file a host reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigFile {
    /// Where.
    pub path: PathBuf,
    /// Which scope it is.
    pub scope: Scope,
    /// The format.
    pub format: Format,
    /// Key paths to the servers objects inside it.
    pub containers: Vec<Vec<Seg>>,
    /// Every host that reads it (the root `.mcp.json` is shared).
    pub hosts: Vec<HostId>,
    /// Warnings to print when editing it.
    pub warnings: Vec<String>,
}

impl ConfigFile {
    /// A file read by one host, with one servers object.
    pub fn new(
        path: PathBuf,
        scope: Scope,
        format: Format,
        host: HostId,
        container: Vec<Seg>,
    ) -> Self {
        Self {
            path,
            scope,
            format,
            containers: vec![container],
            hosts: vec![host],
            warnings: Vec::new(),
        }
    }

    /// Adds a warning.
    #[must_use]
    pub fn warn(mut self, warning: &str) -> Self {
        self.warnings.push(warning.to_owned());
        self
    }
}

/// Where hosts look: the user's directories and the project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostEnv {
    /// The home directory (`USERPROFILE` / `HOME`).
    pub home: PathBuf,
    /// The roaming app-data directory (`APPDATA` on Windows, Application Support on
    /// macOS, `XDG_CONFIG_HOME` or `~/.config` on Linux).
    pub app_config: PathBuf,
    /// The project directory.
    pub project: PathBuf,
}

impl HostEnv {
    /// From the environment; `project` defaults to the current directory.
    pub fn from_env(project: Option<&Path>) -> Self {
        let var = |k: &str| {
            std::env::var_os(k)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        let home = var(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .or_else(|| directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf()))
            .unwrap_or_default();
        let app_config = if cfg!(windows) {
            var("APPDATA").unwrap_or_else(|| home.join("AppData").join("Roaming"))
        } else if cfg!(target_os = "macos") {
            home.join("Library").join("Application Support")
        } else {
            var("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"))
        };
        let cwd = std::env::current_dir().unwrap_or_default();
        let project = project.map_or(cwd.clone(), |p| {
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                cwd.join(p)
            }
        });
        Self {
            home,
            app_config,
            project: dunce::canonicalize(&project).unwrap_or(project),
        }
    }
}

/// One host's config files and edits (plan §14.1).
pub trait HostAdapter {
    /// Which host.
    fn id(&self) -> HostId;

    /// The candidate files for a scope (they may not exist).
    fn locate(&self, scope: Scope, env: &HostEnv) -> Vec<ConfigFile>;

    /// A file given with `--config`: treated like the host's user file.
    fn custom(&self, path: &Path, env: &HostEnv) -> ConfigFile {
        let mut file = self
            .locate(Scope::User, env)
            .into_iter()
            .next()
            .unwrap_or_else(|| {
                ConfigFile::new(
                    PathBuf::new(),
                    Scope::User,
                    Format::Json,
                    self.id(),
                    vec![Seg::key("mcpServers")],
                )
            });
        path.clone_into(&mut file.path);
        file
    }

    /// Every entry in `doc`.
    fn read_entries(&self, file: &ConfigFile, doc: &str) -> Result<Vec<LocatedEntry>, HostError> {
        match file.format {
            Format::Json => jsonc_edit::read(doc, &file.containers),
            Format::Toml => toml_doc::read(doc, &file.containers),
        }
    }

    /// `doc` with the edits applied (entries are matched by container and name).
    fn apply(
        &self,
        file: &ConfigFile,
        doc: &str,
        edits: &[(LocatedEntry, Action)],
    ) -> Result<String, HostError> {
        let _ = file;
        let mut splices = Vec::new();
        for (located, action) in edits {
            splices.extend(splice::plan(doc, located, action)?);
        }
        Ok(splice::apply(doc, splices)?)
    }
}

/// The adapter for a host.
pub fn adapter(host: HostId) -> Box<dyn HostAdapter> {
    match host {
        HostId::ClaudeDesktop => Box::new(claude_desktop::ClaudeDesktop),
        HostId::ClaudeCode => Box::new(claude_code::ClaudeCode),
        HostId::Cursor => Box::new(cursor::Cursor),
        HostId::Vscode => Box::new(vscode::Vscode),
        HostId::Codex => Box::new(codex::Codex),
    }
}

/// A host's display name.
pub fn display_name(host: HostId) -> &'static str {
    match host {
        HostId::ClaudeDesktop => "Claude Desktop",
        HostId::ClaudeCode => "Claude Code",
        HostId::Cursor => "Cursor",
        HostId::Vscode => "VS Code",
        HostId::Codex => "Codex",
    }
}

/// Compare-and-swap write (plan §14.1 "Safe writes"): read the file, compute the new
/// text, and write it atomically only if the file still holds what we read; otherwise
/// recompute, up to three times. `before_write` runs between the edit and the re-check
/// (tests use it to simulate a host writing concurrently).
pub fn write_cas(
    path: &Path,
    mut compute: impl FnMut(&str) -> Result<String, HostError>,
    mut before_write: impl FnMut(u32),
) -> Result<(String, String), HostError> {
    const ATTEMPTS: u32 = 3;
    for attempt in 0..ATTEMPTS {
        let before = std::fs::read_to_string(path)
            .map_err(|e| HostError::Io(format!("{}: {e}", path.display())))?;
        let after = compute(&before)?;
        before_write(attempt);
        let now = std::fs::read_to_string(path)
            .map_err(|e| HostError::Io(format!("{}: {e}", path.display())))?;
        if now != before {
            continue;
        }
        if after != before {
            ac_engine::fsutil::atomic_write(path, after.as_bytes())
                .map_err(|e| HostError::Io(e.to_string()))?;
        }
        return Ok((before, after));
    }
    Err(HostError::Contended(path.to_path_buf()))
}
