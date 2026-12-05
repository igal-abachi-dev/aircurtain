//! The CEL wrapper (plan §9.3.1, ADR-0002, cel 0.16.1): compile once, evaluate per frame
//! with a deadline, never panic, never hang.
//!
//! This module only *reports*: callers treat every [`CelError`] as a deny (fail closed).
//!
//! **Stack safety.** `catch_unwind` can't catch a stack overflow, and cel's parser and
//! evaluator are recursive. So expressions are bounded before they can reach the frame
//! path: at most [`MAX_DEPTH`] nesting levels (cel's own parser limit, set below its
//! default of 96), at most [`MAX_COMPREHENSION_NESTING`] nested comprehension macros
//! (`all`, `exists`, `exists_one`, `map`, `filter`), and at most [`MAX_EXPR_BYTES`].
//! Parsing runs on a dedicated thread with a large stack. With these bounds the worst
//! cases evaluate within a 1 MiB stack in a debug build (tests/cel.rs fuzzes this);
//! frame-path threads have 2 MiB.

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, LazyLock},
    time::Duration,
};

use cel::{
    Context, Env, ExecutionError, RuntimeOptions, Value as CelValue, parser::Expression,
    runtime::Deadline,
};
use serde_json::{Map, Value};

/// The default per-rule deadline (plan §9.1 "Evaluation budget").
pub const DEFAULT_DEADLINE: Duration = Duration::from_millis(2);

/// A hard cap on interpreter steps, independent of the deadline.
const MAX_ITERATIONS: u64 = 1_000_000;

/// Expressions longer than this are refused before parsing.
pub const MAX_EXPR_BYTES: usize = 16 * 1024;

/// The deepest nesting the parser accepts.
pub const MAX_DEPTH: u16 = 16;

/// The deepest nesting of comprehension macros.
pub const MAX_COMPREHENSION_NESTING: usize = 4;

/// The parser thread's stack.
const PARSE_STACK_BYTES: usize = 64 << 20;

/// Why a rule didn't produce `true` or `false`.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CelError {
    /// The expression doesn't parse.
    #[error("parse error: {0}")]
    Parse(String),
    /// The deadline passed.
    #[error("evaluation exceeded its {0:?} deadline")]
    Timeout(Duration),
    /// The CEL library panicked (caught).
    #[error("the CEL engine panicked")]
    Panic,
    /// The result was not a boolean.
    #[error("the rule returned {0}, not a bool")]
    NotBool(String),
    /// An evaluation error (missing key, type error, function error, …).
    #[error("evaluation error: {0}")]
    Eval(String),
}

/// The shared CEL environment: the standard library and the step cap.
fn env() -> Arc<Env> {
    static ENV: LazyLock<Arc<Env>> = LazyLock::new(|| {
        let mut env = Env::stdlib();
        env.set_options(RuntimeOptions::default().with_max_iterations(MAX_ITERATIONS));
        Arc::new(env)
    });
    Arc::clone(&ENV)
}

/// A compiled rule.
pub struct CelProgram {
    id: Arc<str>,
    source: Arc<str>,
    expr: Expression,
}

impl std::fmt::Debug for CelProgram {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CelProgram")
            .field("id", &self.id)
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

impl CelProgram {
    /// Parses `expr`. A panic inside the parser becomes [`CelError::Panic`].
    pub fn compile(rule_id: &str, expr: &str) -> Result<Self, CelError> {
        if expr.len() > MAX_EXPR_BYTES {
            return Err(CelError::Parse(format!(
                "expression is {} bytes; the limit is {MAX_EXPR_BYTES}",
                expr.len()
            )));
        }
        let nesting = comprehension_nesting(expr);
        if nesting > MAX_COMPREHENSION_NESTING {
            return Err(CelError::Parse(format!(
                "{nesting} nested comprehensions; the limit is {MAX_COMPREHENSION_NESTING}"
            )));
        }
        let text = expr.to_owned();
        let parsed = std::thread::Builder::new()
            .name("cel-parse".to_owned())
            .stack_size(PARSE_STACK_BYTES)
            .spawn(move || {
                catch_unwind(AssertUnwindSafe(|| {
                    env()
                        .parser()
                        .max_recursion_depth(MAX_DEPTH)
                        .parse(&text)
                        .map_err(|error| CelError::Parse(error.to_string()))
                }))
                .unwrap_or(Err(CelError::Panic))
            })
            .map_err(|error| CelError::Parse(format!("cannot start the parser: {error}")))?
            .join()
            .unwrap_or(Err(CelError::Panic))?;
        Ok(Self {
            id: Arc::from(rule_id),
            source: Arc::from(expr),
            expr: parsed,
        })
    }

