//! `bench.yaml` (plan §11.5): the server under test, defaults, gates, chaos profiles,
//! chaos cases and the optional LLM routing block.
//!
//! Every map rejects unknown keys; errors carry `file:line:column`. Defaults are merged
//! into each case ([`Suite::resolved`]).

use std::{path::Path, time::Duration};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Why a suite can't be used.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SuiteError {
    /// The file couldn't be read.
    #[error("{file}: {message}")]
    Read {
        /// The file.
        file: String,
        /// Why.
        message: String,
    },
    /// YAML or shape error at a position.
    #[error("{file}:{line}:{column}: {message}")]
    Parse {
        /// The file.
        file: String,
        /// 1-based line.
        line: u64,
        /// 1-based column.
        column: u64,
        /// Why.
        message: String,
    },
    /// The suite parsed but is inconsistent.
    #[error("{file}: {message}")]
    Invalid {
        /// The file.
        file: String,
        /// Why.
        message: String,
    },
}

/// A whole `bench.yaml`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Suite {
    /// Always 1.
    pub version: u32,
    /// The server under test.
    pub server: ServerSpec,
    /// Per-case defaults.
    #[serde(default)]
    pub defaults: Defaults,
    /// CI gates.
    #[serde(default)]
    pub gates: Gates,
    /// Fault profiles.
    #[serde(default)]
    pub chaos: ChaosSpec,
    /// Server-directed chaos cases.
    #[serde(default)]
    pub cases: Vec<Case>,
    /// LLM routing cases (opt-in).
    #[serde(default)]
    pub llm: Option<LlmSpec>,
}

/// `server:`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerSpec {
    /// The server name (as `--name`; policy rules are keyed on it).
    pub name: String,
    /// A stdio command.
    #[serde(default)]
    pub command: Option<Vec<String>>,
    /// A Streamable HTTP URL.
    #[serde(default)]
    pub url: Option<String>,
    /// The policy file, run through the same pipeline as production.
    #[serde(default)]
    pub policy: Option<String>,
    /// The lockfile.
    #[serde(default)]
    pub lock: Option<String>,
}

/// `defaults:`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Defaults {
    /// Trials per case.
    pub n: u32,
    /// The k of pass^k.
    pub k: u32,
    /// Per-call timeout (`10s`, `500ms`).
    pub timeout: String,
    /// The master seed.
    pub seed: u64,
    /// Trials in flight at once.
    pub concurrency: u32,
}

impl Default for Defaults {
    fn default() -> Self {
        Self {
            n: 10,
            k: 5,
            timeout: "10s".to_owned(),
            seed: 42,
            concurrency: 4,
        }
    }
}

/// `gates:`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gates {
    /// Suite-level pass^k.
    #[serde(default)]
    pub pass_hat_k: Option<PassHatKGate>,
    /// Suite p95 latency ceiling.
    #[serde(default)]
    pub latency_p95_ms: Option<u64>,
    /// Lint limits.
    #[serde(default)]
    pub lint: Option<LintGate>,
}

/// `gates.pass_hat_k`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PassHatKGate {
    /// Which k.
    pub k: u32,
    /// The minimum suite pass^k.
    pub min: f64,
}

/// `gates.lint`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LintGate {
    /// At most this many `error` findings.
    #[serde(default)]
    pub max_errors: Option<u64>,
    /// At most this many tokens for the whole tool list.
    #[serde(default)]
    pub max_tool_tokens: Option<u64>,
}

/// `chaos:`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChaosSpec {
    /// Named fault profiles.
    #[serde(default)]
    pub profiles: IndexMap<String, Profile>,
}

