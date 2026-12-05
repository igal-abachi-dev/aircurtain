//! Pipeline combination rules (plan §4.4 rules 1–7), outcome building and tracing.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use ac_engine::{
    Action, Deny, DenyStyle, FrameCtx, FrameStatus, Hold, HoldReason, Hook, HookSet, Interceptor,
    Interest, Layer, Outcome, Pipeline, PolicyMode, Resolution, SessionView, Severity, Stage, Step,
    VecSink, Verdict, catalog::CatalogHandle,
};
use ac_proto::{
    AcCode, Direction, Frame, FrameMeta, Limits, Method, NoCorrelation, Transport,
    event::{ClientAnswer, ClientRequest, Notification, ServerAsk, ServerResult},
};
use bytes::Bytes;
use serde_json::{Value, json};

type Log = Arc<Mutex<Vec<String>>>;
type Decide = dyn Fn(&mut FrameCtx, Hook, Option<&Value>) -> Verdict + Send + Sync;

/// A scripted interceptor: logs `name` on every call, then asks `decide`.
struct Scripted {
    name: &'static str,
    stage: Stage,
    interest: Interest,
    log: Log,
    decide: Box<Decide>,
}

impl Scripted {
    fn call(&self, cx: &mut FrameCtx, hook: Hook, body: Option<&Value>) -> Verdict {
        self.log.lock().unwrap().push(self.name.to_owned());
        (self.decide)(cx, hook, body)
    }
}

impl Interceptor for Scripted {
    fn name(&self) -> &'static str {
        self.name
    }
    fn stage(&self) -> Stage {
        self.stage
    }
    fn interest(&self) -> Interest {
        self.interest.clone()
    }
    fn on_client_request(&self, cx: &mut FrameCtx, ev: &ClientRequest<'_>) -> Verdict {
        self.call(cx, Hook::ClientRequest, ev.params)
    }
    fn on_server_result(&self, cx: &mut FrameCtx, ev: &ServerResult<'_>) -> Verdict {
        self.call(cx, Hook::ServerResult, ev.result)
    }
    fn on_server_request(&self, cx: &mut FrameCtx, ev: &ServerAsk<'_>) -> Verdict {
        self.call(cx, Hook::ServerRequest, ev.params)
    }
    fn on_client_response(&self, cx: &mut FrameCtx, ev: &ClientAnswer<'_>) -> Verdict {
        self.call(cx, Hook::ClientResponse, ev.result)
    }
    fn on_notification(&self, cx: &mut FrameCtx, ev: &Notification<'_>) -> Verdict {
        self.call(cx, Hook::Notification, ev.params)
    }
}

fn scripted(
    log: &Log,
    name: &'static str,
    stage: Stage,
    decide: impl Fn(&mut FrameCtx, Hook, Option<&Value>) -> Verdict + Send + Sync + 'static,
) -> Arc<dyn Interceptor> {
    Arc::new(Scripted {
        name,
        stage,
        interest: Interest::all_events(),
        log: log.clone(),
        decide: Box::new(decide),
    })
}

fn allow(log: &Log, name: &'static str, stage: Stage) -> Arc<dyn Interceptor> {
    scripted(log, name, stage, |_, _, _| Verdict::Allow)
}

fn new_log() -> Log {
    Arc::default()
}

fn names(log: &Log) -> Vec<String> {
    log.lock().unwrap().clone()
}

fn frame(dir: Direction, text: &str) -> Frame {
    Frame::decode(
        Bytes::copy_from_slice(text.as_bytes()),
        dir,
        FrameMeta::new(7, Transport::Stdio),
        &Limits::default(),
    )
    .unwrap()
}

const CALL: &str = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"query","arguments":{"sql":"select 1"}}}"#;

fn call_frame() -> Frame {
    frame(Direction::HostToServer, CALL)
}

fn ctx_with(mode: PolicyMode) -> FrameCtx {
    let mut session = SessionView::new("s1", "srv");
    session.policy_mode = mode;
    FrameCtx::new(Arc::new(session), CatalogHandle::default())
}

fn ctx() -> FrameCtx {
    ctx_with(PolicyMode::Dev)
}

