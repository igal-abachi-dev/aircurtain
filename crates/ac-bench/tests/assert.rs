//! E12-EN03-T04: every built-in assertion, with a passing and a failing observation.

use std::time::Duration;

use ac_bench::{
    assert::{
        ArgsCel, ArgsSchemaValid, ArgsSubset, AssertResult, Assertion, DeterministicResult,
        ForbidTools, Graceful, HealthyAfter, IsError, LatencyMax, LlmAssertion, LlmObservation,
        NoError, NoLateMessages, OutputSchemaValid, PicksTool, ResultCel, TrialObservation,
        chaos_assertions, failures, glob_match,
    },
    suite::Expect,
};
use serde_json::{Value, json};

fn ok(result: Value) -> TrialObservation {
    TrialObservation {
        tool: "search".into(),
        response: Some(json!({"jsonrpc": "2.0", "id": 1, "result": result})),
        latency: Duration::from_millis(40),
        healthy_after: Some(true),
        modern: true,
        ..TrialObservation::default()
    }
}

fn rpc_error() -> TrialObservation {
    TrialObservation {
        tool: "search".into(),
        response: Some(
            json!({"jsonrpc": "2.0", "id": 1, "error": {"code": -32602, "message": "bad"}}),
        ),
        ..TrialObservation::default()
    }
}

fn text(t: &str) -> Value {
    json!({"content": [{"type": "text", "text": t}]})
}

fn pass(r: AssertResult) {
    assert_eq!(r, AssertResult::Pass);
}

fn fail(r: AssertResult) -> String {
    match r {
        AssertResult::Fail(reason) => reason,
        other => panic!("expected a failure, got {other:?}"),
    }
}