/// One profile: each fault with its parameters (plan §11.1, both directions).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    /// Schema-aware argument fuzzing.
    #[serde(default)]
    pub arg_fuzz: Option<ArgFuzz>,
    /// Truncated JSON, bad UTF-8 or a wrong `jsonrpc`.
    #[serde(default)]
    pub malformed_frame: Option<Chance>,
    /// Cancel the call after a delay.
    #[serde(default)]
    pub cancel_midflight: Option<CancelMidflight>,
    /// Concurrent duplicates of the call.
    #[serde(default)]
    pub burst: Option<Burst>,
    /// Pause reading the server's output.
    #[serde(default)]
    pub slow_reader: Option<SlowReader>,
    /// Kill the server mid-call and respawn it (modern era).
    #[serde(default)]
    pub restart: Option<Chance>,
    /// Send the same request twice.
    #[serde(default)]
    pub duplicate_request: Option<Chance>,
    /// Host-directed: answer with an error.
    #[serde(default)]
    pub error_rate: Option<ErrorRate>,
    /// Host-directed: delay answers.
    #[serde(default)]
    pub latency: Option<Latency>,
    /// Host-directed: never answer.
    #[serde(default)]
    pub timeout: Option<Chance>,
    /// Host-directed: drop notifications.
    #[serde(default)]
    pub drop_notification: Option<Chance>,
    /// Host-directed: shuffle buffered responses.
    #[serde(default)]
    pub reorder: Option<Chance>,
    /// Host-directed: answer twice.
    #[serde(default)]
    pub duplicate_response: Option<Chance>,
    /// Host-directed bytes: half a frame.
    #[serde(default)]
    pub truncate: Option<Chance>,
    /// Host-directed bytes: an unterminated object.
    #[serde(default)]
    pub malformed: Option<Chance>,
}

fn one() -> f64 {
    1.0
}

/// A fault that fires with probability `p` (default 1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Chance {
    /// The probability, 0 to 1.
    #[serde(default = "one")]
    pub p: f64,
}

impl Default for Chance {
    fn default() -> Self {
        Self { p: 1.0 }
    }
}

/// `arg_fuzz`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArgFuzz {
    /// The probability per trial.
    #[serde(default = "one")]
    pub p: f64,
    /// Which mutations (all when empty).
    #[serde(default)]
    pub strategies: Vec<FuzzStrategy>,
}

/// An `arg_fuzz` strategy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FuzzStrategy {
    /// min−1, max+1, empty string, maxLength+1.
    Boundary,
    /// string↔number, null, array for a scalar.
    TypeConfusion,
    /// Zero-width, RTL override, emoji, NFC/NFD variants.
    Unicode,
    /// A 1 MiB string.
    Oversize,
    /// Drop a required key.
    MissingRequired,
    /// Add an unknown property.
    UnknownProps,
}

impl FuzzStrategy {
    /// Every strategy, in a fixed order.
    pub const ALL: [Self; 6] = [
        Self::Boundary,
        Self::TypeConfusion,
        Self::Unicode,
        Self::Oversize,
        Self::MissingRequired,
        Self::UnknownProps,
    ];

    /// The YAML name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Boundary => "boundary",
            Self::TypeConfusion => "type_confusion",
            Self::Unicode => "unicode",
            Self::Oversize => "oversize",
            Self::MissingRequired => "missing_required",
            Self::UnknownProps => "unknown_props",
        }
    }
}

/// `cancel_midflight`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CancelMidflight {
    /// The probability per trial.
    #[serde(default = "one")]
    pub p: f64,
    /// The delay range `[min, max]` in milliseconds.
    #[serde(default = "default_after")]
    pub after_ms: [u64; 2],
}

fn default_after() -> [u64; 2] {
    [5, 200]
}

/// `burst`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Burst {
    /// The probability per trial.
    #[serde(default = "one")]
    pub p: f64,
    /// Concurrent copies.
    pub size: u32,
}

/// `slow_reader`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlowReader {
    /// The probability per trial.
    #[serde(default = "one")]
    pub p: f64,
    /// The pause in milliseconds.
    #[serde(default = "default_slow")]
    pub ms: u64,
}

fn default_slow() -> u64 {
    200
}

/// `error_rate`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ErrorRate {
    /// The probability per answer.
    pub p: f64,
    /// What kind of error.
    #[serde(default)]
    pub kind: ErrorKind,
}

/// `error_rate.kind`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// A JSON-RPC error.
    #[default]
    RpcError,
    /// A `CallToolResult` with `isError: true`.
    ToolError,
    /// HTTP 429 with `Retry-After` (HTTP downstream only).
    Http429,
}

/// `latency`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Latency {
    /// The probability per answer.
    #[serde(default = "one")]
    pub p: f64,
    /// The delay range `[min, max]` in milliseconds.
    pub ms: [u64; 2],
}

