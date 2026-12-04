//! `CallTargetGuard` cold start (plan §8.9) and `CatalogCommit`, through the pipeline.

use std::{sync::Arc, time::Duration};

use ac_engine::{
    Action, FrameCtx, Outcome, PendingRequest, Pipeline, PolicyMode, SessionView, Severity, Step,
    VecSink,
    catalog::{
        BlockReason, CatalogHandle, CatalogRefresher, CatalogState, FakeClock, FetchError,
        Freshness, ItemKind, ListFetcher, RefreshHandle,
    },
    floor::{CallTargetGuard, CatalogCommit},
};
use ac_proto::{Direction, Frame, FrameMeta, Limits, Method, NoCorrelation, Transport};
use bytes::Bytes;
use futures::{FutureExt as _, future::BoxFuture};
use serde_json::{Value, json};

/// Lists `names` into the catalog, optionally blocking some (as LockVerifier would).
struct Lister {
    catalog: CatalogHandle,
    names: Vec<&'static str>,
    blocked: Vec<&'static str>,
    fail: bool,
}

impl ListFetcher for Lister {
    fn refresh(
        &self,
        kind: ItemKind,
        _meta: Option<Value>,
    ) -> BoxFuture<'static, Result<(), FetchError>> {
        let catalog = self.catalog.clone();
        let items: Vec<Value> = self.names.iter().map(|n| json!({"name": n})).collect();
        let blocked: Vec<String> = self.blocked.iter().map(|b| (*b).to_owned()).collect();
        let fail = self.fail;
        async move {
            if fail {
                return Err(FetchError::Upstream("server crashed".into()));
            }
            let mut state = catalog.write();
            state.commit_page(kind, &items, true, true);
            for name in blocked {
                state.virtual_.visible.shift_remove(&(kind, name.clone()));
                state.virtual_.blocked.insert(
                    (kind, name),
                    BlockReason::LockMismatch {
                        fields_changed: vec!["description".into()],
                    },
                );
            }
            state.mark_fresh(kind, None);
            Ok(())
        }
        .boxed()
    }
}

fn call(name: &str) -> Frame {
    let text =
        format!(r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"{name}"}}}}"#);
    Frame::decode(
        Bytes::from(text),
        Direction::HostToServer,
        FrameMeta::new(1, Transport::Stdio),
        &Limits::default(),
    )
    .unwrap()
}

fn ctx(mode: PolicyMode, catalog: &CatalogHandle, lister: Option<Lister>) -> FrameCtx {
    let mut session = SessionView::new("s1", "srv");
    session.policy_mode = mode;
    let mut cx = FrameCtx::new(Arc::new(session), catalog.clone());
    cx.refresh = lister.map(|lister| {
        let refresher = CatalogRefresher::new(Arc::new(lister), catalog.clone());
        RefreshHandle::new(Arc::new(refresher), mode)
    });
    cx
}

