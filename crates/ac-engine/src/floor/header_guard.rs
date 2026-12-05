//! `HeaderGuard` (plan §8.6, §9.1, threat model #13): on a modern HTTP request, the
//! routing headers must agree with the body, which stays the source of truth.
//!
//! - `MCP-Protocol-Version` against `params._meta` protocol version;
//! - `Mcp-Method` against `method`;
//! - `Mcp-Name` (Base64 sentinel decoded) against `params.name` / `params.uri`;
//! - each `Mcp-Param-*` the **upstream** tool schema mirrors (`x-mcp-header`) against the
//!   argument (integers compared numerically).
//!
//! A missing required header or any mismatch is denied with `-32020` (`HeaderMismatch`);
//! `HttpDown` answers it with HTTP 400. The upstream request's headers are recomputed
//! from the final body by `HttpUp` (HeaderSync), so a policy mutation can't desync them.

use ac_proto::{
    Era, Method,
    errors::HEADER_MISMATCH,
    event::ClientRequest,
    headers::{
        MCP_METHOD, MCP_NAME, MCP_PROTOCOL_VERSION, decode_value, header_value_for_json,
        mirrored_params,
    },
    meta,
};
use serde_json::Value;

use crate::{
    FrameCtx, Hook, Interceptor, Interest, Stage, Verdict, catalog::ItemKind, verdict::Deny,
};

/// The deny rule.
pub const RULE: &str = "header_mismatch";

/// Checks inbound modern headers against the body.
#[derive(Clone, Copy, Debug, Default)]
pub struct HeaderGuard;

fn mismatch(message: impl Into<String>) -> Verdict {
    Verdict::Deny(Deny::new(HEADER_MISMATCH, RULE, message))
}

/// The decoded header, `Err` when it isn't valid text or Base64.
fn header(headers: &http::HeaderMap, name: &str) -> Option<Result<String, String>> {
    let raw = headers.get(name)?;
    Some(
        raw.to_str()
            .map_err(|_| format!("{name} is not visible ASCII"))
            .and_then(|text| decode_value(text).map_err(|e| format!("{name}: {e}"))),
    )
}

/// Compares a mirrored header with the argument it mirrors (integers numerically).
fn same_value(header: &str, body: &Value) -> bool {
    match body {
        Value::Number(number) => match (header.trim().parse::<f64>(), number.as_f64()) {
            (Ok(h), Some(b)) => h == b,
            _ => false,
        },
        other => matches!(header_value_for_json(other), Ok(Some(text)) if text == header),
    }
}