/// One chaos case.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Case {
    /// Unique id.
    pub id: String,
    /// The call.
    pub call: Call,
    /// Profiles to apply.
    #[serde(default)]
    pub chaos: Vec<String>,
    /// What must hold.
    #[serde(default)]
    pub expect: Expect,
    /// Overrides of the defaults.
    #[serde(default)]
    pub n: Option<u32>,
    /// Overrides of the defaults.
    #[serde(default)]
    pub k: Option<u32>,
    /// Overrides of the defaults.
    #[serde(default)]
    pub timeout: Option<String>,
}

/// `call:`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Call {
    /// The tool.
    pub tool: String,
    /// Its arguments.
    #[serde(default = "empty_object")]
    pub args: Value,
}

fn empty_object() -> Value {
    Value::Object(serde_json::Map::new())
}

/// `expect:` of a chaos case.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Expect {
    /// No RPC error and no `isError` (un-fuzzed trials).
    #[serde(default)]
    pub no_error: Option<bool>,
    /// An error is expected.
    #[serde(default)]
    pub is_error: Option<bool>,
    /// `structuredContent` validates against the tool's `outputSchema`.
    #[serde(default)]
    pub output_schema_valid: Option<bool>,
    /// A CEL check with `result` bound.
    #[serde(default)]
    pub result: Option<CelCheck>,
    /// Latency ceiling.
    #[serde(default)]
    pub latency_ms: Option<LatencyExpect>,
    /// Results agree across trials, ignoring these pointers.
    #[serde(default)]
    pub deterministic: Option<Deterministic>,
    /// The health probe succeeds after the call.
    #[serde(default)]
    pub healthy_after: Option<bool>,
    /// Nothing about the call arrives after its response (modern).
    #[serde(default)]
    pub no_late_messages: Option<bool>,
}

/// `{cel: "..."}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CelCheck {
    /// The expression.
    pub cel: String,
}

/// `latency_ms:`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LatencyExpect {
    /// The ceiling.
    pub max: u64,
}

/// `deterministic:`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Deterministic {
    /// JSON pointers into the result to ignore.
    #[serde(default)]
    pub ignore: Vec<String>,
}

/// `llm:`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LlmSpec {
    /// `anthropic` or `openai_compat`.
    pub provider: String,
    /// The model under test (required: set it to what production runs).
    #[serde(default)]
    pub model: Option<String>,
    /// `output_config.effort` (Anthropic), recorded in the run.
    #[serde(default)]
    pub effort: Option<String>,
    /// The system prompt.
    #[serde(default)]
    pub system: Option<String>,
    /// The API base URL.
    #[serde(default)]
    pub base_url: Option<String>,
    /// The `anthropic-version` header.
    #[serde(default)]
    pub anthropic_version: Option<String>,
    /// Routing cases.
    #[serde(default)]
    pub cases: Vec<LlmCase>,
}

/// One routing case.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LlmCase {
    /// Unique id.
    pub id: String,
    /// The user prompt.
    pub prompt: String,
    /// What the model must do.
    #[serde(default)]
    pub expect: LlmExpect,
    /// Overrides of the defaults.
    #[serde(default)]
    pub n: Option<u32>,
    /// Overrides of the defaults.
    #[serde(default)]
    pub k: Option<u32>,
}

/// `expect:` of an LLM case.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LlmExpect {
    /// The tool it must pick.
    #[serde(default)]
    pub tool: Option<String>,
    /// A CEL check with `args` bound.
    #[serde(default)]
    pub args: Option<CelCheck>,
    /// These keys with these values must be in the arguments.
    #[serde(default)]
    pub args_subset: Option<Value>,
    /// The arguments validate against the tool's `inputSchema`.
    #[serde(default)]
    pub args_schema_valid: Option<bool>,
    /// Globs of tools it must not pick.
    #[serde(default)]
    pub forbid_tools: Vec<String>,
}

/// A case with the defaults merged in.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedCase {
    /// The case.
    pub case: Case,
    /// Trials.
    pub n: u32,
    /// The k of pass^k.
    pub k: u32,
    /// Per-call timeout.
    pub timeout: Duration,
}

/// Parses `10s`, `500ms`, `2m`, `1h`.
pub fn parse_duration(text: &str) -> Option<Duration> {
    ac_engine::policy::compiled::parse_duration(text)
}

/// Only `chaos.profiles` of a bench file (`wrap --chaos-file`); the rest is ignored.
#[derive(Deserialize)]
struct ProfilesOnly {
    #[serde(default)]
    chaos: ChaosSpec,
}

