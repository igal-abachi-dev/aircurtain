//! Response mocks (plan §9.5 callouts, §12.1 #3 "Mock this response"): a `tools/call`
//! that matches an enabled rule is answered from the rule without contacting the
//! server. The trace records it as `mocked`.
//!
//! Rules live in a per-process [`MockStore`], filled from `--mocks mocks.yaml` at
//! startup and changed at run time through the control endpoint ([`MockCmd`]).

use std::{
    path::Path,
    sync::{Arc, RwLock},
};

use ac_proto::{Method, event::ClientRequest};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ulid::Ulid;

use crate::{
    FrameCtx, Hook, Interceptor, Interest, Stage, Verdict,
    finding::{Action, Finding, Layer, Severity},
};

/// How a rule matches the call's arguments.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArgsMatch {
    /// The arguments equal this value.
    Exact(Value),
    /// Every key of this value is in the arguments with an equal value (recursively
    /// for objects; arrays and scalars compare whole).
    Subset(Value),
    /// Any arguments.
    #[default]
    Any,
}

impl ArgsMatch {
    /// Whether `args` match.
    pub fn matches(&self, args: &Value) -> bool {
        match self {
            Self::Exact(want) => want == args,
            Self::Subset(want) => subset(want, args),
            Self::Any => true,
        }
    }
}

fn subset(want: &Value, got: &Value) -> bool {
    match (want, got) {
        (Value::Object(want), Value::Object(got)) => want
            .iter()
            .all(|(key, w)| got.get(key).is_some_and(|g| subset(w, g))),
        _ => want == got,
    }
}

fn new_id() -> String {
    format!("mock_{}", Ulid::new())
}

fn yes() -> bool {
    true
}

/// One mock.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MockRule {
    /// Its id (generated when absent).
    #[serde(default = "new_id")]
    pub id: String,
    /// The server it applies to; `None` for any.
    #[serde(default)]
    pub server: Option<String>,
    /// The tool.
    pub tool: String,
    /// The argument match (`exact: {…}`, `subset: {…}`, or absent for any).
    #[serde(default, rename = "args")]
    pub args_match: ArgsMatch,
    /// The `tools/call` result to answer with.
    pub result: Value,
    /// Whether it is active.
    #[serde(default = "yes")]
    pub enabled: bool,
}

impl MockRule {
    fn applies(&self, server: &str, tool: &str, args: &Value) -> bool {
        self.enabled
            && self.tool == tool
            && self.server.as_deref().is_none_or(|s| s == server)
            && self.args_match.matches(args)
    }
}

/// A change to the mock store (the control endpoint's `POST /control/v1/mocks` body).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum MockCmd {
    /// Add a rule (replacing one with the same id).
    Add {
        /// The rule.
        #[serde(flatten)]
        rule: Box<MockRule>,
    },
    /// Remove a rule.
    Remove {
        /// Its id.
        id: String,
    },
    /// Enable or disable a rule; flip it when `enabled` is absent.
    Toggle {
        /// Its id.
        id: String,
        /// The new state.
        #[serde(default)]
        enabled: Option<bool>,
    },
}

/// The mocks file (`--mocks mocks.yaml`).
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct MockFile {
    #[serde(default)]
    mocks: Vec<MockRule>,
}

/// A mocks file problem.
#[derive(Debug, thiserror::Error)]
pub enum MockError {
    /// Unreadable.
    #[error("cannot read {path}: {source}")]
    Io {
        /// The file.
        path: String,
        /// Why.
        source: std::io::Error,
    },
    /// Not a valid mocks file.
    #[error("{path}: {message}")]
    Invalid {
        /// The file.
        path: String,
        /// Why.
        message: String,
    },
    /// No such rule.
    #[error("unknown mock {0}")]
    Unknown(String),
}

/// The process's mock rules, shared by the callout and the control endpoint.
#[derive(Clone, Debug, Default)]
pub struct MockStore {
    rules: Arc<RwLock<Vec<MockRule>>>,
}