fn done(step: Step) -> Outcome {
    match step {
        Step::Done(outcome) => outcome,
        Step::Parked(_) => panic!("unexpectedly parked"),
    }
}

fn run(pipeline: &Pipeline, cx: FrameCtx, frame: Frame) -> Outcome {
    done(pipeline.run(cx, frame, &NoCorrelation))
}

fn reply_body(outcome: Outcome) -> Value {
    match outcome {
        Outcome::Reply(frame) => frame.value().clone(),
        other => panic!("expected a reply, got {other:?}"),
    }
}

#[test]
fn pipeline_runs_stages_in_order() {
    let log = new_log();
    let pipeline = Pipeline::builder()
        .add(allow(&log, "callout", Stage::Callout))
        .add(allow(&log, "post", Stage::FloorPost))
        .add(allow(&log, "policy-a", Stage::Policy))
        .add(allow(&log, "pre", Stage::FloorPre))
        .add(allow(&log, "policy-b", Stage::Policy))
        .build();
    let Outcome::Forward(out) = run(&pipeline, ctx(), call_frame()) else {
        panic!()
    };
    assert_eq!(
        names(&log),
        ["pre", "policy-a", "policy-b", "post", "callout"]
    );
    assert!(!out.is_dirty());
    assert_eq!(out.encode(), Bytes::from_static(CALL.as_bytes()));
}

#[test]
fn deny_short_circuits() {
    let log = new_log();
    let pipeline = Pipeline::builder()
        .add(allow(&log, "pre", Stage::FloorPre))
        .add(scripted(&log, "deny", Stage::Policy, |_, _, _| {
            Verdict::deny(AcCode::PolicyDenied, "no_sql", "SQL is not allowed")
        }))
        .add(allow(&log, "later-policy", Stage::Policy))
        .add(allow(&log, "callout", Stage::Callout))
        .build();
    let body = reply_body(run(&pipeline, ctx(), call_frame()));
    assert_eq!(names(&log), ["pre", "deny"]);
    assert_eq!(body["id"], 1);
    assert_eq!(body["error"]["code"], -32010);
    assert_eq!(body["error"]["message"], "SQL is not allowed");
    assert_eq!(body["error"]["data"]["aircurtain"]["rule"], "no_sql");
    assert_eq!(body["error"]["data"]["aircurtain"]["layer"], "policy");
}

#[test]
fn floor_post_sees_policy_mutation() {
    let log = new_log();
    let seen = Arc::new(Mutex::new(None));
    let seen_in = seen.clone();
    let pipeline = Pipeline::builder()
        .add(scripted(
            &log,
            "post",
            Stage::FloorPost,
            move |_, _, params| {
                *seen_in.lock().unwrap() = params.cloned();
                Verdict::Allow
            },
        ))
        .add(scripted(&log, "limit", Stage::Policy, |_, _, _| {
            let mut body: Value = serde_json::from_str(CALL).unwrap();
            body["params"]["arguments"]["limit"] = json!(10);
            Verdict::Mutate(body)
        }))
        .build();
    let Outcome::Forward(out) = run(&pipeline, ctx(), call_frame()) else {
        panic!()
    };
    assert_eq!(
        seen.lock().unwrap().as_ref().unwrap()["arguments"]["limit"],
        10
    );
    assert!(out.is_dirty());
    let sent: Value = serde_json::from_slice(&out.encode()).unwrap();
    assert_eq!(sent["params"]["arguments"]["limit"], 10);
}

fn holding(
    log: &Log,
    slot: Arc<Mutex<Option<tokio::sync::oneshot::Sender<Resolution>>>>,
    timeout: Duration,
) -> Arc<dyn Interceptor> {
    scripted(log, "hold", Stage::Policy, move |_, _, _| {
        let (hold, tx) = Hold::new(
            timeout,
            Verdict::deny(AcCode::Timeout, "approval", "approval timed out"),
            HoldReason::Approval {
                rule: "approval".into(),
            },
        );
        *slot.lock().unwrap() = Some(tx);
        Verdict::Hold(hold)
    })
}