    /// The rule id.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The expression text.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Evaluates against `act` within `deadline`.
    pub fn evaluate(&self, act: &Activation, deadline: Duration) -> Result<bool, CelError> {
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            let interrupt = Deadline::after(deadline);
            let mut context = Context::with_env(env());
            super::cel_ext::register(&mut context);
            for (name, value) in &act.vars {
                context
                    .add_variable(name.as_str(), value)
                    .map_err(|error| CelError::Eval(format!("variable {name}: {error}")))?;
            }
            context.set_interrupt(&interrupt);
            match CelValue::resolve(&self.expr, &context) {
                Ok(CelValue::Bool(result)) => Ok(result),
                Ok(other) => Err(CelError::NotBool(type_name(&other).to_owned())),
                Err(ExecutionError::Interrupted) => Err(CelError::Timeout(deadline)),
                Err(error) => Err(CelError::Eval(error.to_string())),
            }
        }));
        outcome.unwrap_or(Err(CelError::Panic))
    }
}

/// The deepest nesting of comprehension macro calls in `expr`, outside string literals.
fn comprehension_nesting(expr: &str) -> usize {
    const MACROS: &[&str] = &["all(", "exists(", "exists_one(", "map(", "filter("];
    let bytes = expr.as_bytes();
    // For every open bracket: does it open a macro call?
    let mut stack: Vec<bool> = Vec::new();
    let mut active = 0_usize;
    let mut deepest = 0_usize;
    let mut quote: Option<u8> = None;
    let mut i = 0;
    while let Some(&byte) = bytes.get(i) {
        if let Some(q) = quote {
            if byte == b'\\' {
                i += 1;
            } else if byte == q {
                quote = None;
            }
        } else {
            match byte {
                b'"' | b'\'' => quote = Some(byte),
                b'(' | b'[' | b'{' => {
                    let head = expr.get(..=i).unwrap_or_default();
                    let is_macro = byte == b'('
                        && MACROS.iter().any(|name| {
                            head.strip_suffix(name)
                                .is_some_and(|before| before.trim_end().ends_with('.'))
                        });
                    if is_macro {
                        active += 1;
                        deepest = deepest.max(active);
                    }
                    stack.push(is_macro);
                }
                b')' | b']' | b'}' => {
                    let closed_macro = stack.pop() == Some(true);
                    if closed_macro {
                        active = active.saturating_sub(1);
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    deepest
}

fn type_name(value: &CelValue) -> &'static str {
    match value {
        CelValue::List(_) => "a list",
        CelValue::Map(_) => "a map",
        CelValue::Int(_) => "an int",
        CelValue::UInt(_) => "a uint",
        CelValue::Float(_) => "a double",
        CelValue::String(_) => "a string",
        CelValue::Bytes(_) => "bytes",
        CelValue::Bool(_) => "a bool",
        CelValue::Null => "null",
        _ => "a non-bool value",
    }
}

/// The variables one evaluation sees: `server`, `tool`, `args`, `client`, `era`, `env`
/// (allowlisted only) and `ctx`.
#[derive(Clone, Debug, Default)]
pub struct Activation {
    vars: Vec<(String, Value)>,
}

/// The inputs to [`Activation::new`].
#[derive(Clone, Debug)]
pub struct ActivationInput<'a> {
    /// The server name.
    pub server: &'a str,
    /// The upstream tool definition (`name`, `annotations`, …), or `{name}` only.
    pub tool: Value,
    /// The call's arguments.
    pub args: Value,
    /// The host's `clientInfo`.
    pub client: Value,
    /// `"legacy"`, `"modern"` or `"unknown"`.
    pub era: &'a str,
    /// The policy's `env_allow` list.
    pub env_allow: &'a [String],
    /// The `ctx` values.
    pub ctx: &'a indexmap::IndexMap<String, String>,
}

impl Activation {
    /// Builds the activation. `env` is read only for names on `env_allow`; any other
    /// variable is invisible to rules.
    pub fn new(input: ActivationInput<'_>, env: &dyn Fn(&str) -> Option<String>) -> Self {
        let mut env_map = Map::new();
        for name in input.env_allow {
            if let Some(value) = env(name) {
                env_map.insert(name.clone(), Value::String(value));
            }
        }
        let ctx: Map<String, Value> = input
            .ctx
            .iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect();
        let object_or_empty = |value: Value| match value {
            Value::Null => Value::Object(Map::new()),
            other => other,
        };
        Self {
            vars: vec![
                (
                    "server".to_owned(),
                    serde_json::json!({ "name": input.server }),
                ),
                ("tool".to_owned(), object_or_empty(input.tool)),
                ("args".to_owned(), object_or_empty(input.args)),
                ("client".to_owned(), object_or_empty(input.client)),
                ("era".to_owned(), Value::String(input.era.to_owned())),
                ("env".to_owned(), Value::Object(env_map)),
                ("ctx".to_owned(), Value::Object(ctx)),
            ],
        }
    }

    /// An activation from raw variables (tests, `policy check`).
    pub fn from_vars(vars: impl IntoIterator<Item = (String, Value)>) -> Self {
        Self {
            vars: vars.into_iter().collect(),
        }
    }

    /// A variable's value.
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.vars.iter().find(|(n, _)| n == name).map(|(_, v)| v)
    }
}
