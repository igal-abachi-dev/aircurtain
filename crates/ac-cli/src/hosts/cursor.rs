//! Cursor: `.cursor/mcp.json` in the project or the home directory, `mcpServers`.

use crate::hosts::{ConfigFile, Format, HostAdapter, HostEnv, HostId, Scope, Seg};

/// The adapter.
#[derive(Debug)]
pub struct Cursor;

impl HostAdapter for Cursor {
    fn id(&self) -> HostId {
        HostId::Cursor
    }

    fn locate(&self, scope: Scope, env: &HostEnv) -> Vec<ConfigFile> {
        let base = match scope {
            Scope::Project => &env.project,
            Scope::User => &env.home,
            Scope::Local => return Vec::new(),
        };
        vec![ConfigFile::new(
            base.join(".cursor").join("mcp.json"),
            scope,
            Format::Json,
            self.id(),
            vec![Seg::key("mcpServers")],
        )]
    }
}