#[tokio::test]
async fn hold_resolves_and_continues() {
    let log = new_log();
    let slot = Arc::default();
    let sink = Arc::new(VecSink::new());
    let pipeline = Arc::new(
        Pipeline::builder()
            .add(holding(&log, Arc::clone(&slot), Duration::from_secs(5)))
            .add(allow(&log, "callout", Stage::Callout))
            .sink(sink.clone())
            .build(),
    );
    let Step::Parked(parked) = pipeline.run(ctx(), call_frame(), &NoCorrelation) else {
        panic!("expected a hold")
    };
    assert!(matches!(parked.hold().reason, HoldReason::Approval { .. }));
    assert_eq!(names(&log), ["hold"], "nothing after the hold has run yet");
    let resumed = tokio::spawn(parked.resume(pipeline.clone()));
    let tx = slot.lock().unwrap().take().unwrap();
    tx.send(Verdict::Allow.into()).unwrap();
    let Outcome::Forward(out) = resumed.await.unwrap() else {
        panic!()
    };
    assert!(!out.is_dirty());
    assert_eq!(names(&log), ["hold", "callout"]);
    let events = sink.events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].status, FrameStatus::Allowed);
    assert!(events[0].findings.iter().any(|f| f.action == Action::Held));
}

#[tokio::test(start_paused = true)]
async fn hold_timeout_applies_on_timeout() {
    let log = new_log();
    let slot: Arc<Mutex<Option<_>>> = Arc::default();
    let pipeline = Arc::new(
        Pipeline::builder()
            .add(holding(&log, Arc::clone(&slot), Duration::from_millis(100)))
            .add(allow(&log, "callout", Stage::Callout))
            .build(),
    );
    let Step::Parked(parked) = pipeline.run(ctx(), call_frame(), &NoCorrelation) else {
        panic!("expected a hold")
    };
    // The sender stays alive (in `slot`), so only the timer can end the hold.
    let body = reply_body(parked.resume(pipeline.clone()).await);
    assert_eq!(body["error"]["code"], -32013);
    assert_eq!(body["error"]["message"], "approval timed out");
    assert_eq!(names(&log), ["hold"]);
    assert!(slot.lock().unwrap().is_some());
}

#[tokio::test]
async fn hold_resolution_carries_findings_and_abandoned_hold_times_out() {
    let log = new_log();
    let slot: Arc<Mutex<Option<_>>> = Arc::default();
    let sink = Arc::new(VecSink::new());
    let pipeline = Arc::new(
        Pipeline::builder()
            .add(holding(&log, Arc::clone(&slot), Duration::from_secs(5)))
            .sink(sink.clone())
            .build(),
    );
    let Step::Parked(parked) = pipeline.run(ctx(), call_frame(), &NoCorrelation) else {
        panic!()
    };
    let tx = slot.lock().unwrap().take().unwrap();
    tx.send(Resolution {
        restart: None,
        verdict: Verdict::Allow,
        findings: vec![ac_engine::Finding::new(
            Layer::Floor,
            "unknown_target",
            Severity::Info,
            Action::Allowed,
            "not listed",
        )],
    })
    .unwrap();
    assert!(matches!(
        parked.resume(pipeline.clone()).await,
        Outcome::Forward(_)
    ));
    assert!(
        sink.events()[0]
            .findings
            .iter()
            .any(|f| f.rule.as_str() == "unknown_target")
    );

    // A dropped sender applies on_timeout at once.
    let Step::Parked(parked) = pipeline.run(ctx(), call_frame(), &NoCorrelation) else {
        panic!()
    };
    drop(slot.lock().unwrap().take());
    let body = reply_body(parked.resume(pipeline.clone()).await);
    assert_eq!(body["error"]["code"], -32013);
}

#[test]
fn hold_on_notification_applies_on_timeout_immediately() {
    let log = new_log();
    let slot = Arc::default();
    let pipeline = Pipeline::builder()
        .add(holding(&log, slot, Duration::from_secs(5)))
        .build();
    let note = frame(
        Direction::ServerToHost,
        r#"{"jsonrpc":"2.0","method":"notifications/message","params":{}}"#,
    );
    let cx = ctx();
    assert!(matches!(run(&pipeline, cx, note), Outcome::Drop));
}

