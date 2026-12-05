//! Shared helpers for the policy interceptor tests (E10-EN03).
#![allow(dead_code)]
#![allow(
    clippy::result_large_err,
    reason = "test helpers hand a held frame back as the error; it is not an error path"
)]

use std::{path::Path, sync::Arc, time::Instant};

use ac_engine::{
    CompiledPolicy, Finding, FrameCtx, Interceptor, Outcome, Parked, PendingRequest, Pipeline,
    PolicyMode, SessionView, Step, VecSink,
    catalog::{CatalogHandle, ItemKind},
    policy::{
        compiled::compile,
        expand::{ExpandEnv, expand},
        load_str,
    },
};
use ac_proto::{
    Direction, Era, Frame, FrameMeta, Limits, Method, ProtocolVersion, RpcId, Transport,
    event::Correlation,
};
use bytes::Bytes;
use indexmap::IndexMap;
use serde_json::{Value, json};

/// Compiles `yaml` (workspace: a temp dir; no environment).
pub fn policy(yaml: &str) -> Arc<CompiledPolicy> {
    policy_in(yaml, &std::env::temp_dir().join("ac-ws"), &[])
}

/// Compiles `yaml` with a workspace and environment.
pub fn policy_in(yaml: &str, workspace: &Path, env: &[(&str, &str)]) -> Arc<CompiledPolicy> {
    let mut doc = load_str(yaml, "p.yaml").unwrap_or_else(|e| panic!("{e}"));
    let lookup = |name: &str| {
        env.iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| (*v).to_owned())
    };
    let overrides = IndexMap::new();
    let ctx = expand(
        &mut doc,
        "p.yaml",
        &ExpandEnv {
            workspace,
            ctx_overrides: &overrides,
            env: &lookup,
        },
    )
    .unwrap_or_else(|e| panic!("{e}"));
    Arc::new(compile(&doc, ctx, "p.yaml", false).unwrap_or_else(|e| panic!("{e}")))
}

/// The same policy in another mode.
pub fn with_mode(policy: &str, mode: PolicyMode) -> Arc<CompiledPolicy> {
    let text = match mode {
        PolicyMode::Monitor => policy.replacen("version: 1\n", "version: 1\nmode: monitor\n", 1),
        _ => policy.to_owned(),
    };
    self::policy(&text)
}

/// What happened to a frame.
#[derive(Debug)]
pub enum Got {
    /// Forwarded (possibly mutated).
    Forward(Value),
    /// Answered by aircurtain.
    Reply(Value),
    /// Dropped.
    Drop,
}

impl Got {
    /// The forwarded body.
    pub fn forwarded(&self) -> &Value {
        match self {
            Self::Forward(v) => v,
            other => panic!("not forwarded: {other:?}"),
        }
    }

    /// The reply body.
    pub fn reply(&self) -> &Value {
        match self {
            Self::Reply(v) => v,
            other => panic!("not a reply: {other:?}"),
        }
    }

    /// The reply's JSON-RPC error code, or a tool error's marker `-1`.
    pub fn deny_code(&self) -> i64 {
        let reply = self.reply();
        if let Some(code) = reply["error"]["code"].as_i64() {
            return code;
        }
        assert_eq!(reply["result"]["isError"], true, "{reply}");
        -1
    }

    /// The deny message (JSON-RPC error or tool error text).
    pub fn deny_message(&self) -> String {
        let reply = self.reply();
        reply["error"]["message"]
            .as_str()
            .or_else(|| reply["result"]["content"][0]["text"].as_str())
            .unwrap_or_default()
            .to_owned()
    }
}

/// One frame's result.
#[derive(Debug)]
pub struct Sent {
    /// The outcome.
    pub got: Got,
    /// Its findings.
    pub findings: Vec<Finding>,
}

impl Sent {
    /// A finding for `rule`.
    pub fn finding(&self, rule: &str) -> Option<&Finding> {
        self.findings.iter().find(|f| f.rule.as_str() == rule)
    }
}

/// Answers every id with `method`.
struct Answers(Option<Method>);

impl Correlation for Answers {
    fn request_method(&self, _id: &RpcId) -> Option<Method> {
        self.0.clone()
    }

    fn is_server_ask(&self, _id: &RpcId) -> bool {
        false
    }
}

/// A pipeline of policy interceptors for server `srv`.
pub struct Harness {
    pub pipeline: Arc<Pipeline>,
    pub sink: Arc<VecSink>,
    pub catalog: CatalogHandle,
    pub policy: Arc<CompiledPolicy>,
    pub server: &'static str,
    pub era: Era,
}

impl Harness {
    pub fn new(policy: Arc<CompiledPolicy>, interceptors: Vec<Arc<dyn Interceptor>>) -> Self {
        let sink = Arc::new(VecSink::new());
        let mut builder = Pipeline::builder().sink(sink.clone());
        for ic in interceptors {
            builder = builder.add(ic);
        }
        Self {
            pipeline: Arc::new(builder.build()),
            sink,
            catalog: CatalogHandle::default(),
            policy,
            server: "srv",
            era: Era::Legacy(ProtocolVersion::V2025_11_25),
        }
    }

