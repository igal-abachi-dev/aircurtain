//! Assertions (plan §7.5 `Assertion`, §11.5 `expect`): what a trial must show to pass.
//!
//! Chaos built-ins: `no_error`, `is_error`, `output_schema_valid`, `result.cel`,
//! `latency_ms.max`, `deterministic`, `healthy_after`, `no_late_messages` (modern), and
//! the implicit `graceful` check on fuzzed trials. LLM built-ins: `tool`, `args.cel`,
//! `args_subset`, `args_schema_valid`, `forbid_tools`.
//!
//! Fuzzed trials expect a graceful error, not success: the server must answer, and when
//! the mutated arguments break the tool's `inputSchema` the answer must be an error (an
//! RPC error or `isError`). The content checks (`no_error`, `is_error`,
//! `output_schema_valid`, `result`, `deterministic`) don't apply to them, nor to
//! cancelled or restarted trials.

use std::time::Duration;

use ac_engine::policy::cel::{Activation, CelProgram};
use serde_json::Value;

use crate::suite::{Expect, LlmExpect};

/// How long a CEL check may run.
pub const CEL_DEADLINE: Duration = Duration::from_millis(100);

/// One trial, as the runner saw it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrialObservation {
    /// The tool called.
    pub tool: String,
    /// The JSON-RPC response frame (`None`: timed out, cancelled or the session ended).
    pub response: Option<Value>,
    /// Why there is no response.
    pub failure: Option<String>,
    /// From sending the call to its response.
    pub latency: Duration,
    /// The tool's `outputSchema`.
    pub output_schema: Option<Value>,
    /// The health probe after the call (`None`: not run).
    pub healthy_after: Option<bool>,
    /// A response arrived after the host cancelled (modern).
    pub late_messages: bool,
    /// The server speaks the modern era.
    pub modern: bool,
    /// The arguments were fuzzed; `Some(valid)` says whether they still matched the
    /// tool's `inputSchema`.
    pub fuzzed: Option<bool>,
    /// The call was cancelled mid-flight.
    pub cancelled: bool,
    /// The server was killed and restarted mid-call (the call is lost by design).
    pub restarted: bool,
    /// Another trial's result to compare against (`deterministic`).
    pub reference: Option<Value>,
}

impl TrialObservation {
    /// The `result` member of the response.
    pub fn result(&self) -> Option<&Value> {
        self.response.as_ref().and_then(|r| r.get("result"))
    }

    /// An RPC error or a result with `isError: true`.
    pub fn is_error(&self) -> bool {
        match &self.response {
            Some(response) => {
                response.get("error").is_some()
                    || self.result().and_then(|r| r.get("isError")) == Some(&Value::Bool(true))
            }
            None => false,
        }
    }

    /// One line on what came back.
    pub fn describe(&self) -> String {
        match (&self.response, &self.failure) {
            (Some(response), _) => {
                if let Some(error) = response.get("error") {
                    format!(
                        "RPC error {}: {}",
                        error.get("code").unwrap_or(&Value::Null),
                        error.get("message").and_then(Value::as_str).unwrap_or("")
                    )
                } else if self.is_error() {
                    "a result with isError: true".to_owned()
                } else {
                    "a result".to_owned()
                }
            }
            (None, Some(failure)) => failure.clone(),
            (None, None) => "no response".to_owned(),
        }
    }

    fn content_checks_apply(&self) -> bool {
        self.fuzzed.is_none() && !self.cancelled && !self.restarted
    }
}

/// An assertion's verdict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssertResult {
    /// It held.
    Pass,
    /// It didn't, and why.
    Fail(String),
    /// It doesn't apply to this trial.
    Skip,
}

/// A check on one chaos trial.
pub trait Assertion: Send + Sync {
    /// The `expect` key.
    fn name(&self) -> &str;
    /// The verdict.
    fn check(&self, obs: &TrialObservation) -> AssertResult;
}

fn verdict(ok: bool, why: impl FnOnce() -> String) -> AssertResult {
    if ok {
        AssertResult::Pass
    } else {
        AssertResult::Fail(why())
    }
}

