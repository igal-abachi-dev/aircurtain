//! CEL compilation and evaluation (plan §9.3.1) must never panic, overflow the stack or
//! hang: an error is a deny. Input: the expression, then a newline and the `args` JSON.
#![no_main]

use std::time::Duration;

use ac_engine::policy::cel::{Activation, ActivationInput, CelProgram};
use indexmap::IndexMap;
use libfuzzer_sys::fuzz_target;
use serde_json::{Value, json};

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let (expr, args) = text.split_once('\n').unwrap_or((text, "{}"));
    let Ok(program) = CelProgram::compile("fuzz", expr) else {
        return;
    };
    let ctx: IndexMap<String, String> = [("tenant".to_owned(), "t1".to_owned())].into();
    let env_allow = ["FUZZ_ENV".to_owned()];
    let activation = Activation::new(
        ActivationInput {
            server: "fuzz",
            tool: json!({"name": "t", "annotations": {"readOnlyHint": true}, "tags": ["x"]}),
            args: serde_json::from_str(args).unwrap_or(Value::Null),
            client: json!({"name": "fuzz", "version": "0"}),
            era: "modern",
            env_allow: &env_allow,
            ctx: &ctx,
        },
        &|_| Some("v".to_owned()),
    );
    let _ = program.evaluate(&activation, Duration::from_millis(50));
});