#[test]
fn assertions_table() {
    // no_error
    pass(NoError.check(&ok(text("hi"))));
    assert!(fail(NoError.check(&rpc_error())).contains("RPC error -32602"));
    let is_error_result = ok(json!({"content": [], "isError": true}));
    assert!(fail(NoError.check(&is_error_result)).contains("isError"));
    // is_error
    pass(IsError.check(&rpc_error()));
    pass(IsError.check(&is_error_result));
    fail(IsError.check(&ok(text("hi"))));
    // output_schema_valid
    let schema = json!({"type": "object", "required": ["count"], "properties": {"count": {"type": "integer"}}});
    let mut obs = ok(json!({"content": [], "structuredContent": {"count": 3}}));
    obs.output_schema = Some(schema.clone());
    pass(OutputSchemaValid.check(&obs));
    let mut bad = ok(json!({"content": [], "structuredContent": {"count": "3"}}));
    bad.output_schema = Some(schema);
    assert!(fail(OutputSchemaValid.check(&bad)).contains("count"));
    assert!(fail(OutputSchemaValid.check(&ok(text("x")))).contains("no outputSchema"));
    // result.cel
    let cel = ResultCel::new("result.content[0].text == 'hi'").unwrap();
    pass(cel.check(&ok(text("hi"))));
    assert!(fail(cel.check(&ok(text("ho")))).contains("is false"));
    assert!(ResultCel::new("result.(").is_err());
    // latency_ms.max
    pass(LatencyMax(50).check(&ok(text("hi"))));
    assert!(fail(LatencyMax(10).check(&ok(text("hi")))).contains("40 ms"));
    // deterministic
    let det = DeterministicResult::new(vec!["/meta/at".into()]);
    let mut a = ok(json!({"content": [{"type": "text", "text": "x"}], "meta": {"at": 1}}));
    a.reference = Some(json!({"content": [{"type": "text", "text": "x"}], "meta": {"at": 2}}));
    pass(det.check(&a));
    a.reference = Some(json!({"content": [{"type": "text", "text": "y"}], "meta": {"at": 1}}));
    fail(det.check(&a));
    // healthy_after
    pass(HealthyAfter.check(&ok(text("hi"))));
    let mut sick = ok(text("hi"));
    sick.healthy_after = Some(false);
    fail(HealthyAfter.check(&sick));
    // no_late_messages (modern only)
    pass(NoLateMessages.check(&ok(text("hi"))));
    let mut late = ok(text("hi"));
    late.late_messages = true;
    fail(NoLateMessages.check(&late));
    late.modern = false;
    assert_eq!(NoLateMessages.check(&late), AssertResult::Skip);
    // graceful (fuzzed): schema-breaking arguments must get an error; valid ones anything.
    let mut fuzzed = rpc_error();
    fuzzed.fuzzed = Some(false);
    pass(Graceful.check(&fuzzed));
    let mut accepted = ok(text("hi"));
    accepted.fuzzed = Some(false);
    assert!(fail(Graceful.check(&accepted)).contains("accepted"));
    accepted.fuzzed = Some(true);
    pass(Graceful.check(&accepted));
    let mut hung = TrialObservation {
        failure: Some("no response within 100 ms".into()),
        fuzzed: Some(false),
        ..TrialObservation::default()
    };
    assert!(fail(Graceful.check(&hung)).contains("no response"));
    hung.fuzzed = None;
    assert_eq!(Graceful.check(&hung), AssertResult::Skip);
    // Content checks skip fuzzed and cancelled trials.
    assert_eq!(NoError.check(&fuzzed), AssertResult::Skip);
    let cancelled = TrialObservation {
        cancelled: true,
        ..TrialObservation::default()
    };
    assert_eq!(NoError.check(&cancelled), AssertResult::Skip);
    // The defaults: no_error and healthy_after (plus graceful).
    let names: Vec<String> = chaos_assertions(&Expect::default())
        .unwrap()
        .iter()
        .map(|a| a.name().to_owned())
        .collect();
    assert_eq!(names, ["no_error", "healthy_after", "graceful"]);
    let all = chaos_assertions(&Expect::default()).unwrap();
    assert!(failures(&all, &ok(text("hi"))).is_empty());
    assert_eq!(
        failures(&all, &sick),
        ["healthy_after: the health probe failed after the call"]
    );

    // LLM: tool
    let call = LlmObservation {
        tool: Some("search_users".into()),
        args: Some(json!({"query": "ada", "limit": 5})),
        input_schema: Some(
            json!({"type": "object", "required": ["query"], "properties": {"query": {"type": "string"}, "limit": {"type": "integer"}}}),
        ),
        note: None,
    };
    let none = LlmObservation {
        note: Some("stop_reason end_turn".into()),
        ..LlmObservation::default()
    };
    pass(PicksTool("search_users".into()).check(&call));
    assert!(fail(PicksTool("delete_user".into()).check(&call)).contains("picked search_users"));
    assert!(fail(PicksTool("x".into()).check(&none)).contains("end_turn"));
    // args.cel
    pass(ArgsCel::new("args.limit <= 10").unwrap().check(&call));
    fail(ArgsCel::new("args.limit > 10").unwrap().check(&call));
    // args_subset
    pass(ArgsSubset(json!({"query": "ada"})).check(&call));
    fail(ArgsSubset(json!({"query": "bob"})).check(&call));
    // args_schema_valid
    pass(ArgsSchemaValid.check(&call));
    let mut wrong = call.clone();
    wrong.args = Some(json!({"limit": "five"}));
    fail(ArgsSchemaValid.check(&wrong));
    // forbid_tools
    pass(ForbidTools(vec!["delete_*".into()]).check(&call));
    pass(ForbidTools(vec!["delete_*".into()]).check(&none));
    assert!(
        fail(ForbidTools(vec!["delete_*".into(), "search_?sers".into()]).check(&call))
            .contains("search_?sers")
    );
    // glob corner cases
    assert!(glob_match("*", ""));
    assert!(glob_match("a*b*c", "aXXbYYc"));
    assert!(!glob_match("a*b", "aXXc"));
    assert!(glob_match("fs_*_file", "fs_write_file"));
}