impl MockStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Loads `mocks:` from a YAML file.
    pub fn load(path: &Path) -> Result<Self, MockError> {
        let text = std::fs::read_to_string(path).map_err(|source| MockError::Io {
            path: path.display().to_string(),
            source,
        })?;
        let file: MockFile = serde_saphyr::from_str(&text).map_err(|e| MockError::Invalid {
            path: path.display().to_string(),
            message: e.to_string(),
        })?;
        let store = Self::new();
        for rule in file.mocks {
            store.add(rule);
        }
        Ok(store)
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, Vec<MockRule>> {
        self.rules
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// All rules, in match order.
    pub fn list(&self) -> Vec<MockRule> {
        self.rules
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Adds `rule` (replacing one with the same id); returns its id.
    pub fn add(&self, rule: MockRule) -> String {
        let id = rule.id.clone();
        let mut rules = self.write();
        match rules.iter_mut().find(|r| r.id == id) {
            Some(existing) => *existing = rule,
            None => rules.push(rule),
        }
        id
    }

    /// Removes a rule.
    pub fn remove(&self, id: &str) -> Result<(), MockError> {
        let mut rules = self.write();
        let before = rules.len();
        rules.retain(|r| r.id != id);
        if rules.len() == before {
            return Err(MockError::Unknown(id.to_owned()));
        }
        Ok(())
    }

    /// Sets (or flips) a rule's `enabled`; returns the new state.
    pub fn toggle(&self, id: &str, enabled: Option<bool>) -> Result<bool, MockError> {
        let mut rules = self.write();
        let rule = rules
            .iter_mut()
            .find(|r| r.id == id)
            .ok_or_else(|| MockError::Unknown(id.to_owned()))?;
        rule.enabled = enabled.unwrap_or(!rule.enabled);
        Ok(rule.enabled)
    }

    /// Applies a control command; returns the affected rule id.
    pub fn apply(&self, cmd: MockCmd) -> Result<String, MockError> {
        match cmd {
            MockCmd::Add { rule } => Ok(self.add(*rule)),
            MockCmd::Remove { id } => self.remove(&id).map(|()| id),
            MockCmd::Toggle { id, enabled } => self.toggle(&id, enabled).map(|_| id),
        }
    }

    /// The first enabled rule matching the call: `(id, result)`.
    pub fn find(&self, server: &str, tool: &str, args: &Value) -> Option<(String, Value)> {
        self.rules
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|r| r.applies(server, tool, args))
            .map(|r| (r.id.clone(), r.result.clone()))
    }
}

/// The finding recorded on a mocked call.
pub const RULE: &str = "mocked";

/// Answers matching `tools/call` requests from the [`MockStore`].
#[derive(Clone, Debug, Default)]
pub struct MockCallout {
    store: MockStore,
}

impl MockCallout {
    /// A callout over `store`.
    pub fn new(store: MockStore) -> Self {
        Self { store }
    }
}

impl Interceptor for MockCallout {
    fn name(&self) -> &'static str {
        "mock"
    }

    fn stage(&self) -> Stage {
        Stage::Callout
    }

    fn interest(&self) -> Interest {
        Interest::hooks(Hook::ClientRequest).methods([Method::ToolsCall])
    }

    fn on_client_request(&self, cx: &mut FrameCtx, ev: &ClientRequest<'_>) -> Verdict {
        let Some(params) = ev.params else {
            return Verdict::Allow;
        };
        let Some(tool) = params.get("name").and_then(Value::as_str) else {
            return Verdict::Allow;
        };
        let empty = Value::Object(serde_json::Map::new());
        let args = params.get("arguments").unwrap_or(&empty);
        let Some((id, result)) = self.store.find(&cx.session.name, tool, args) else {
            return Verdict::Allow;
        };
        cx.add(Finding::new(
            Layer::Callout,
            RULE,
            Severity::Info,
            Action::Annotated,
            format!("{tool} answered by mock {id}; the server was not called"),
        ));
        Verdict::Respond(result)
    }
}
