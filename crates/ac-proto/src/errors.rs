//! JSON-RPC error codes (plan §8.8) and response builders.

use serde_json::{Map, Value, json};

use crate::RpcId;

/// Invalid JSON: strict-parse failure (duplicate keys, bad UTF-8, too deep).
pub const PARSE_ERROR: i32 = -32700;
/// Not a valid request: duplicate in-flight id, batch outside 2025-03-26, bad envelope.
pub const INVALID_REQUEST: i32 = -32600;
/// Unknown method.
pub const METHOD_NOT_FOUND: i32 = -32601;
/// Invalid parameters.
pub const INVALID_PARAMS: i32 = -32602;
/// Internal error (for example a panic inside an interceptor).
pub const INTERNAL_ERROR: i32 = -32603;
/// Header/body mismatch on HTTP downstream (MCP spec).
pub const HEADER_MISMATCH: i32 = -32020;

/// aircurtain's own error codes, in the implementation range −32010…−32019.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(i32)]
pub enum AcCode {
    /// A policy-stage deny.
    PolicyDenied = -32010,
    /// A call to a rug-pulled, unpinned or hidden item.
    LockViolation = -32011,
    /// Size, depth or in-flight cap exceeded.
    FrameLimit = -32012,
    /// Hold timeout or `--upstream-timeout`.
    Timeout = -32013,
    /// The child died, an HTTP connect failed, or a catalog refresh failed.
    UpstreamUnavailable = -32014,
    /// A blocked URL, or a path outside its allowlist.
    EgressBlocked = -32015,
}

impl AcCode {
    /// The numeric code.
    pub fn code(self) -> i32 {
        self as i32
    }

    /// The symbolic name, for example `AC_POLICY_DENIED`.
    pub fn name(self) -> &'static str {
        match self {
            Self::PolicyDenied => "AC_POLICY_DENIED",
            Self::LockViolation => "AC_LOCK_VIOLATION",
            Self::FrameLimit => "AC_FRAME_LIMIT",
            Self::Timeout => "AC_TIMEOUT",
            Self::UpstreamUnavailable => "AC_UPSTREAM_UNAVAILABLE",
            Self::EgressBlocked => "AC_EGRESS_BLOCKED",
        }
    }
}

impl From<AcCode> for i32 {
    fn from(code: AcCode) -> Self {
        code.code()
    }
}

/// A JSON-RPC error response; `id: null` when `id` is `None`.
pub fn error_response(id: Option<&RpcId>, code: i32, message: &str, data: Option<Value>) -> Value {
    let mut error = Map::new();
    error.insert("code".into(), Value::from(code));
    error.insert("message".into(), Value::from(message));
    if let Some(data) = data {
        error.insert("data".into(), data);
    }
    json!({
        "jsonrpc": "2.0",
        "id": id.map_or(Value::Null, RpcId::to_value),
        "error": Value::Object(error),
    })
}

/// A JSON-RPC success response carrying `result`.
pub fn result_response(id: &RpcId, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id.to_value(), "result": result})
}

/// A `CallToolResult` reporting a denial the LLM can read and self-correct from.
pub fn tool_error_result(message: &str) -> Value {
    json!({"content": [{"type": "text", "text": message}], "isError": true})
}

/// The `data` member every aircurtain error carries.
pub fn ac_data(rule: &str, layer: &str, finding_id: &str) -> Value {
    json!({"aircurtain": {"rule": rule, "layer": layer, "finding": finding_id}})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_codes_match_plan_table() {
        assert_eq!(INVALID_REQUEST, -32600);
        assert_eq!(PARSE_ERROR, -32700);
        assert_eq!(METHOD_NOT_FOUND, -32601);
        assert_eq!(INVALID_PARAMS, -32602);
        assert_eq!(INTERNAL_ERROR, -32603);
        assert_eq!(HEADER_MISMATCH, -32020);
        for (code, number, name) in [
            (AcCode::PolicyDenied, -32010, "AC_POLICY_DENIED"),
            (AcCode::LockViolation, -32011, "AC_LOCK_VIOLATION"),
            (AcCode::FrameLimit, -32012, "AC_FRAME_LIMIT"),
            (AcCode::Timeout, -32013, "AC_TIMEOUT"),
            (
                AcCode::UpstreamUnavailable,
                -32014,
                "AC_UPSTREAM_UNAVAILABLE",
            ),
            (AcCode::EgressBlocked, -32015, "AC_EGRESS_BLOCKED"),
        ] {
            assert_eq!(code.code(), number);
            assert_eq!(i32::from(code), number);
            assert_eq!(code.name(), name);
        }
    }

    #[test]
    fn tool_error_result_shape() {
        assert_eq!(
            tool_error_result("Blocked by policy"),
            json!({"content": [{"type": "text", "text": "Blocked by policy"}], "isError": true})
        );
    }

    #[test]
    fn error_response_null_id() {
        let response = error_response(None, INVALID_REQUEST, "bad", None);
        assert_eq!(
            response,
            json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32600, "message": "bad"}})
        );
        let with_data = error_response(
            Some(&RpcId::from("a")),
            AcCode::PolicyDenied.code(),
            "denied",
            Some(ac_data("r1", "policy", "01J")),
        );
        assert_eq!(with_data["id"], "a");
        assert_eq!(with_data["error"]["data"]["aircurtain"]["rule"], "r1");
        assert_eq!(with_data["error"]["data"]["aircurtain"]["layer"], "policy");
        assert_eq!(with_data["error"]["data"]["aircurtain"]["finding"], "01J");
        assert_eq!(result_response(&RpcId::Num(4), json!({}))["id"], json!(4));
    }
}