#[test]
fn panic_in_interceptor_becomes_internal_deny() {
    let log = new_log();
    let sink = Arc::new(VecSink::new());
    let pipeline = Pipeline::builder()
        .add(scripted(&log, "boom", Stage::Policy, |_, _, _| {
            panic!("interceptor bug")
        }))
        .add(allow(&log, "callout", Stage::Callout))
        .sink(sink.clone())
        .build();
    // Monitor mode must not convert an internal deny.
    let body = reply_body(run(&pipeline, ctx_with(PolicyMode::Monitor), call_frame()));
    assert_eq!(body["error"]["code"], -32603);
    assert_eq!(body["error"]["data"]["aircurtain"]["rule"], "ac.internal");
    assert_eq!(body["error"]["data"]["aircurtain"]["layer"], "internal");
    assert_eq!(names(&log), ["boom"]);
    let findings = &sink.events()[0].findings;
    let internal = findings
        .iter()
        .find(|f| f.rule.as_str() == "ac.internal")
        .unwrap();
    assert_eq!(internal.layer, Layer::Internal);
    assert_eq!(internal.severity, Severity::Critical);
    assert_eq!(
        body["error"]["data"]["aircurtain"]["finding"],
        internal.id.to_string()
    );
}

#[test]
fn monitor_mode_converts_policy_deny_to_would_deny() {
    let log = new_log();
    let sink = Arc::new(VecSink::new());
    let pipeline = Pipeline::builder()
        .add(scripted(&log, "deny", Stage::Policy, |_, _, _| {
            Verdict::deny(AcCode::PolicyDenied, "no_sql", "SQL is not allowed")
        }))
        .add(allow(&log, "callout", Stage::Callout))
        .sink(sink.clone())
        .build();
    let Outcome::Forward(out) = run(&pipeline, ctx_with(PolicyMode::Monitor), call_frame()) else {
        panic!("monitor mode must forward")
    };
    assert!(!out.is_dirty());
    assert_eq!(names(&log), ["deny", "callout"]);
    let event = &sink.events()[0];
    assert_eq!(event.status, FrameStatus::Allowed);
    assert_eq!(event.findings.len(), 1);
    assert_eq!(event.findings[0].action, Action::WouldDeny);
    assert_eq!(event.findings[0].rule.as_str(), "no_sql");
}

#[test]
fn monitor_mode_never_affects_floor() {
    for stage in [Stage::FloorPre, Stage::FloorPost] {
        let log = new_log();
        let pipeline = Pipeline::builder()
            .add(scripted(&log, "floor", stage, |_, _, _| {
                Verdict::deny(AcCode::LockViolation, "rug_pull", "tool changed")
            }))
            .build();
        let body = reply_body(run(&pipeline, ctx_with(PolicyMode::Monitor), call_frame()));
        assert_eq!(body["error"]["code"], -32011);
        assert_eq!(body["error"]["data"]["aircurtain"]["layer"], "floor");
    }
}

#[test]
fn deny_tools_call_uses_tool_error_style() {
    let log = new_log();
    let pipeline = Pipeline::builder()
        .add(scripted(&log, "deny", Stage::Policy, |_, _, _| {
            Deny::new(AcCode::PolicyDenied, "no_sql", "Blocked by policy: no SQL")
                .style(DenyStyle::ToolError)
                .into()
        }))
        .build();
    let body = reply_body(run(&pipeline, ctx(), call_frame()));
    assert_eq!(
        body,
        json!({"jsonrpc":"2.0","id":1,"result":{
            "content":[{"type":"text","text":"Blocked by policy: no SQL"}],"isError":true}})
    );
    // ToolError on anything but tools/call falls back to a JSON-RPC error.
    let list = frame(
        Direction::HostToServer,
        r#"{"jsonrpc":"2.0","id":"l","method":"tools/list"}"#,
    );
    let body = reply_body(run(&pipeline, ctx(), list));
    assert_eq!(body["id"], "l");
    assert_eq!(body["error"]["code"], -32010);
}

#[test]
fn deny_notification_drops() {
    let log = new_log();
    let sink = Arc::new(VecSink::new());
    let pipeline = Pipeline::builder()
        .add(scripted(&log, "deny", Stage::Policy, |_, _, _| {
            Verdict::deny(AcCode::PolicyDenied, "quiet", "no")
        }))
        .sink(sink.clone())
        .build();
    let note = frame(
        Direction::HostToServer,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
    );
    assert!(matches!(run(&pipeline, ctx(), note), Outcome::Drop));
    assert_eq!(sink.events()[0].status, FrameStatus::Dropped);
    assert_eq!(sink.events()[0].findings[0].action, Action::Dropped);
}