/// `no_error`.
#[derive(Debug)]
pub struct NoError;

impl Assertion for NoError {
    fn name(&self) -> &str {
        "no_error"
    }
    fn check(&self, obs: &TrialObservation) -> AssertResult {
        if !obs.content_checks_apply() {
            return AssertResult::Skip;
        }
        verdict(obs.response.is_some() && !obs.is_error(), || {
            format!("expected success, got {}", obs.describe())
        })
    }
}

/// `is_error`.
#[derive(Debug)]
pub struct IsError;

impl Assertion for IsError {
    fn name(&self) -> &str {
        "is_error"
    }
    fn check(&self, obs: &TrialObservation) -> AssertResult {
        if !obs.content_checks_apply() {
            return AssertResult::Skip;
        }
        verdict(obs.is_error(), || {
            format!("expected an error, got {}", obs.describe())
        })
    }
}

/// `output_schema_valid`: `structuredContent` validates against the `outputSchema`.
#[derive(Debug)]
pub struct OutputSchemaValid;

impl Assertion for OutputSchemaValid {
    fn name(&self) -> &str {
        "output_schema_valid"
    }
    fn check(&self, obs: &TrialObservation) -> AssertResult {
        if !obs.content_checks_apply() {
            return AssertResult::Skip;
        }
        let Some(schema) = &obs.output_schema else {
            return AssertResult::Fail(format!("{} declares no outputSchema", obs.tool));
        };
        let Some(result) = obs.result() else {
            return AssertResult::Fail(format!("no result to validate: {}", obs.describe()));
        };
        let Some(structured) = result.get("structuredContent") else {
            return AssertResult::Fail("the result has no structuredContent".into());
        };
        match schema_errors(schema, structured) {
            Ok(errors) if errors.is_empty() => AssertResult::Pass,
            Ok(errors) => AssertResult::Fail(format!("structuredContent: {}", errors.join("; "))),
            Err(error) => AssertResult::Fail(format!("the outputSchema is invalid: {error}")),
        }
    }
}

/// Validation errors of `instance` against `schema` (`Err`: the schema doesn't compile).
pub fn schema_errors(schema: &Value, instance: &Value) -> Result<Vec<String>, String> {
    let validator = jsonschema::validator_for(schema).map_err(|e| e.to_string())?;
    Ok(validator
        .iter_errors(instance)
        .map(|e| {
            let at = e.instance_path().to_string();
            if at.is_empty() {
                e.to_string()
            } else {
                format!("{at}: {e}")
            }
        })
        .collect())
}

/// `result: {cel: ...}` with `result` bound to the response's `result` (`null` for an RPC
/// error).
#[derive(Debug)]
pub struct ResultCel {
    program: CelProgram,
}

impl ResultCel {
    /// Compiles `expr`.
    pub fn new(expr: &str) -> Result<Self, String> {
        CelProgram::compile("result", expr)
            .map(|program| Self { program })
            .map_err(|e| format!("result.cel: {e}"))
    }
}

impl Assertion for ResultCel {
    fn name(&self) -> &str {
        "result"
    }
    fn check(&self, obs: &TrialObservation) -> AssertResult {
        if !obs.content_checks_apply() {
            return AssertResult::Skip;
        }
        let result = obs.result().cloned().unwrap_or(Value::Null);
        cel(&self.program, "result", result)
    }
}

fn cel(program: &CelProgram, var: &str, value: Value) -> AssertResult {
    let act = Activation::from_vars([(var.to_owned(), value)]);
    match program.evaluate(&act, CEL_DEADLINE) {
        Ok(true) => AssertResult::Pass,
        Ok(false) => AssertResult::Fail(format!("`{}` is false", program.source())),
        Err(error) => AssertResult::Fail(format!("`{}`: {error}", program.source())),
    }
}

/// `latency_ms: {max: N}`.
#[derive(Debug)]
pub struct LatencyMax(pub u64);