fn lister(
    catalog: &CatalogHandle,
    names: &[&'static str],
    blocked: &[&'static str],
    fail: bool,
) -> Lister {
    Lister {
        catalog: catalog.clone(),
        names: names.to_vec(),
        blocked: blocked.to_vec(),
        fail,
    }
}

fn pipeline(sink: &Arc<VecSink>) -> Arc<Pipeline> {
    Arc::new(
        Pipeline::builder()
            .add(Arc::new(CallTargetGuard))
            .sink(sink.clone())
            .build(),
    )
}

async fn run_to_end(pipeline: &Arc<Pipeline>, cx: FrameCtx, frame: Frame) -> (Outcome, bool) {
    match pipeline.run(cx, frame, &NoCorrelation) {
        Step::Done(outcome) => (outcome, false),
        Step::Parked(parked) => (parked.resume(pipeline.clone()).await, true),
    }
}

fn error_code(outcome: &Outcome) -> i64 {
    match outcome {
        Outcome::Reply(frame) => frame.value()["error"]["code"].as_i64().unwrap(),
        other => panic!("expected an error reply, got {other:?}"),
    }
}

#[tokio::test]
async fn cold_call_parks_and_allows_after_refresh() {
    let catalog = CatalogHandle::default();
    let sink = Arc::new(VecSink::new());
    let cx = ctx(
        PolicyMode::Policy,
        &catalog,
        Some(lister(&catalog, &["echo"], &[], false)),
    );
    let (outcome, parked) = run_to_end(&pipeline(&sink), cx, call("echo")).await;
    assert!(parked, "a cold catalog must park the call, not deny it");
    assert!(matches!(outcome, Outcome::Forward(_)));
    assert!(catalog.read().is_fresh(ItemKind::Tool));
    assert!(
        sink.events()[0]
            .findings
            .iter()
            .any(|f| f.action == Action::Held)
    );
}

#[tokio::test]
async fn cold_call_blocked_item_denied_after_refresh() {
    let catalog = CatalogHandle::default();
    let sink = Arc::new(VecSink::new());
    let cx = ctx(
        PolicyMode::Dev,
        &catalog,
        Some(lister(&catalog, &["echo", "exec"], &["exec"], false)),
    );
    let (outcome, parked) = run_to_end(&pipeline(&sink), cx, call("exec")).await;
    assert!(parked);
    assert_eq!(error_code(&outcome), -32011);
}

#[tokio::test]
async fn refresh_failure_denies_with_32014() {
    let catalog = CatalogHandle::default();
    let sink = Arc::new(VecSink::new());
    let cx = ctx(
        PolicyMode::Dev,
        &catalog,
        Some(lister(&catalog, &[], &[], true)),
    );
    let (outcome, _) = run_to_end(&pipeline(&sink), cx, call("echo")).await;
    assert_eq!(error_code(&outcome), -32014);
    // Without any refresher, Unknown is denied too, never allowed.
    let (outcome, parked) = run_to_end(
        &pipeline(&sink),
        ctx(PolicyMode::Dev, &CatalogHandle::default(), None),
        call("echo"),
    )
    .await;
    assert!(!parked);
    assert_eq!(error_code(&outcome), -32014);
}

#[tokio::test]
async fn dev_mode_unknown_tool_allowed_with_finding() {
    // Warm catalog: decided synchronously.
    let catalog = CatalogHandle::default();
    {
        let mut state = catalog.write();
        state.commit_page(ItemKind::Tool, &[json!({"name": "echo"})], true, true);
        state.mark_fresh(ItemKind::Tool, None);
    }
    let sink = Arc::new(VecSink::new());
    let (outcome, parked) = run_to_end(
        &pipeline(&sink),
        ctx(PolicyMode::Dev, &catalog, None),
        call("nope"),
    )
    .await;
    assert!(!parked);
    assert!(matches!(outcome, Outcome::Forward(_)));
    let finding = sink.events()[0]
        .findings
        .iter()
        .find(|f| f.rule.as_str() == "unknown_target")
        .cloned()
        .unwrap();
    assert_eq!(finding.severity, Severity::Info);

    // Cold catalog: the finding arrives through the hold resolution.
    let cold = CatalogHandle::default();
    let sink = Arc::new(VecSink::new());
    let cx = ctx(
        PolicyMode::Dev,
        &cold,
        Some(lister(&cold, &["echo"], &[], false)),
    );
    let (outcome, parked) = run_to_end(&pipeline(&sink), cx, call("nope")).await;
    assert!(parked);
    assert!(matches!(outcome, Outcome::Forward(_)));
    assert!(
        sink.events()[0]
            .findings
            .iter()
            .any(|f| f.rule.as_str() == "unknown_target")
    );
}

#[tokio::test]
async fn policy_mode_unlisted_tool_denied() {
    for mode in [PolicyMode::Policy, PolicyMode::Locked] {
        let catalog = CatalogHandle::default();
        let sink = Arc::new(VecSink::new());
        let cx = ctx(
            mode,
            &catalog,
            Some(lister(&catalog, &["echo"], &[], false)),
        );
        let (outcome, _) = run_to_end(&pipeline(&sink), cx, call("nope")).await;
        assert_eq!(error_code(&outcome), -32010, "{mode:?}");
    }
}

fn list_result(id: i64, body: Value) -> Frame {
    let text = json!({"jsonrpc": "2.0", "id": id, "result": body}).to_string();
    Frame::decode(
        Bytes::from(text),
        Direction::ServerToHost,
        FrameMeta::new(2, Transport::Stdio),
        &Limits::default(),
    )
    .unwrap()
}

fn list_pending(cursor: Option<&str>) -> PendingRequest {
    PendingRequest {
        method: Method::ToolsList,
        name: None,
        args_digest: [0; 32],
        started_at: std::time::Instant::now(),
        synthetic: true,
        cursor: cursor.map(str::to_owned),
    }
}

#[test]
fn catalog_commit_marks_fresh_with_ttl() {
    let clock = Arc::new(FakeClock::new());
    let catalog = CatalogHandle::new(CatalogState::with_clock(clock.clone()));
    let commit = Pipeline::builder().add(Arc::new(CatalogCommit)).build();
    let session = Arc::new(SessionView::new("s1", "srv"));

    let mut cx = FrameCtx::new(session.clone(), catalog.clone());
    cx.correlated = Some(list_pending(None));
    let page1 = list_result(
        1,
        json!({"tools": [{"name": "a"}], "nextCursor": "p2", "ttlMs": 60000}),
    );
    assert!(matches!(
        commit.run(cx, page1, &NoCorrelation),
        Step::Done(Outcome::Forward(_))
    ));
    assert_eq!(
        catalog.read().freshness(ItemKind::Tool),
        Freshness::Cold,
        "not fresh mid-listing"
    );

    let mut cx = FrameCtx::new(session, catalog.clone());
    cx.correlated = Some(list_pending(Some("p2")));
    let page2 = list_result(2, json!({"tools": [{"name": "b"}], "ttlMs": 60000}));
    commit.run(cx, page2, &NoCorrelation);
    let state = catalog.read();
    assert_eq!(
        state.freshness(ItemKind::Tool),
        Freshness::Fresh {
            until: ac_engine::catalog::Clock::now(&*clock) + Duration::from_secs(60)
        }
    );
    let keys: Vec<_> = state
        .upstream
        .items(ItemKind::Tool)
        .map(|i| i.key.clone())
        .collect();
    assert_eq!(keys, ["a", "b"]);
    assert_eq!(
        state.is_callable(ItemKind::Tool, "b"),
        ac_engine::catalog::Callable::Yes
    );
    drop(state);
    clock.advance(Duration::from_secs(61));
    assert!(!catalog.read().is_fresh(ItemKind::Tool));
}
