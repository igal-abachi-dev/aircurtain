//! `policy explain` (plan §9.3, §12.1 #5): a dry run of one `tools/call` through the real
//! floor and policy interceptors, with every call recorded.
//!
//! The catalog comes from a snapshot (the trace database's latest definitions, or a
//! file). It is first replayed as a `tools/list` result through the same pipeline, so
//! the virtualizer and `CatalogCommit` shape it exactly as a live session would; then the
//! call runs. Nothing reaches a server.

use std::sync::Arc;

use ac_proto::{
    Direction, Era, Frame, FrameMeta, Limits, Method, ProtocolVersion, RpcId, Transport,
    event::Correlation,
};
use bytes::Bytes;
use serde::Serialize;
use serde_json::{Value, json};

use super::CompiledPolicy;
use crate::{
    ExplainStep, Finding, FrameCtx, Outcome, PendingRequest, Pipeline, SessionView, Step, VecSink,
    catalog::CatalogHandle, floor,
};

/// How the call ends.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Final {
    /// Sent to the server (`request` as it would go, after any rewrite).
    Forwarded {
        /// The request.
        request: Value,
    },
    /// Answered locally (a deny, or a mock).
    Answered {
        /// The reply.
        reply: Value,
    },
    /// Dropped.
    Dropped,
    /// Held for approval.
    Held,
}

/// The trace of one call.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Explanation {
    /// The interceptor calls, in order.
    pub steps: Vec<ExplainStep>,
    /// How it ends.
    #[serde(rename = "final")]
    pub final_: Final,
    /// Every finding of the call.
    pub findings: Vec<Finding>,
    /// Tools the host would see (after the policy's hiding).
    pub visible_tools: Vec<String>,
}

struct Answers(Option<Method>);

impl Correlation for Answers {
    fn request_method(&self, _id: &RpcId) -> Option<Method> {
        self.0.clone()
    }

    fn is_server_ask(&self, _id: &RpcId) -> bool {
        false
    }
}

fn frame(body: &Value, dir: Direction) -> Option<Frame> {
    Frame::decode(
        Bytes::from(body.to_string()),
        dir,
        FrameMeta::new(1, Transport::Stdio),
        &Limits::default(),
    )
    .ok()
}

fn ctx(policy: &Arc<CompiledPolicy>, catalog: &CatalogHandle, server: &str) -> FrameCtx {
    let mut session = SessionView::new("explain", server);
    session.policy_mode = policy.mode;
    session.era = Era::Legacy(ProtocolVersion::V2025_11_25);
    let mut cx = FrameCtx::new(Arc::new(session), catalog.clone());
    cx.policy = policy.clone();
    cx
}

/// Explains `tools/call server.tool(args)` under `policy`, with `tools` as the server's
/// current tool definitions.
pub fn explain(
    policy: Arc<CompiledPolicy>,
    tools: &[Value],
    server: &str,
    tool: &str,
    args: &Value,
) -> Explanation {
    let sink = Arc::new(VecSink::new());
    let mut builder = Pipeline::builder().sink(sink.clone());
    for interceptor in floor::standard().into_iter().chain(super::standard()) {
        builder = builder.add(interceptor);
    }
    let pipeline = builder.build();
    let catalog = CatalogHandle::default();

    // 1. The listing, as a server result.
    let mut visible_tools = Vec::new();
    let list = json!({"jsonrpc": "2.0", "id": "explain-list", "result": {"tools": tools}});
    if let Some(list) = frame(&list, Direction::ServerToHost) {
        let mut cx = ctx(&policy, &catalog, server);
        cx.correlated = Some(PendingRequest {
            method: Method::ToolsList,
            name: None,
            args_digest: crate::args_digest(None),
            started_at: std::time::Instant::now(),
            synthetic: true,
            cursor: None,
        });
        if let Step::Done(Outcome::Forward(listed)) =
            pipeline.run(cx, list, &Answers(Some(Method::ToolsList)))
        {
            visible_tools = listed
                .value()
                .pointer("/result/tools")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|t| t["name"].as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
        }
    }

    // 2. The call.
    let call = json!({"jsonrpc": "2.0", "id": "explain-call", "method": "tools/call",
        "params": {"name": tool, "arguments": args}});
    let Some(call) = frame(&call, Direction::HostToServer) else {
        return Explanation {
            steps: Vec::new(),
            final_: Final::Dropped,
            findings: Vec::new(),
            visible_tools,
        };
    };
    let (step, steps) = pipeline.explain(ctx(&policy, &catalog, server), call, &Answers(None));
    let final_ = match step {
        Step::Done(Outcome::Forward(f)) => Final::Forwarded {
            request: f.value().clone(),
        },
        Step::Done(Outcome::Reply(f)) => Final::Answered {
            reply: f.value().clone(),
        },
        Step::Done(Outcome::Drop) => Final::Dropped,
        Step::Parked(_) => Final::Held,
    };
    let findings = sink
        .events()
        .into_iter()
        .rev()
        .find(|e| e.method.as_deref() == Some("tools/call"))
        .map(|e| e.findings)
        .unwrap_or_default();
    Explanation {
        steps,
        final_,
        findings,
        visible_tools,
    }
}