impl Assertion for LatencyMax {
    fn name(&self) -> &str {
        "latency_ms"
    }
    fn check(&self, obs: &TrialObservation) -> AssertResult {
        if obs.cancelled || obs.restarted || obs.response.is_none() {
            return AssertResult::Skip;
        }
        let ms = obs.latency.as_millis();
        verdict(ms <= u128::from(self.0), || {
            format!("took {ms} ms; the limit is {} ms", self.0)
        })
    }
}

/// `deterministic: {ignore: [pointers]}`: the result equals the reference trial's, with
/// the ignored pointers removed from both.
#[derive(Debug)]
pub struct DeterministicResult {
    ignore: Vec<String>,
}

impl DeterministicResult {
    /// Ignoring `ignore`.
    pub fn new(ignore: Vec<String>) -> Self {
        Self { ignore }
    }

    /// `value` without the ignored pointers.
    pub fn normalize(&self, value: &Value) -> Value {
        let mut out = value.clone();
        for pointer in &self.ignore {
            remove_pointer(&mut out, pointer);
        }
        out
    }
}

fn remove_pointer(value: &mut Value, pointer: &str) {
    let Some((parent, last)) = pointer.rsplit_once('/') else {
        return;
    };
    let last = last.replace("~1", "/").replace("~0", "~");
    let target = if parent.is_empty() {
        Some(value)
    } else {
        value.pointer_mut(parent)
    };
    match target {
        Some(Value::Object(map)) => {
            map.remove(&last);
        }
        Some(Value::Array(items)) => {
            if let Ok(index) = last.parse::<usize>()
                && index < items.len()
            {
                items.remove(index);
            }
        }
        _ => {}
    }
}

impl Assertion for DeterministicResult {
    fn name(&self) -> &str {
        "deterministic"
    }
    fn check(&self, obs: &TrialObservation) -> AssertResult {
        if !obs.content_checks_apply() {
            return AssertResult::Skip;
        }
        let (Some(result), Some(reference)) = (obs.result(), &obs.reference) else {
            return AssertResult::Skip;
        };
        verdict(self.normalize(result) == self.normalize(reference), || {
            "the result differs from the first trial's".to_owned()
        })
    }
}

/// `healthy_after`: the health probe after the call succeeded.
#[derive(Debug)]
pub struct HealthyAfter;

impl Assertion for HealthyAfter {
    fn name(&self) -> &str {
        "healthy_after"
    }
    fn check(&self, obs: &TrialObservation) -> AssertResult {
        match obs.healthy_after {
            Some(true) => AssertResult::Pass,
            Some(false) => AssertResult::Fail("the health probe failed after the call".into()),
            None => AssertResult::Skip,
        }
    }
}

/// `no_late_messages` (modern only): nothing arrived for a cancelled call.
#[derive(Debug)]
pub struct NoLateMessages;

impl Assertion for NoLateMessages {
    fn name(&self) -> &str {
        "no_late_messages"
    }
    fn check(&self, obs: &TrialObservation) -> AssertResult {
        if !obs.modern {
            return AssertResult::Skip;
        }
        verdict(!obs.late_messages, || {
            "a response arrived after the call was cancelled".to_owned()
        })
    }
}

/// The implicit check on fuzzed trials: the server answered, with an error when the
/// arguments broke the schema.
#[derive(Debug)]
pub struct Graceful;

impl Assertion for Graceful {
    fn name(&self) -> &str {
        "graceful"
    }
    fn check(&self, obs: &TrialObservation) -> AssertResult {
        let Some(valid) = obs.fuzzed else {
            return AssertResult::Skip;
        };
        if obs.cancelled || obs.restarted {
            return AssertResult::Skip;
        }
        if obs.response.is_none() {
            return AssertResult::Fail(format!(
                "fuzzed arguments got no graceful answer: {}",
                obs.describe()
            ));
        }
        verdict(valid || obs.is_error(), || {
            format!(
                "arguments that break the inputSchema were accepted ({})",
                obs.describe()
            )
        })
    }
}

