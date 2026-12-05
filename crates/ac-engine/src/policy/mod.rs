//! Sublayer 2: the user's policy (plan §9.3): the `mcp-policy.yaml` model and loader,
//! variable expansion, CEL, the compiled snapshot with hot reload, and the policy-stage
//! interceptors.

pub mod capability_filter;
pub mod cel;
pub mod cel_ext;
pub mod cel_rules;
pub mod compiled;
pub mod doc;
pub mod expand;
pub mod explain;
pub mod load;
pub mod param_lock;
pub mod roots_filter;
pub mod rules;
pub mod server_ask;
pub mod sql;
pub mod store;
pub mod tool_access;
pub mod virtualizer;

pub use compiled::{CompiledPolicy, CompiledTool, MatchedBy, ToolLookup};
pub use load::{Diagnostic, PolicyError, load_file, load_str};
pub use store::{PolicyLoader, PolicyStore, ReloadOutcome};

/// Every policy interceptor, in registration order (after the floor). Each one reads
/// the frame's pinned policy and does nothing in dev mode, so the set is registered
/// whatever the startup mode and a hot reload can switch modes.
pub fn standard() -> Vec<std::sync::Arc<dyn crate::Interceptor>> {
    use std::sync::Arc;
    vec![
        Arc::new(tool_access::ToolAccess::new()),
        Arc::new(param_lock::ParamLock::new()),
        Arc::new(cel_rules::CelRules::new()),
        Arc::new(virtualizer::CatalogVirtualizer::new()),
        Arc::new(capability_filter::CapabilityFilter::new()),
        Arc::new(server_ask::ServerAskPolicy::new()),
        Arc::new(roots_filter::RootsFilter::new()),
    ]
}

/// The operating mode resolved at startup (plan §9.3.0).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PolicyMode {
    /// No policy file: observe everything, enforce only the floor.
    #[default]
    Dev,
    /// A policy file is enforced.
    Policy,
    /// Policy plus a lock file; unpinned items are blocked.
    Locked,
    /// Policy denies become `would_deny` findings (plan §4.4 rule 5).
    Monitor,
}
