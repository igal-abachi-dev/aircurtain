//! Claude Desktop: `claude_desktop_config.json`, `mcpServers` (Windows and macOS only).

use crate::hosts::{ConfigFile, Format, HostAdapter, HostEnv, HostId, Scope, Seg};

/// The adapter.
#[derive(Debug)]
pub struct ClaudeDesktop;

impl HostAdapter for ClaudeDesktop {
    fn id(&self) -> HostId {
        HostId::ClaudeDesktop
    }

    fn locate(&self, scope: Scope, env: &HostEnv) -> Vec<ConfigFile> {
        if scope != Scope::User || !(cfg!(windows) || cfg!(target_os = "macos")) {
            return Vec::new();
        }
        vec![ConfigFile::new(
            env.app_config
                .join("Claude")
                .join("claude_desktop_config.json"),
            Scope::User,
            Format::Json,
            self.id(),
            vec![Seg::key("mcpServers")],
        )]
    }
}
