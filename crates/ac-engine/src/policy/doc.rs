//! The `mcp-policy.yaml` document model (plan §9.3, §9.4), deserialized with serde-saphyr
//! (ADR-0003). Every struct rejects unknown fields. Values whose location matters later
//! (CEL rules, locks, context values, tool rules) are wrapped in [`Spanned`] so errors
//! and write-back patches can point at `file:line:col`.
//!
//! The model serializes back to plain values (spans dropped), which is how two documents
//! are compared semantically ([`PolicyDoc::semantic`]).

use indexmap::IndexMap;
use serde::{Deserialize, Serialize, de::IgnoredAny};
use serde_saphyr::Spanned;

/// `mode:` in the file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DocMode {
    /// Deny what the policy doesn't allow.
    #[default]
    Enforce,
    /// Record would-deny findings; never block (Sublayer 1 still does).
    Monitor,
}

/// How policy denies of `tools/call` reach the host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DenyStyleDoc {
    /// A tool result with `isError: true` (the LLM reads the reason).
    #[default]
    ToolError,
    /// A JSON-RPC error.
    RpcError,
}

/// `defaults:`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Defaults {
    /// How denies are delivered.
    #[serde(default)]
    pub deny_style: DenyStyleDoc,
    /// Rejected at load time with a pointer to the per-server `"*"` rule; parsed only to
    /// give that specific error.
    #[serde(default, skip_serializing)]
    pub unknown_tools: Option<Spanned<IgnoredAny>>,
}

/// The whole file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyDoc {
    /// Must be 1.
    pub version: Spanned<u32>,
    /// `enforce` (default) or `monitor`.
    #[serde(default)]
    pub mode: Option<DocMode>,
    /// Defaults.
    #[serde(default)]
    pub defaults: Defaults,
    /// Values usable as `${ctx:…}` (and as `ctx.*` in CEL).
    #[serde(default)]
    pub context: IndexMap<String, Spanned<String>>,
    /// Environment variables CEL may read as `env.*`.
    #[serde(default)]
    pub env_allow: Vec<String>,
    /// Floor settings: may only tighten (E09-EN02-T07).
    #[serde(default)]
    pub floor: Option<FloorYaml>,
    /// Per-server rules, keyed by server name (`--name` / host-config key).
    #[serde(default)]
    pub servers: IndexMap<String, ServerPolicy>,
}

impl PolicyDoc {
    /// The document without source locations, for semantic comparison.
    pub fn semantic(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }
}

/// `floor:` (tighten-only, validated in `floor::config`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FloorYaml {
    /// Lower the frame size cap.
    #[serde(default)]
    pub max_frame_bytes: Option<u64>,
    /// Lower the in-flight cap.
    #[serde(default)]
    pub max_inflight: Option<u64>,
    /// Lock verification: may only be `true` (turning it off takes
    /// `--unsafe-ignore-lock`).
    #[serde(default)]
    pub lock_verification: Option<bool>,
    /// `hide` (default) or `block_all`.
    #[serde(default)]
    pub lock_on_mismatch: Option<LockOnMismatch>,
    /// Hosts tool-call URLs may reach (narrows the CLI allowlist).
    #[serde(default)]
    pub allow_hosts: Option<Vec<String>>,
    /// SSRF options.
    #[serde(default)]
    pub ssrf: Option<SsrfYaml>,
    /// Lower the per-rule CEL deadline (milliseconds).
    #[serde(default)]
    pub cel_deadline_ms: Option<u64>,
}

/// `floor.lock_on_mismatch`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LockOnMismatch {
    /// Hide and block the drifted item.
    Hide,
    /// Deny the whole list.
    BlockAll,
}

/// `floor.ssrf`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SsrfYaml {
    /// `true` for every tool, or the tools to resolve names for.
    #[serde(default)]
    pub resolve: Option<ResolveYaml>,
}

/// `floor.ssrf.resolve`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ResolveYaml {
    /// All tools (or none).
    All(bool),
    /// These tools.
    Tools(Vec<String>),
}

/// `servers.<name>`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerPolicy {
    /// Tool rules by exact name or glob (`"*"` allows a whole server explicitly).
    #[serde(default)]
    pub tools: IndexMap<String, Spanned<ToolRule>>,
    /// Allowed prompts; absent → none in policy mode.
    #[serde(default)]
    pub prompts: Option<AllowList>,
    /// Allowed resources.
    #[serde(default)]
    pub resources: Option<ResourceRules>,
    /// What the server may ask of the host.
    #[serde(default)]
    pub client_features: Option<ClientFeatures>,
    /// The output sanitizer (E11).
    #[serde(default)]
    pub sanitizer: Option<SanitizerCfg>,
}

/// A list of names or globs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AllowList {
    /// Names or globs.
    #[serde(default)]
    pub allow: Vec<String>,
}

/// `resources:`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceRules {
    /// URI globs the host may list and read.
    #[serde(default)]
    pub allow_uris: Vec<String>,
}

/// `allow` / `deny`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AllowDeny {
    /// Allowed.
    Allow,
    /// Denied.
    Deny,
}