/// Reads the named chaos profiles of the bench file `path` without validating the rest,
/// so a profiles-only file works too.
pub fn load_profiles(path: &Path) -> Result<IndexMap<String, Profile>, SuiteError> {
    let file = path.display().to_string();
    let text = std::fs::read_to_string(path).map_err(|e| SuiteError::Read {
        file: file.clone(),
        message: e.to_string(),
    })?;
    let only: ProfilesOnly = serde_saphyr::from_str(&text).map_err(|error| {
        let message = error.without_snippet().to_string();
        let message = message.lines().next().unwrap_or_default().trim().to_owned();
        match error.location() {
            Some(at) => SuiteError::Parse {
                file: file.clone(),
                line: at.line(),
                column: at.column(),
                message,
            },
            None => SuiteError::Invalid {
                file: file.clone(),
                message,
            },
        }
    })?;
    Ok(only.chaos.profiles)
}

impl Suite {
    /// Reads and validates `path`.
    pub fn load(path: &Path) -> Result<Self, SuiteError> {
        let file = path.display().to_string();
        let text = std::fs::read_to_string(path).map_err(|e| SuiteError::Read {
            file: file.clone(),
            message: e.to_string(),
        })?;
        Self::parse(&text, &file)
    }

    /// Parses and validates `text`; errors name `file`.
    pub fn parse(text: &str, file: &str) -> Result<Self, SuiteError> {
        let suite: Self = serde_saphyr::from_str(text).map_err(|error| {
            let message = error.without_snippet().to_string();
            let message = message.lines().next().unwrap_or_default().trim().to_owned();
            match error.location() {
                Some(at) => SuiteError::Parse {
                    file: file.to_owned(),
                    line: at.line(),
                    column: at.column(),
                    message,
                },
                None => SuiteError::Invalid {
                    file: file.to_owned(),
                    message,
                },
            }
        })?;
        suite.validate(file)?;
        Ok(suite)
    }

    fn validate(&self, file: &str) -> Result<(), SuiteError> {
        let invalid = |message: String| SuiteError::Invalid {
            file: file.to_owned(),
            message,
        };
        if self.version != 1 {
            return Err(invalid(format!(
                "version {} is not supported; this aircurtain reads version 1",
                self.version
            )));
        }
        match (&self.server.command, &self.server.url) {
            (Some(_), Some(_)) => {
                return Err(invalid("server: give command or url, not both".into()));
            }
            (Some(cmd), None) if cmd.is_empty() => {
                return Err(invalid("server.command is empty".into()));
            }
            _ => {}
        }
        if parse_duration(&self.defaults.timeout).is_none() {
            return Err(invalid(format!(
                "defaults.timeout: {:?} is not a duration (use 500ms, 10s, 2m)",
                self.defaults.timeout
            )));
        }
        if self.defaults.concurrency == 0 {
            return Err(invalid("defaults.concurrency must be at least 1".into()));
        }
        for (name, profile) in &self.chaos.profiles {
            for (fault, p) in profile.chances() {
                if !(0.0..=1.0).contains(&p) {
                    return Err(invalid(format!(
                        "chaos.profiles.{name}.{fault}.p: {p} is not between 0 and 1"
                    )));
                }
            }
        }
        let mut seen = std::collections::HashSet::new();
        for case in &self.cases {
            if !seen.insert(case.id.as_str()) {
                return Err(invalid(format!("case id {:?} is used twice", case.id)));
            }
            for profile in &case.chaos {
                if !self.chaos.profiles.contains_key(profile) {
                    return Err(invalid(format!(
                        "case {}: chaos profile {profile:?} is not defined under chaos.profiles",
                        case.id
                    )));
                }
            }
            if let Some(timeout) = &case.timeout
                && parse_duration(timeout).is_none()
            {
                return Err(invalid(format!(
                    "case {}: timeout {timeout:?} is not a duration",
                    case.id
                )));
            }
            let (n, k) = (
                case.n.unwrap_or(self.defaults.n),
                case.k.unwrap_or(self.defaults.k),
            );
            check_nk(&case.id, n, k).map_err(invalid)?;
        }
        check_nk("defaults", self.defaults.n, self.defaults.k).map_err(invalid)?;
        if let Some(gate) = &self.gates.pass_hat_k {
            if gate.k == 0 || gate.k > self.defaults.n {
                return Err(invalid(format!(
                    "gates.pass_hat_k.k: {} must be between 1 and n ({})",
                    gate.k, self.defaults.n
                )));
            }
            if !(0.0..=1.0).contains(&gate.min) {
                return Err(invalid(
                    "gates.pass_hat_k.min must be between 0 and 1".into(),
                ));
            }
        }
        if let Some(llm) = &self.llm {
            if llm.model.as_deref().is_none_or(str::is_empty) {
                return Err(invalid(
                    "llm.model is required: set it to the model your production agent runs".into(),
                ));
            }
            if !matches!(llm.provider.as_str(), "anthropic" | "openai_compat") {
                return Err(invalid(format!(
                    "llm.provider: {:?} is not anthropic or openai_compat",
                    llm.provider
                )));
            }
            let mut ids = std::collections::HashSet::new();
            for case in &llm.cases {
                if !ids.insert(case.id.as_str()) || seen.contains(case.id.as_str()) {
                    return Err(invalid(format!("case id {:?} is used twice", case.id)));
                }
                check_nk(
                    &case.id,
                    case.n.unwrap_or(self.defaults.n),
                    case.k.unwrap_or(self.defaults.k),
                )
                .map_err(invalid)?;
            }
        }
        Ok(())
    }