#[test]
fn deny_response_forwards_error_with_same_id() {
    let log = new_log();
    let pipeline = Pipeline::builder()
        .add(scripted(&log, "deny", Stage::FloorPre, |_, _, _| {
            Verdict::deny(AcCode::LockViolation, "rug_pull", "catalog changed")
        }))
        .build();
    let result = frame(
        Direction::ServerToHost,
        r#"{"jsonrpc":"2.0","id":4,"result":{"tools":[]}}"#,
    );
    let Outcome::Forward(out) = run(&pipeline, ctx(), result) else {
        panic!()
    };
    assert_eq!(out.dir(), Direction::ServerToHost);
    assert_eq!(out.value()["id"], 4);
    assert_eq!(out.value()["error"]["code"], -32011);

    // A legacy server ask that is denied is answered back to the server.
    let ask = frame(
        Direction::ServerToHost,
        r#"{"jsonrpc":"2.0","id":"s1","method":"sampling/createMessage","params":{}}"#,
    );
    let Outcome::Reply(reply) = run(&pipeline, ctx(), ask) else {
        panic!()
    };
    assert_eq!(reply.dir(), Direction::HostToServer);
    assert_eq!(reply.value()["id"], "s1");
}

#[test]
fn respond_answers_request() {
    let log = new_log();
    let pipeline = Pipeline::builder()
        .add(scripted(&log, "mock", Stage::Callout, |_, _, _| {
            Verdict::Respond(json!({"content": [], "isError": false}))
        }))
        .build();
    let body = reply_body(run(&pipeline, ctx(), call_frame()));
    assert_eq!(
        body,
        json!({"jsonrpc":"2.0","id":1,"result":{"content":[],"isError":false}})
    );
}

struct Counter {
    calls: Arc<AtomicUsize>,
}

impl Interceptor for Counter {
    fn name(&self) -> &'static str {
        "counter"
    }
    fn stage(&self) -> Stage {
        Stage::Callout
    }
    fn interest(&self) -> Interest {
        Interest::hooks(HookSet::of(&[Hook::ClientRequest, Hook::Frame]))
            .methods([Method::ToolsCall])
    }
    fn on_frame(&self, _cx: &mut FrameCtx, _frame: &Frame) -> Verdict {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Verdict::Allow
    }
    fn on_client_request(&self, _cx: &mut FrameCtx, _ev: &ClientRequest<'_>) -> Verdict {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Verdict::Allow
    }
}

#[test]
fn interest_index_skips_unrelated_interceptors() {
    let calls = Arc::new(AtomicUsize::new(0));
    let pipeline = Pipeline::builder()
        .add(Arc::new(Counter {
            calls: calls.clone(),
        }))
        .build();
    for text in [
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        r#"[{"jsonrpc":"2.0","id":3,"method":"tools/call"}]"#,
    ] {
        run(&pipeline, ctx(), frame(Direction::HostToServer, text));
    }
    let result = frame(
        Direction::ServerToHost,
        r#"{"jsonrpc":"2.0","id":1,"result":{}}"#,
    );
    run(&pipeline, ctx(), result);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    run(&pipeline, ctx(), call_frame());
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "the frame hook plus the request hook"
    );
}

#[test]
fn tool_glob_interest_is_honoured() {
    let log = new_log();
    let pipeline = Pipeline::builder()
        .add(Arc::new(Scripted {
            name: "fs-only",
            stage: Stage::Policy,
            interest: Interest::all_events().tools(["fs_*"]).unwrap(),
            log: log.clone(),
            decide: Box::new(|_, _, _| Verdict::Allow),
        }))
        .build();
    run(&pipeline, ctx(), call_frame());
    assert!(names(&log).is_empty());
    let fs = frame(
        Direction::HostToServer,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"fs_read"}}"#,
    );
    run(&pipeline, ctx(), fs);
    assert_eq!(names(&log), ["fs-only"]);
}