/// `client_features:` (plan §9.4).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientFeatures {
    /// Sampling: denied by default.
    #[serde(default)]
    pub sampling: Option<SamplingRule>,
    /// Elicitation: form allowed, URL denied by default.
    #[serde(default)]
    pub elicitation: Option<ElicitationRule>,
    /// Roots exposed to the server.
    #[serde(default)]
    pub roots: Option<RootsRule>,
}

/// `sampling: allow | deny | { max_tokens: N }`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SamplingRule {
    /// Allowed or denied outright.
    Simple(AllowDeny),
    /// Allowed with a token cap.
    Capped {
        /// The cap on `maxTokens`.
        max_tokens: u64,
    },
}

/// `elicitation: { form, url }`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ElicitationRule {
    /// Form mode (default allow).
    #[serde(default)]
    pub form: Option<AllowDeny>,
    /// URL mode (default deny).
    #[serde(default)]
    pub url: Option<UrlRule>,
}

/// `url: allow | deny | { allow_hosts: [...] }`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum UrlRule {
    /// Allowed or denied outright.
    Simple(AllowDeny),
    /// Allowed for these hosts.
    Hosts {
        /// Hosts (exact, case-insensitive).
        allow_hosts: Vec<String>,
    },
}

/// `roots: { expose: [...] }`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootsRule {
    /// Directories (or globs) the server may see; `${workspace}` expands.
    #[serde(default)]
    pub expose: Vec<Spanned<String>>,
}

/// A sanitizer action (E11).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SanitizerAction {
    /// Do nothing.
    Off,
    /// Record findings only.
    Detect,
    /// Remove the offending characters.
    Strip,
    /// Prefix a warning.
    Annotate,
    /// Replace URLs.
    Neutralize,
    /// Replace with `[REDACTED:<kind>]`.
    Redact,
    /// Replace the whole result with a tool error.
    Block,
}

/// `sanitizer.injection`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InjectionCfg {
    /// What to do below the block score.
    #[serde(default)]
    pub action: Option<SanitizerAction>,
    /// Block at or above this score (0..1).
    #[serde(default)]
    pub block_score: Option<f64>,
}

/// `servers.<name>.sanitizer` (plan §9.5).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SanitizerCfg {
    /// Scan every tool of this server (not only `untrusted_output` ones).
    #[serde(default)]
    pub all_tools: Option<bool>,
    /// Invisible characters.
    #[serde(default)]
    pub invisible_unicode: Option<SanitizerAction>,
    /// Prompt injection.
    #[serde(default)]
    pub injection: Option<InjectionCfg>,
    /// Exfiltration links.
    #[serde(default)]
    pub exfil_links: Option<SanitizerAction>,
    /// Hosts links may point to.
    #[serde(default)]
    pub allow_hosts: Option<Vec<String>>,
    /// Secrets.
    #[serde(default)]
    pub secrets: Option<SanitizerAction>,
    /// Personal data (opt-in).
    #[serde(default)]
    pub pii: Option<SanitizerAction>,
}

/// One tool rule.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolRule {
    /// Explicit allow or deny; absent with a rule present means allowed.
    #[serde(default)]
    pub allow: Option<bool>,
    /// Tags for later stages (`untrusted_output`).
    #[serde(default)]
    pub tags: Vec<String>,
    /// CEL conditions; all must hold.
    #[serde(default)]
    pub when: Vec<CelRuleDoc>,
    /// Parameter rules.
    #[serde(default)]
    pub params: IndexMap<String, ParamRule>,
    /// Hold for a local approval.
    #[serde(default)]
    pub hold: Option<HoldDoc>,
    /// Validate the final arguments against the upstream schema with no extra keys.
    #[serde(default)]
    pub strict_args: Option<bool>,
}

/// One CEL condition.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CelRuleDoc {
    /// The rule id (finding rule).
    pub id: String,
    /// The CEL expression.
    pub rule: Spanned<String>,
    /// Shown when the rule denies.
    #[serde(default)]
    pub message: Option<String>,
}

/// `on_override`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OnOverride {
    /// Deny a call that sets the locked parameter.
    Deny,
    /// Replace the host's value.
    Overwrite,
}

/// One parameter rule.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParamRule {
    /// The locked value (`${ctx:…}`, `${env:…}`, `${workspace}` expand).
    #[serde(default)]
    pub lock: Option<Spanned<String>>,
    /// Remove the parameter from the host's schema.
    #[serde(default)]
    pub hide: Option<bool>,
    /// What to do when the host sets it anyway.
    #[serde(default)]
    pub on_override: Option<OnOverride>,
    /// Path allowlist for this parameter (Windows-aware, `${workspace}` expands).
    #[serde(default)]
    pub allowed_paths: Option<Vec<Spanned<String>>>,
}

/// `hold:`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HoldDoc {
    /// How long to wait (`120s`, `2m`, `500ms`).
    pub timeout: String,
    /// What happens on timeout (default deny).
    #[serde(default)]
    pub on_timeout: Option<AllowDeny>,
}