    /// The chaos cases with defaults merged in.
    pub fn resolved(&self) -> Vec<ResolvedCase> {
        let default_timeout =
            parse_duration(&self.defaults.timeout).unwrap_or(Duration::from_secs(10));
        self.cases
            .iter()
            .map(|case| ResolvedCase {
                n: case.n.unwrap_or(self.defaults.n),
                k: case.k.unwrap_or(self.defaults.k),
                timeout: case
                    .timeout
                    .as_deref()
                    .and_then(parse_duration)
                    .unwrap_or(default_timeout),
                case: case.clone(),
            })
            .collect()
    }

    /// The profiles of `case`, in the order the case names them.
    pub fn profiles_of<'a>(
        &'a self,
        case: &'a Case,
    ) -> impl Iterator<Item = (&'a str, &'a Profile)> {
        case.chaos
            .iter()
            .filter_map(|name| self.chaos.profiles.get_key_value(name))
            .map(|(name, profile)| (name.as_str(), profile))
    }
}

fn check_nk(id: &str, n: u32, k: u32) -> Result<(), String> {
    if n == 0 {
        return Err(format!("{id}: n must be at least 1"));
    }
    if k == 0 || k > n {
        return Err(format!("{id}: k ({k}) must be between 1 and n ({n})"));
    }
    Ok(())
}

impl Profile {
    /// Each configured fault with its probability.
    pub fn chances(&self) -> Vec<(&'static str, f64)> {
        let mut out = Vec::new();
        let mut add = |name: &'static str, p: Option<f64>| {
            if let Some(p) = p {
                out.push((name, p));
            }
        };
        add("arg_fuzz", self.arg_fuzz.as_ref().map(|f| f.p));
        add(
            "malformed_frame",
            self.malformed_frame.as_ref().map(|f| f.p),
        );
        add(
            "cancel_midflight",
            self.cancel_midflight.as_ref().map(|f| f.p),
        );
        add("burst", self.burst.as_ref().map(|f| f.p));
        add("slow_reader", self.slow_reader.as_ref().map(|f| f.p));
        add("restart", self.restart.as_ref().map(|f| f.p));
        add(
            "duplicate_request",
            self.duplicate_request.as_ref().map(|f| f.p),
        );
        add("error_rate", self.error_rate.as_ref().map(|f| f.p));
        add("latency", self.latency.as_ref().map(|f| f.p));
        add("timeout", self.timeout.as_ref().map(|f| f.p));
        add(
            "drop_notification",
            self.drop_notification.as_ref().map(|f| f.p),
        );
        add("reorder", self.reorder.as_ref().map(|f| f.p));
        add(
            "duplicate_response",
            self.duplicate_response.as_ref().map(|f| f.p),
        );
        add("truncate", self.truncate.as_ref().map(|f| f.p));
        add("malformed", self.malformed.as_ref().map(|f| f.p));
        out
    }
}