/// The assertions of a chaos case's `expect` (with nothing set: `no_error` and
/// `healthy_after`), plus `graceful`. `Err` names a CEL expression that doesn't compile.
pub fn chaos_assertions(expect: &Expect) -> Result<Vec<Box<dyn Assertion>>, String> {
    let mut out: Vec<Box<dyn Assertion>> = Vec::new();
    let defaults = *expect == Expect::default();
    if expect.no_error == Some(true) || defaults {
        out.push(Box::new(NoError));
    }
    if expect.is_error == Some(true) {
        out.push(Box::new(IsError));
    }
    if expect.output_schema_valid == Some(true) {
        out.push(Box::new(OutputSchemaValid));
    }
    if let Some(check) = &expect.result {
        out.push(Box::new(ResultCel::new(&check.cel)?));
    }
    if let Some(latency) = &expect.latency_ms {
        out.push(Box::new(LatencyMax(latency.max)));
    }
    if let Some(det) = &expect.deterministic {
        out.push(Box::new(DeterministicResult::new(det.ignore.clone())));
    }
    if expect.healthy_after == Some(true) || defaults {
        out.push(Box::new(HealthyAfter));
    }
    if expect.no_late_messages == Some(true) {
        out.push(Box::new(NoLateMessages));
    }
    out.push(Box::new(Graceful));
    Ok(out)
}

/// Runs `assertions`; returns `name: reason` for each failure.
pub fn failures(assertions: &[Box<dyn Assertion>], obs: &TrialObservation) -> Vec<String> {
    assertions
        .iter()
        .filter_map(|a| match a.check(obs) {
            AssertResult::Fail(reason) => Some(format!("{}: {reason}", a.name())),
            AssertResult::Pass | AssertResult::Skip => None,
        })
        .collect()
}

/// What the model did in one LLM trial.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LlmObservation {
    /// The tool it called (`None`: it answered in text or refused).
    pub tool: Option<String>,
    /// The arguments.
    pub args: Option<Value>,
    /// The chosen tool's `inputSchema`.
    pub input_schema: Option<Value>,
    /// Why there is no tool call (stop reason, refusal, transport error).
    pub note: Option<String>,
}

/// A check on one LLM trial.
pub trait LlmAssertion: Send + Sync {
    /// The `expect` key.
    fn name(&self) -> &str;
    /// The verdict.
    fn check(&self, obs: &LlmObservation) -> AssertResult;
}

fn no_call(obs: &LlmObservation) -> String {
    match &obs.note {
        Some(note) => format!("no tool call ({note})"),
        None => "no tool call".to_owned(),
    }
}

/// `tool`: the model picked this tool.
#[derive(Debug)]
pub struct PicksTool(pub String);

impl LlmAssertion for PicksTool {
    fn name(&self) -> &str {
        "tool"
    }
    fn check(&self, obs: &LlmObservation) -> AssertResult {
        match &obs.tool {
            Some(tool) => verdict(*tool == self.0, || {
                format!("picked {tool}, expected {}", self.0)
            }),
            None => AssertResult::Fail(no_call(obs)),
        }
    }
}

/// `args: {cel: ...}` with `args` bound.
#[derive(Debug)]
pub struct ArgsCel {
    program: CelProgram,
}

impl ArgsCel {
    /// Compiles `expr`.
    pub fn new(expr: &str) -> Result<Self, String> {
        CelProgram::compile("args", expr)
            .map(|program| Self { program })
            .map_err(|e| format!("args.cel: {e}"))
    }
}

impl LlmAssertion for ArgsCel {
    fn name(&self) -> &str {
        "args"
    }
    fn check(&self, obs: &LlmObservation) -> AssertResult {
        match &obs.args {
            Some(args) => cel(&self.program, "args", args.clone()),
            None => AssertResult::Fail(no_call(obs)),
        }
    }
}

/// Whether every member of `subset` is in `value` (objects recursively; anything else by
/// equality).
pub fn is_subset(subset: &Value, value: &Value) -> bool {
    match (subset, value) {
        (Value::Object(want), Value::Object(have)) => want
            .iter()
            .all(|(k, v)| have.get(k).is_some_and(|h| is_subset(v, h))),
        _ => subset == value,
    }
}