impl Interceptor for HeaderGuard {
    fn name(&self) -> &'static str {
        "header_guard"
    }

    fn stage(&self) -> Stage {
        Stage::FloorPre
    }

    fn interest(&self) -> Interest {
        Interest::hooks(Hook::ClientRequest)
    }

    fn on_client_request(&self, cx: &mut FrameCtx, ev: &ClientRequest<'_>) -> Verdict {
        let Some(headers) = cx.headers.as_ref() else {
            return Verdict::Allow;
        };
        let body_version = ev.params.and_then(meta::protocol_version);
        if !matches!(cx.session.era, Era::Modern(_)) && body_version.is_none() {
            return Verdict::Allow;
        }
        // MCP-Protocol-Version.
        let Some(version) = body_version else {
            return mismatch("a modern request needs params._meta protocol version");
        };
        match header(headers, MCP_PROTOCOL_VERSION) {
            None => return mismatch(format!("missing {MCP_PROTOCOL_VERSION} header")),
            Some(Err(e)) => return mismatch(e),
            Some(Ok(h)) if h != version.as_str() => {
                return mismatch(format!(
                    "{MCP_PROTOCOL_VERSION} {h:?} does not match _meta {:?}",
                    version.as_str()
                ));
            }
            Some(Ok(_)) => {}
        }
        // Mcp-Method.
        match header(headers, MCP_METHOD) {
            None => return mismatch(format!("missing {MCP_METHOD} header")),
            Some(Err(e)) => return mismatch(e),
            Some(Ok(h)) if h != ev.method.as_str() => {
                return mismatch(format!(
                    "{MCP_METHOD} {h:?} does not match method {:?}",
                    ev.method.as_str()
                ));
            }
            Some(Ok(_)) => {}
        }
        // Mcp-Name.
        if let Some(field) = ev.method.target_name_field() {
            let target = ev.params.and_then(|p| p.get(field)).and_then(Value::as_str);
            match (header(headers, MCP_NAME), target) {
                (None, Some(_)) => return mismatch(format!("missing {MCP_NAME} header")),
                (Some(Err(e)), _) => return mismatch(e),
                (Some(Ok(h)), target) if Some(h.as_str()) != target => {
                    return mismatch(format!(
                        "{MCP_NAME} {h:?} does not match params.{field} {target:?}"
                    ));
                }
                _ => {}
            }
        }
        // Mcp-Param-* from the upstream schema.
        if *ev.method != Method::ToolsCall {
            return Verdict::Allow;
        }
        let Some(tool) = ev
            .params
            .and_then(|p| p.get("name"))
            .and_then(Value::as_str)
        else {
            return Verdict::Allow;
        };
        let mirrored = {
            let catalog = cx.catalog.read();
            catalog
                .upstream
                .get(ItemKind::Tool, tool)
                .and_then(|item| item.definition.get("inputSchema"))
                .and_then(|schema| mirrored_params(schema).ok())
                .unwrap_or_default()
        };
        let args = ev.params.and_then(|p| p.get("arguments"));
        for param in mirrored {
            let value = args
                .and_then(|a| a.pointer(&param.pointer))
                .filter(|v| !v.is_null());
            match (header(headers, &param.header), value) {
                (None, None) => {}
                (None, Some(_)) => {
                    return mismatch(format!("missing {} header", param.header));
                }
                (Some(Err(e)), _) => return mismatch(e),
                (Some(Ok(h)), None) => {
                    return mismatch(format!(
                        "{} {h:?} has no argument at {}",
                        param.header, param.pointer
                    ));
                }
                (Some(Ok(h)), Some(value)) if !same_value(&h, value) => {
                    return mismatch(format!(
                        "{} {h:?} does not match arguments{} {value}",
                        param.header, param.pointer
                    ));
                }
                (Some(Ok(_)), Some(_)) => {}
            }
        }
        Verdict::Allow
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ac_proto::{Direction, ProtocolVersion};
    use http::{HeaderMap, HeaderValue};
    use serde_json::json;

    use super::*;
    use crate::{
        Outcome, Pipeline, SessionView, Step,
        catalog::{CatalogHandle, ItemKind},
        floor::test_support::frame,
    };

    const VERSION: &str = "2026-07-28";

    fn catalog() -> CatalogHandle {
        let catalog = CatalogHandle::default();
        {
            let mut state = catalog.write();
            state.commit_page(
                ItemKind::Tool,
                &[
                    json!({"name": "locate", "inputSchema": {"type": "object", "properties": {
                    "region": {"type": "string", "x-mcp-header": "Region"},
                    "limit": {"type": "integer", "x-mcp-header": "Limit"},
                    "query": {"type": "string"}}}}),
                ],
                true,
                true,
            );
        }
        catalog
    }

    fn request(name: &str, args: Value) -> Value {
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
            "name": name, "arguments": args,
            "_meta": {"io.modelcontextprotocol/protocolVersion": VERSION}}})
    }

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (k, v) in pairs {
            map.insert(*k, HeaderValue::from_str(v).unwrap());
        }
        map
    }

    fn base(name: &str) -> Vec<(&'static str, String)> {
        vec![
            (MCP_PROTOCOL_VERSION, VERSION.to_owned()),
            (MCP_METHOD, "tools/call".to_owned()),
            (MCP_NAME, name.to_owned()),
        ]
    }

    /// The verdict code (`None` when allowed) and message.
    fn run(body: &Value, pairs: &[(&'static str, String)]) -> Option<(i64, String)> {
        let pipeline = Pipeline::builder().add(Arc::new(HeaderGuard)).build();
        let mut session = SessionView::new("s1", "srv");
        session.era = Era::Modern(ProtocolVersion::V2026_07_28);
        let mut cx = FrameCtx::new(Arc::new(session), catalog());
        let pairs: Vec<(&'static str, &str)> =
            pairs.iter().map(|(k, v)| (*k, v.as_str())).collect();
        cx.headers = Some(headers(&pairs));
        let Step::Done(outcome) = pipeline.run(
            cx,
            frame(Direction::HostToServer, &body.to_string()),
            &ac_proto::NoCorrelation,
        ) else {
            panic!("parked");
        };
        match outcome {
            Outcome::Forward(_) => None,
            Outcome::Reply(reply) => {
                let error = &reply.value()["error"];
                Some((
                    error["code"].as_i64().unwrap(),
                    error["message"].as_str().unwrap().to_owned(),
                ))
            }
            Outcome::Drop => panic!("dropped"),
        }
    }

    #[test]
    fn header_guard_accepts_consistent_headers() {
        let mut pairs = base("locate");
        pairs.push(("Mcp-Param-Region", "eu-west1".into()));
        pairs.push(("Mcp-Param-Limit", "10".into()));
        let body = request(
            "locate",
            json!({"region": "eu-west1", "limit": 10.0, "query": "x"}),
        );
        assert_eq!(run(&body, &pairs), None);
        // Base64 sentinel names decode first.
        let mut pairs = base("=?base64?bG9jYXRl?=");
        pairs.push(("Mcp-Param-Region", "eu-west1".into()));
        assert_eq!(
            run(&request("locate", json!({"region": "eu-west1"})), &pairs),
            None
        );
    }

    #[test]
    fn header_guard_rejects_name_mismatch_400() {
        let mut pairs = base("delete_all");
        pairs.push(("Mcp-Param-Region", "eu-west1".into()));
        let (code, message) =
            run(&request("locate", json!({"region": "eu-west1"})), &pairs).unwrap();
        assert_eq!(code, -32020);
        assert!(message.contains("Mcp-Name"), "{message}");
        // Missing headers and a method mismatch.
        let missing: Vec<_> = base("locate")
            .into_iter()
            .filter(|(k, _)| *k != MCP_NAME)
            .collect();
        assert_eq!(
            run(&request("locate", json!({})), &missing).unwrap().0,
            -32020
        );
        let mut wrong = base("locate");
        wrong[1].1 = "tools/list".into();
        assert!(
            run(&request("locate", json!({})), &wrong)
                .unwrap()
                .1
                .contains("Mcp-Method")
        );
        let mut old = base("locate");
        old[0].1 = "2025-11-25".into();
        assert!(
            run(&request("locate", json!({})), &old)
                .unwrap()
                .1
                .contains("MCP-Protocol-Version")
        );
    }

    #[test]
    fn header_guard_rejects_param_mismatch_400() {
        let mut pairs = base("locate");
        pairs.push(("Mcp-Param-Region", "us-east1".into()));
        let (code, message) =
            run(&request("locate", json!({"region": "eu-west1"})), &pairs).unwrap();
        assert_eq!(code, -32020);
        assert!(message.contains("Mcp-Param-Region"), "{message}");
        // A mirrored argument without its header, and a header without its argument.
        assert!(
            run(
                &request("locate", json!({"region": "eu-west1"})),
                &base("locate")
            )
            .is_some()
        );
        let mut extra = base("locate");
        extra.push(("Mcp-Param-Limit", "5".into()));
        assert!(run(&request("locate", json!({})), &extra).is_some());
        // Integers compare numerically.
        let mut limit = base("locate");
        limit.push(("Mcp-Param-Limit", "7".into()));
        assert!(run(&request("locate", json!({"limit": 8})), &limit).is_some());
    }

    #[test]
    fn header_guard_ignores_stdio_and_legacy() {
        let pipeline = Pipeline::builder().add(Arc::new(HeaderGuard)).build();
        let cx = FrameCtx::new(Arc::new(SessionView::new("s1", "srv")), catalog());
        let body = request("locate", json!({"region": "eu-west1"}));
        let Step::Done(Outcome::Forward(_)) = pipeline.run(
            cx,
            frame(Direction::HostToServer, &body.to_string()),
            &ac_proto::NoCorrelation,
        ) else {
            panic!("no headers: nothing to check");
        };
    }
}