    pub fn modern(mut self) -> Self {
        self.era = Era::Modern(ProtocolVersion::V2026_07_28);
        self
    }

    pub fn ctx(&self, correlated: Option<(Method, Option<&str>)>) -> FrameCtx {
        let mut session = SessionView::new("s1", self.server);
        session.policy_mode = self.policy.mode;
        session.era = self.era.clone();
        session.client_info = Some(json!({"name": "test-host", "version": "1"}));
        let mut cx = FrameCtx::new(Arc::new(session), self.catalog.clone());
        cx.policy = self.policy.clone();
        cx.correlated = correlated.map(|(method, name)| PendingRequest {
            method,
            name: name.map(str::to_owned),
            args_digest: [0; 32],
            started_at: Instant::now(),
            synthetic: false,
            cursor: None,
        });
        cx
    }

    pub fn run(&self, cx: FrameCtx, dir: Direction, body: &Value) -> Sent {
        match self.step(cx, dir, body) {
            Ok(sent) => sent,
            Err(_) => panic!("parked"),
        }
    }

    /// [`Harness::run`], but a held frame comes back parked.
    pub fn step(&self, cx: FrameCtx, dir: Direction, body: &Value) -> Result<Sent, Parked> {
        let method = cx.correlated.as_ref().map(|p| p.method.clone());
        let frame = Frame::decode(
            Bytes::from(body.to_string()),
            dir,
            FrameMeta::new(1, Transport::Stdio),
            &Limits::default(),
        )
        .unwrap();
        match self.pipeline.run(cx, frame, &Answers(method)) {
            Step::Done(outcome) => Ok(self.sent(outcome)),
            Step::Parked(parked) => Err(*parked),
        }
    }

    /// `tools/call name(args)`, possibly held.
    pub fn call_step(&self, name: &str, args: Value) -> Result<Sent, Parked> {
        let body = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call",
                          "params": {"name": name, "arguments": args}});
        self.step(self.ctx(None), Direction::HostToServer, &body)
    }

    /// Resumes a parked frame to its outcome.
    pub async fn resume(&self, parked: Parked) -> Sent {
        let outcome = parked.resume(self.pipeline.clone()).await;
        self.sent(outcome)
    }

    /// The outcome plus the last trace event's findings.
    pub fn sent(&self, outcome: Outcome) -> Sent {
        let findings = self
            .sink
            .events()
            .pop()
            .map(|e| e.findings)
            .unwrap_or_default();
        let got = match outcome {
            Outcome::Forward(f) => Got::Forward(f.value().clone()),
            Outcome::Reply(f) => Got::Reply(f.value().clone()),
            Outcome::Drop => Got::Drop,
        };
        Sent { got, findings }
    }

    /// Puts `tools` in the upstream catalog (fresh, single page).
    pub fn list_tools(&self, tools: &[Value]) {
        let mut catalog = self.catalog.write();
        catalog.commit_page(ItemKind::Tool, tools, true, true);
        catalog.mark_fresh(ItemKind::Tool, None);
    }

    /// A host request.
    pub fn request(&self, method: &str, params: Value) -> Sent {
        let body = json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params});
        self.run(self.ctx(None), Direction::HostToServer, &body)
    }

    /// `tools/call name(args)`.
    pub fn call(&self, name: &str, args: Value) -> Sent {
        self.request("tools/call", json!({"name": name, "arguments": args}))
    }

    /// A server result answering `method`.
    pub fn result(&self, method: Method, result: Value) -> Sent {
        let body = json!({"jsonrpc": "2.0", "id": 7, "result": result});
        self.run(
            self.ctx(Some((method, None))),
            Direction::ServerToHost,
            &body,
        )
    }

    /// A server result answering the request `method` with `params` (correlated with
    /// its target name and argument digest, as the proxy records them).
    pub fn result_for(&self, method: Method, params: &Value, result: Value) -> Sent {
        let name = method
            .target_name_field()
            .and_then(|field| params.get(field))
            .and_then(Value::as_str);
        let mut cx = self.ctx(Some((method, name)));
        if let Some(pending) = cx.correlated.as_mut() {
            pending.args_digest = ac_engine::args_digest(Some(params));
        }
        let body = json!({"jsonrpc": "2.0", "id": 7, "result": result});
        self.run(cx, Direction::ServerToHost, &body)
    }

    /// The host's answer to a legacy server ask of `method`.
    pub fn answer(&self, method: Method, result: Value) -> Sent {
        let body = json!({"jsonrpc": "2.0", "id": "a1", "result": result});
        self.run(
            self.ctx(Some((method, None))),
            Direction::HostToServer,
            &body,
        )
    }

    /// A server→host ask.
    pub fn ask(&self, method: &str, params: Value) -> Sent {
        let body = json!({"jsonrpc": "2.0", "id": "a1", "method": method, "params": params});
        self.run(self.ctx(None), Direction::ServerToHost, &body)
    }
}

/// `{name, description, inputSchema}`.
pub fn tool(name: &str, schema: Value) -> Value {
    json!({"name": name, "description": format!("The {name} tool"), "inputSchema": schema})
}
