//! Compile-time and shape checks for the engine's core types (E02-EN01-T01..T03).

use std::sync::Arc;

use ac_engine::{
    Action, Finding, FrameCtx, Hook, HookSet, Interceptor, Interest, Layer, SessionView, Severity,
    Stage, Verdict, catalog::CatalogHandle,
};
use ac_proto::{
    Method, RpcId,
    event::{ClientRequest, Event},
};
use serde_json::json;
use ulid::Ulid;

fn assert_send<T: Send>() {}
fn assert_send_static<T: Send + 'static>() {}

#[test]
fn verdict_and_finding_are_send() {
    assert_send::<Verdict>();
    assert_send::<Finding>();
    assert_send::<ac_engine::Hold>();
    assert_send::<ac_engine::Parked>();
}

#[test]
fn finding_serializes_snake_case() {
    let mut finding = Finding::new(
        Layer::Floor,
        "floor.would_deny_example",
        Severity::Critical,
        Action::WouldDeny,
        "example",
    )
    .with_detail(json!({"tool": "exec"}));
    finding.id = Ulid::nil();
    insta::assert_json_snapshot!(finding);
    let plain = Finding {
        detail: None,
        ..finding
    };
    assert!(
        serde_json::to_value(&plain)
            .unwrap()
            .get("detail")
            .is_none()
    );
}

#[test]
fn verdict_deny_constructor() {
    let Verdict::Deny(deny) = Verdict::deny(ac_proto::AcCode::PolicyDenied, "r", "no") else {
        panic!()
    };
    assert_eq!(deny.code, -32010);
    assert_eq!(deny.rule.as_str(), "r");
    assert_eq!(deny.style, ac_engine::DenyStyle::RpcError);
}

struct Echo;

impl Interceptor for Echo {
    fn name(&self) -> &'static str {
        "echo"
    }
    fn stage(&self) -> Stage {
        Stage::Policy
    }
    fn interest(&self) -> Interest {
        Interest::hooks(Hook::ClientRequest)
    }
    fn on_client_request(&self, _cx: &mut FrameCtx, ev: &ClientRequest<'_>) -> Verdict {
        Verdict::Respond(json!({"echo": ev.method.as_str()}))
    }
}

fn ctx() -> FrameCtx {
    FrameCtx::new(
        Arc::new(SessionView::new("s1", "srv")),
        CatalogHandle::default(),
    )
}

#[test]
fn interceptor_is_object_safe() {
    let all: Vec<Arc<dyn Interceptor>> = vec![Arc::new(Echo)];
    let id = RpcId::Num(1);
    let request = ClientRequest {
        id: &id,
        method: &Method::Ping,
        params: None,
    };
    let mut cx = ctx();
    for ic in &all {
        let Verdict::Respond(value) = ic.on_client_request(&mut cx, &request) else {
            panic!()
        };
        assert_eq!(value, json!({"echo": "ping"}));
        assert!(
            ic.on_notification(
                &mut cx,
                &ac_proto::event::Notification {
                    method: &Method::Initialized,
                    params: None,
                    dir: ac_proto::Direction::HostToServer,
                }
            )
            .is_allow()
        );
    }
    let event = Event::ClientRequest(request);
    assert_eq!(Hook::of(&event), Hook::ClientRequest);
}

#[test]
fn interest_matches_method_and_tool() {
    let interest = Interest::hooks(HookSet::of(&[Hook::ClientRequest, Hook::ServerResult]))
        .methods([Method::ToolsCall])
        .tools(["fs_*", "exec"])
        .unwrap();
    assert!(interest.matches(
        Hook::ClientRequest,
        Some(&Method::ToolsCall),
        Some("fs_read")
    ));
    assert!(interest.matches(Hook::ServerResult, Some(&Method::ToolsCall), Some("exec")));
    assert!(!interest.matches(
        Hook::ClientRequest,
        Some(&Method::ToolsCall),
        Some("net_get")
    ));
    assert!(!interest.matches(Hook::ClientRequest, Some(&Method::ToolsCall), None));
    assert!(!interest.matches(
        Hook::ClientRequest,
        Some(&Method::ToolsList),
        Some("fs_read")
    ));
    assert!(!interest.matches(
        Hook::Notification,
        Some(&Method::ToolsCall),
        Some("fs_read")
    ));
    assert!(!interest.matches(Hook::ClientRequest, None, Some("fs_read")));

    let any = Interest::all_events();
    assert!(any.matches(Hook::Notification, None, None));
    assert!(!any.matches(Hook::Frame, None, None));
    assert!(Interest::hooks(HookSet::ALL).matches(Hook::Frame, None, None));
    assert_eq!(HookSet::EVENTS.iter().count(), 5);
}

#[test]
fn stage_order_and_layers() {
    assert!(Stage::FloorPre < Stage::Policy && Stage::Policy < Stage::FloorPost);
    assert!(Stage::FloorPost < Stage::Callout);
    assert_eq!(Stage::FloorPost.layer(), Layer::Floor);
    assert_eq!(Stage::Policy.layer(), Layer::Policy);
}

#[test]
fn frame_ctx_is_send_and_static() {
    assert_send_static::<FrameCtx>();
    let mut cx = ctx();
    cx.tags.insert(ac_engine::TagSet::UNTRUSTED_OUTPUT);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let back = runtime
        .block_on(async move {
            tokio::spawn(async move {
                cx.add(Finding::new(
                    Layer::Policy,
                    "r",
                    Severity::Low,
                    Action::Annotated,
                    "moved",
                ));
                cx
            })
            .await
        })
        .unwrap();
    assert_eq!(back.findings.len(), 1);
    assert!(back.tags.contains("UNTRUSTED_OUTPUT"));
    assert_eq!(back.policy.mode, ac_engine::PolicyMode::Dev);
}
