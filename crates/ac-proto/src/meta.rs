//! `_meta` keys and `resultType` (2026-07-28 conventions).

use serde_json::{Map, Value};

use crate::version::ProtocolVersion;

/// `_meta` key carrying the protocol version on every modern request.
pub const PROTOCOL_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
/// `_meta` key carrying the client capabilities on every modern request.
pub const CLIENT_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
/// `_meta` key carrying the client info on every modern request.
pub const CLIENT_INFO: &str = "io.modelcontextprotocol/clientInfo";
/// `_meta` key carrying the server info.
pub const SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";
/// `_meta` key replacing `logging/setLevel` in the modern era.
pub const LOG_LEVEL: &str = "io.modelcontextprotocol/logLevel";
/// `_meta` key tagging notifications of a `subscriptions/listen` stream.
pub const SUBSCRIPTION_ID: &str = "io.modelcontextprotocol/subscriptionId";

/// `params._meta`, if present.
fn meta(params: &Value) -> Option<&Value> {
    params.get("_meta")
}

/// The protocol version in `params._meta`, if present and a string.
pub fn protocol_version(params: &Value) -> Option<ProtocolVersion> {
    meta(params)?
        .get(PROTOCOL_VERSION)?
        .as_str()
        .map(ProtocolVersion::parse)
}

/// The client capabilities in `params._meta`.
pub fn client_caps(params: &Value) -> Option<&Value> {
    meta(params)?.get(CLIENT_CAPABILITIES)
}

/// Replaces (or inserts) the client capabilities in `params._meta`, creating `_meta`
/// when missing. Returns `false` (and changes nothing) when `params` or an existing
/// `_meta` isn't an object.
pub fn set_client_caps(params: &mut Value, caps: Value) -> bool {
    let Some(params) = params.as_object_mut() else {
        return false;
    };
    let meta = params
        .entry("_meta")
        .or_insert_with(|| Value::Object(Map::new()));
    match meta.as_object_mut() {
        Some(meta) => {
            meta.insert(CLIENT_CAPABILITIES.to_owned(), caps);
            true
        }
        None => false,
    }
}

/// The progress token in `params._meta.progressToken`.
pub fn progress_token(params: &Value) -> Option<&Value> {
    meta(params)?.get("progressToken")
}

/// The `resultType` of a result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResultType {
    /// `"complete"`, or the field is absent.
    Complete,
    /// `"input_required"` (an MRTR `InputRequiredResult`).
    InputRequired,
    /// Any other value, kept for telemetry (a non-string becomes its JSON text).
    Other(String),
}

/// Reads `result.resultType`; an absent field means `Complete`.
pub fn result_type(result: &Value) -> ResultType {
    match result.get("resultType") {
        None => ResultType::Complete,
        Some(Value::String(text)) => match text.as_str() {
            "complete" => ResultType::Complete,
            "input_required" => ResultType::InputRequired,
            other => ResultType::Other(other.to_owned()),
        },
        Some(other) => ResultType::Other(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn meta_reads_protocol_version_from_params_meta() {
        let params =
            json!({"_meta": {PROTOCOL_VERSION: "2026-07-28", CLIENT_CAPABILITIES: {"roots": {}}}});
        assert_eq!(
            protocol_version(&params),
            Some(ProtocolVersion::V2026_07_28)
        );
        assert_eq!(client_caps(&params), Some(&json!({"roots": {}})));
        assert_eq!(protocol_version(&json!({})), None);
        assert_eq!(
            protocol_version(&json!({"_meta": {PROTOCOL_VERSION: 5}})),
            None
        );
        assert_eq!(protocol_version(&json!(null)), None);
        assert_eq!(
            protocol_version(&json!({"protocolVersion": "2026-07-28"})),
            None,
            "only _meta counts"
        );
    }

    #[test]
    fn meta_set_client_caps() {
        let mut params = json!({"name": "x"});
        assert!(set_client_caps(&mut params, json!({})));
        assert_eq!(params["_meta"][CLIENT_CAPABILITIES], json!({}));
        let mut existing = json!({"_meta": {PROTOCOL_VERSION: "2026-07-28", CLIENT_CAPABILITIES: {"sampling": {}}}});
        assert!(set_client_caps(&mut existing, json!({"roots": {}})));
        assert_eq!(existing["_meta"][CLIENT_CAPABILITIES], json!({"roots": {}}));
        assert_eq!(existing["_meta"][PROTOCOL_VERSION], "2026-07-28");
        assert!(!set_client_caps(&mut json!([]), json!({})));
        assert!(!set_client_caps(&mut json!({"_meta": 1}), json!({})));
    }

    #[test]
    fn meta_progress_token() {
        assert_eq!(
            progress_token(&json!({"_meta": {"progressToken": "t1"}})),
            Some(&json!("t1"))
        );
        assert_eq!(progress_token(&json!({})), None);
    }

    #[test]
    fn result_type_defaults_to_complete() {
        assert_eq!(result_type(&json!({})), ResultType::Complete);
        assert_eq!(
            result_type(&json!({"resultType": "complete"})),
            ResultType::Complete
        );
        assert_eq!(
            result_type(&json!({"resultType": "input_required"})),
            ResultType::InputRequired
        );
        assert_eq!(
            result_type(&json!({"resultType": "later"})),
            ResultType::Other("later".into())
        );
        assert_eq!(
            result_type(&json!({"resultType": 3})),
            ResultType::Other("3".into())
        );
    }
}
