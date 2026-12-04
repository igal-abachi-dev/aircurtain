//! OpenAI Codex: `~/.codex/config.toml` or the project's `.codex/config.toml`,
//! `[mcp_servers.<name>]`.

use crate::hosts::{ConfigFile, Format, HostAdapter, HostEnv, HostId, Scope, Seg};

/// Printed for every project file: ADR-0006 deferred detecting how Codex records trust,
/// so we always warn.
pub const TRUST_WARNING: &str = "Codex loads project config only in trusted projects";

/// The adapter.
#[derive(Debug)]
pub struct Codex;

impl HostAdapter for Codex {
    fn id(&self) -> HostId {
        HostId::Codex
    }

    fn locate(&self, scope: Scope, env: &HostEnv) -> Vec<ConfigFile> {
        let file = |base: &std::path::Path| base.join(".codex").join("config.toml");
        match scope {
            Scope::Project => vec![
                ConfigFile::new(
                    file(&env.project),
                    scope,
                    Format::Toml,
                    self.id(),
                    vec![Seg::key("mcp_servers")],
                )
                .warn(TRUST_WARNING),
            ],
            Scope::User => vec![ConfigFile::new(
                file(&env.home),
                scope,
                Format::Toml,
                self.id(),
                vec![Seg::key("mcp_servers")],
            )],
            Scope::Local => Vec::new(),
        }
    }
}
