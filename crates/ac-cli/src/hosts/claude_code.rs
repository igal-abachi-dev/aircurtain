//! Claude Code: project `.mcp.json`; user `~/.claude.json` top-level `mcpServers`; local
//! `~/.claude.json` `projects["<dir>"].mcpServers`. Claude Code rewrites `~/.claude.json`
//! itself, so writes there are compare-and-swap.

use crate::hosts::{ConfigFile, Format, HostAdapter, HostEnv, HostId, Scope, Seg};

/// Printed when editing `~/.claude.json`.
pub const REWRITE_WARNING: &str = "Claude Code may rewrite this file; close running sessions first";

/// The adapter.
#[derive(Debug)]
pub struct ClaudeCode;

impl HostAdapter for ClaudeCode {
    fn id(&self) -> HostId {
        HostId::ClaudeCode
    }

    fn locate(&self, scope: Scope, env: &HostEnv) -> Vec<ConfigFile> {
        let user_file = env.home.join(".claude.json");
        match scope {
            Scope::Project => {
                let mut file = ConfigFile::new(
                    env.project.join(".mcp.json"),
                    scope,
                    Format::Json,
                    self.id(),
                    vec![Seg::key("mcpServers")],
                );
                file.hosts.push(HostId::Vscode);
                vec![file]
            }
            Scope::User => vec![
                ConfigFile::new(
                    user_file,
                    scope,
                    Format::Json,
                    self.id(),
                    vec![Seg::key("mcpServers")],
                )
                .warn(REWRITE_WARNING),
            ],
            Scope::Local => vec![
                ConfigFile::new(
                    user_file,
                    scope,
                    Format::Json,
                    self.id(),
                    vec![
                        Seg::key("projects"),
                        Seg::Project(env.project.clone()),
                        Seg::key("mcpServers"),
                    ],
                )
                .warn(REWRITE_WARNING),
            ],
        }
    }
}
