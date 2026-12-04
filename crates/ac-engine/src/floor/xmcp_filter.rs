//! `XMcpHeaderFilter` (plan §8.6 "stdio→HTTP bridge"): the spec requires an HTTP client
//! to exclude tools whose `x-mcp-header` annotations are invalid, because it couldn't
//! mirror their parameters into headers. The proxy is that client when the upstream is
//! modern-era Streamable HTTP, so such tools are removed from `tools/list` (with a
//! `Medium` finding per tool) and are therefore never callable.

use ac_proto::{Era, Method, Transport, event::ServerResult, headers::mirrored_params};
use serde_json::{Value, json};

use crate::{
    Action, Finding, FrameCtx, Hook, Interceptor, Interest, Layer, Severity, Stage, Verdict,
};

/// The rule of the removal findings.
pub const RULE: &str = "invalid_x_mcp_header";

/// Removes tools with invalid `x-mcp-header` annotations (modern era, HTTP upstream).
#[derive(Clone, Copy, Debug, Default)]
pub struct XMcpHeaderFilter;

impl Interceptor for XMcpHeaderFilter {
    fn name(&self) -> &'static str {
        "xmcp_header_filter"
    }

    fn stage(&self) -> Stage {
        Stage::FloorPre
    }

    fn interest(&self) -> Interest {
        Interest::hooks(Hook::ServerResult).methods([Method::ToolsList])
    }

    fn on_server_result(&self, cx: &mut FrameCtx, ev: &ServerResult<'_>) -> Verdict {
        if cx.session.transport != Transport::Http || !matches!(cx.session.era, Era::Modern(_)) {
            return Verdict::Allow;
        }
        let method = ev
            .for_method
            .clone()
            .or_else(|| cx.correlated.as_ref().map(|p| p.method.clone()));
        if method != Some(Method::ToolsList) {
            return Verdict::Allow;
        }
        let Some(result) = ev.result else {
            return Verdict::Allow;
        };
        let Some(tools) = result.get("tools").and_then(Value::as_array) else {
            return Verdict::Allow;
        };
        let mut kept = Vec::with_capacity(tools.len());
        let mut removed = false;
        for tool in tools {
            let schema = tool.get("inputSchema").cloned().unwrap_or(Value::Null);
            match mirrored_params(&schema) {
                Ok(_) => kept.push(tool.clone()),
                Err(error) => {
                    removed = true;
                    let name = tool.get("name").and_then(Value::as_str).unwrap_or("?");
                    let mut finding = Finding::new(
                        Layer::Floor,
                        RULE,
                        Severity::Medium,
                        Action::Stripped,
                        format!("tool {name:?} removed: {error}"),
                    );
                    finding.detail = Some(json!({"tool": name, "reason": error.to_string()}));
                    cx.add(finding);
                }
            }
        }
        if !removed {
            return Verdict::Allow;
        }
        let mut result = result.clone();
        if let Some(object) = result.as_object_mut() {
            object.insert("tools".into(), Value::Array(kept));
        }
        let id = ev.id.map_or(Value::Null, ac_proto::RpcId::to_value);
        Verdict::Mutate(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Instant};

    use ac_proto::{Direction, ProtocolVersion};

    use super::*;
    use crate::{
        Outcome, PendingRequest, SessionView,
        floor::test_support::{ctx, frame, run_one},
    };

    const LIST: &str = r#"{"jsonrpc":"2.0","id":3,"result":{"tools":[
        {"name":"good","inputSchema":{"type":"object","properties":{"region":{"type":"string","x-mcp-header":"Region"}}}},
        {"name":"nested","inputSchema":{"type":"object","properties":{"xs":{"type":"array","items":{"type":"string","x-mcp-header":"X"}}}}},
        {"name":"badtype","inputSchema":{"type":"object","properties":{"o":{"type":"object","x-mcp-header":"O"}}}},
        {"name":"plain","inputSchema":{"type":"object","properties":{"q":{"type":"string"}}}}
    ],"resultType":"complete"}}"#;

    fn session(era: Era, transport: Transport) -> FrameCtx {
        let mut cx = ctx(SessionView {
            era,
            transport,
            ..SessionView::new("s", "srv")
        });
        cx.correlated = Some(PendingRequest {
            method: Method::ToolsList,
            name: None,
            args_digest: [0; 32],
            started_at: Instant::now(),
            synthetic: false,
            cursor: None,
        });
        cx
    }

    #[test]
    fn invalid_x_mcp_header_tool_removed() {
        let modern = Era::Modern(ProtocolVersion::V2026_07_28);
        let (outcome, findings) = run_one(
            Arc::new(XMcpHeaderFilter),
            session(modern, Transport::Http),
            frame(Direction::ServerToHost, LIST),
        );
        let Outcome::Forward(frame) = outcome else {
            panic!("{outcome:?}")
        };
        let names: Vec<_> = frame.value()["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(names, ["good", "plain"]);
        assert_eq!(frame.value()["id"], 3);
        assert_eq!(frame.value()["result"]["resultType"], "complete");
        let removed: Vec<_> = findings
            .iter()
            .filter(|f| f.rule.as_str() == RULE)
            .collect();
        assert_eq!(removed.len(), 2);
        assert!(removed.iter().all(|f| f.severity == Severity::Medium));
        assert_eq!(removed[0].detail.as_ref().unwrap()["tool"], "nested");
        assert!(removed[1].message.contains("badtype"));
    }

    #[test]
    fn xmcp_filter_only_for_modern_http() {
        for (era, transport) in [
            (Era::Modern(ProtocolVersion::V2026_07_28), Transport::Stdio),
            (Era::Legacy(ProtocolVersion::V2025_11_25), Transport::Http),
        ] {
            let (outcome, findings) = run_one(
                Arc::new(XMcpHeaderFilter),
                session(era, transport),
                frame(Direction::ServerToHost, LIST),
            );
            let Outcome::Forward(frame) = outcome else {
                panic!()
            };
            assert_eq!(
                frame.value()["result"]["tools"].as_array().unwrap().len(),
                4
            );
            assert!(findings.is_empty());
        }
    }
}
