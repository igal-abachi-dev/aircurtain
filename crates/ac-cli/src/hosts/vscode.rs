//! VS Code: `.vscode/mcp.json` and the user `mcp.json` (every profile, and Insiders) use
//! `servers`; the root `.mcp.json` (`mcpServers`) is shared with Claude Code.

use crate::hosts::{ConfigFile, Format, HostAdapter, HostEnv, HostId, Scope, Seg};

/// The adapter.
#[derive(Debug)]
pub struct Vscode;

impl HostAdapter for Vscode {
    fn id(&self) -> HostId {
        HostId::Vscode
    }

    fn locate(&self, scope: Scope, env: &HostEnv) -> Vec<ConfigFile> {
        let servers = || vec![Seg::key("servers")];
        match scope {
            Scope::Project => {
                let mut root = ConfigFile::new(
                    env.project.join(".mcp.json"),
                    scope,
                    Format::Json,
                    HostId::ClaudeCode,
                    vec![Seg::key("mcpServers")],
                );
                root.hosts.push(self.id());
                vec![
                    ConfigFile::new(
                        env.project.join(".vscode").join("mcp.json"),
                        scope,
                        Format::Json,
                        self.id(),
                        servers(),
                    ),
                    root,
                ]
            }
            Scope::User => {
                let mut files = Vec::new();
                for product in ["Code", "Code - Insiders"] {
                    let user = env.app_config.join(product).join("User");
                    files.push(ConfigFile::new(
                        user.join("mcp.json"),
                        scope,
                        Format::Json,
                        self.id(),
                        servers(),
                    ));
                    let mut profiles: Vec<_> = std::fs::read_dir(user.join("profiles"))
                        .into_iter()
                        .flatten()
                        .flatten()
                        .map(|e| e.path().join("mcp.json"))
                        .collect();
                    profiles.sort();
                    for profile in profiles {
                        files.push(ConfigFile::new(
                            profile,
                            scope,
                            Format::Json,
                            self.id(),
                            servers(),
                        ));
                    }
                }
                files
            }
            Scope::Local => Vec::new(),
        }
    }
}
