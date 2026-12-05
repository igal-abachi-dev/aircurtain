//! E09-EN02-T08: the per-frame evaluation budget.

use std::{sync::Arc, time::Duration};

use ac_engine::{
    FrameCtx, Hook, Interceptor, Interest, Outcome, Pipeline, SessionView, Severity, Stage, Step,
    VecSink, Verdict, catalog::CatalogHandle,
};
use ac_proto::{Direction, Frame, FrameMeta, Limits, NoCorrelation, Transport};
use bytes::Bytes;
use serde_json::json;

struct Slow(Duration);

impl Interceptor for Slow {
    fn name(&self) -> &'static str {
        "slow"
    }
    fn stage(&self) -> Stage {
        Stage::FloorPre
    }
    fn interest(&self) -> Interest {
        Interest::hooks(Hook::Frame)
    }
    fn on_frame(&self, _cx: &mut FrameCtx, _frame: &Frame) -> Verdict {
        std::thread::sleep(self.0);
        Verdict::Allow
    }
}

fn run(pipeline: &Pipeline) -> Outcome {
    let cx = FrameCtx::new(
        Arc::new(SessionView::new("s", "srv")),
        CatalogHandle::default(),
    );
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}});
    let frame = Frame::decode(
        Bytes::from(body.to_string()),
        Direction::HostToServer,
        FrameMeta::new(1, Transport::Stdio),
        &Limits::default(),
    )
    .unwrap();
    let Step::Done(outcome) = pipeline.run(cx, frame, &NoCorrelation) else {
        panic!("parked")
    };
    outcome
}

#[test]
fn slow_interceptor_records_budget_finding() {
    let sink = Arc::new(VecSink::new());
    let pipeline = Pipeline::builder()
        .add(Arc::new(Slow(Duration::from_millis(12))))
        .budget(Duration::from_millis(5))
        .sink(sink.clone())
        .build();
    assert!(
        matches!(run(&pipeline), Outcome::Forward(_)),
        "never denied"
    );
    let findings = sink.events().pop().unwrap().findings;
    let budget = findings
        .iter()
        .find(|f| f.rule.as_str() == "perf_budget_exceeded")
        .expect("budget finding");
    assert_eq!(budget.severity, Severity::Medium);
    let detail = budget.detail.clone().unwrap();
    assert_eq!(detail["budgetUs"], 5000);
    assert_eq!(detail["interceptors"][0]["interceptor"], "slow");
    assert!(detail["interceptors"][0]["us"].as_u64().unwrap() >= 12_000);

    // A fast pipeline, or a generous budget, records nothing.
    let sink = Arc::new(VecSink::new());
    let pipeline = Pipeline::builder()
        .add(Arc::new(Slow(Duration::from_millis(12))))
        .budget(Duration::from_secs(5))
        .sink(sink.clone())
        .build();
    run(&pipeline);
    assert!(sink.events().pop().unwrap().findings.is_empty());
}