#[tokio::test]
async fn exactly_one_trace_event_per_frame() {
    let log = new_log();
    let slot: Arc<Mutex<Option<_>>> = Arc::default();
    let sink = Arc::new(VecSink::new());
    let pipeline = Arc::new(
        Pipeline::builder()
            .add(allow(&log, "pre", Stage::FloorPre))
            .add(scripted(&log, "mutate", Stage::Policy, |_, hook, _| {
                if hook == Hook::Notification {
                    Verdict::Mutate(
                        json!({"jsonrpc":"2.0","method":"notifications/initialized","params":{}}),
                    )
                } else {
                    Verdict::Allow
                }
            }))
            .sink(sink.clone())
            .build(),
    );
    run(&pipeline, ctx(), call_frame());
    run(
        &pipeline,
        ctx(),
        frame(
            Direction::HostToServer,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        ),
    );
    assert_eq!(sink.len(), 2);

    let held = Arc::new(
        Pipeline::builder()
            .add(holding(&log, Arc::clone(&slot), Duration::from_secs(5)))
            .sink(sink.clone())
            .build(),
    );
    let Step::Parked(parked) = held.run(ctx(), call_frame(), &NoCorrelation) else {
        panic!()
    };
    assert_eq!(sink.len(), 2, "a parked frame is not traced yet");
    let tx = slot.lock().unwrap().take().unwrap();
    tx.send(Verdict::Allow.into()).unwrap();
    parked.resume(held).await;
    assert_eq!(sink.len(), 3);
}

#[test]
fn trace_event_has_raw_and_final_on_mutation() {
    let log = new_log();
    let sink = Arc::new(VecSink::new());
    let pipeline = Pipeline::builder()
        .add(scripted(&log, "limit", Stage::Policy, |_, _, _| {
            let mut body: Value = serde_json::from_str(CALL).unwrap();
            body["params"]["arguments"]["limit"] = json!(10);
            Verdict::Mutate(body)
        }))
        .sink(sink.clone())
        .build();
    run(&pipeline, ctx(), call_frame());
    let event = &sink.events()[0];
    assert_eq!(event.raw, Bytes::from_static(CALL.as_bytes()));
    let final_: Value = serde_json::from_slice(event.final_.as_ref().unwrap()).unwrap();
    assert_eq!(final_["params"]["arguments"]["limit"], 10);
    assert_eq!(event.status, FrameStatus::Mutated);
    assert_eq!(event.method.as_deref(), Some("tools/call"));
    assert_eq!(event.rpc_id.as_deref(), Some("1"));
    assert_eq!(event.name.as_deref(), Some("query"));
    assert_eq!(event.seq, 7);
    assert_eq!(&*event.session, "s1");
    assert_eq!(event.findings[0].action, Action::Mutated);
}

#[test]
fn trace_event_status_matches_outcome() {
    type MakeVerdict = Box<dyn Fn() -> Verdict + Send + Sync>;
    let cases: Vec<(MakeVerdict, FrameStatus, bool)> = vec![
        (Box::new(|| Verdict::Allow), FrameStatus::Allowed, false),
        (
            Box::new(|| Verdict::Mutate(serde_json::from_str(CALL).unwrap())),
            FrameStatus::Mutated,
            true,
        ),
        (
            Box::new(|| Verdict::deny(AcCode::PolicyDenied, "r", "no")),
            FrameStatus::Denied,
            true,
        ),
        (
            Box::new(|| Verdict::Respond(json!({}))),
            FrameStatus::Mocked,
            true,
        ),
        (
            Box::new(|| {
                Deny::new(AcCode::PolicyDenied, "r", "no")
                    .style(DenyStyle::Drop)
                    .into()
            }),
            FrameStatus::Dropped,
            false,
        ),
    ];
    for (decide, status, has_final) in cases {
        let log = new_log();
        let sink = Arc::new(VecSink::new());
        let pipeline = Pipeline::builder()
            .add(scripted(&log, "x", Stage::Policy, move |_, _, _| decide()))
            .sink(sink.clone())
            .build();
        run(&pipeline, ctx(), call_frame());
        let event = &sink.events()[0];
        assert_eq!(event.status, status);
        assert_eq!(event.final_.is_some(), has_final, "{status:?}");
    }
}