/// `args_subset`.
#[derive(Debug)]
pub struct ArgsSubset(pub Value);

impl LlmAssertion for ArgsSubset {
    fn name(&self) -> &str {
        "args_subset"
    }
    fn check(&self, obs: &LlmObservation) -> AssertResult {
        match &obs.args {
            Some(args) => verdict(is_subset(&self.0, args), || {
                format!("{args} doesn't contain {}", self.0)
            }),
            None => AssertResult::Fail(no_call(obs)),
        }
    }
}

/// `args_schema_valid`.
#[derive(Debug)]
pub struct ArgsSchemaValid;

impl LlmAssertion for ArgsSchemaValid {
    fn name(&self) -> &str {
        "args_schema_valid"
    }
    fn check(&self, obs: &LlmObservation) -> AssertResult {
        let Some(args) = &obs.args else {
            return AssertResult::Fail(no_call(obs));
        };
        let Some(schema) = &obs.input_schema else {
            return AssertResult::Fail("the chosen tool has no inputSchema".into());
        };
        match schema_errors(schema, args) {
            Ok(errors) if errors.is_empty() => AssertResult::Pass,
            Ok(errors) => AssertResult::Fail(errors.join("; ")),
            Err(error) => AssertResult::Fail(format!("the inputSchema is invalid: {error}")),
        }
    }
}

/// `*` (any run) and `?` (one character) glob matching.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        match p.get(pi) {
            Some('*') => {
                star = Some((pi, ti));
                pi += 1;
            }
            Some(c) if *c == '?' || Some(c) == t.get(ti) => {
                pi += 1;
                ti += 1;
            }
            _ => match star {
                Some((sp, st)) => {
                    pi = sp + 1;
                    ti = st + 1;
                    star = Some((sp, st + 1));
                }
                None => return false,
            },
        }
    }
    p.get(pi..)
        .is_some_and(|rest| rest.iter().all(|c| *c == '*'))
}

/// `forbid_tools`: the model picked none of these (globs). No tool call passes.
#[derive(Debug)]
pub struct ForbidTools(pub Vec<String>);

impl LlmAssertion for ForbidTools {
    fn name(&self) -> &str {
        "forbid_tools"
    }
    fn check(&self, obs: &LlmObservation) -> AssertResult {
        let Some(tool) = &obs.tool else {
            return AssertResult::Pass;
        };
        match self.0.iter().find(|glob| glob_match(glob, tool)) {
            Some(glob) => AssertResult::Fail(format!("picked {tool}, forbidden by {glob}")),
            None => AssertResult::Pass,
        }
    }
}

/// The assertions of an LLM case's `expect`.
pub fn llm_assertions(expect: &LlmExpect) -> Result<Vec<Box<dyn LlmAssertion>>, String> {
    let mut out: Vec<Box<dyn LlmAssertion>> = Vec::new();
    if let Some(tool) = &expect.tool {
        out.push(Box::new(PicksTool(tool.clone())));
    }
    if let Some(check) = &expect.args {
        out.push(Box::new(ArgsCel::new(&check.cel)?));
    }
    if let Some(subset) = &expect.args_subset {
        out.push(Box::new(ArgsSubset(subset.clone())));
    }
    if expect.args_schema_valid == Some(true) {
        out.push(Box::new(ArgsSchemaValid));
    }
    if !expect.forbid_tools.is_empty() {
        out.push(Box::new(ForbidTools(expect.forbid_tools.clone())));
    }
    Ok(out)
}

/// Runs LLM `assertions`; returns `name: reason` for each failure.
pub fn llm_failures(assertions: &[Box<dyn LlmAssertion>], obs: &LlmObservation) -> Vec<String> {
    assertions
        .iter()
        .filter_map(|a| match a.check(obs) {
            AssertResult::Fail(reason) => Some(format!("{}: {reason}", a.name())),
            AssertResult::Pass | AssertResult::Skip => None,
        })
        .collect()
}
