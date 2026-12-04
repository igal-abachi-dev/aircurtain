//! JSON-RPC ids, frame directions and frame kinds.

use std::{fmt, sync::Arc};

use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{self, Unexpected, Visitor},
};
use serde_json::Value;

/// A JSON-RPC request id. MCP forbids `null` ids, so only integers and strings exist.
///
/// The variant is preserved on the wire: `1` stays `1` and `"1"` stays `"1"`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RpcId {
    /// An integer id that fits in `i64`.
    Num(i64),
    /// A string id.
    Str(Arc<str>),
}

impl RpcId {
    /// Reads an id from a JSON value: an integer that fits in `i64`, or a string.
    /// Returns `None` for `null`, floats, bools, arrays, objects and out-of-range integers.
    pub fn from_value(value: &Value) -> Option<Self> {
        match value {
            Value::Number(number) => number.as_i64().map(Self::Num),
            Value::String(text) => Some(Self::Str(Arc::from(text.as_str()))),
            _ => None,
        }
    }

    /// The id as a JSON value of the same type.
    pub fn to_value(&self) -> Value {
        match self {
            Self::Num(number) => Value::from(*number),
            Self::Str(text) => Value::String(text.to_string()),
        }
    }
}

impl From<i64> for RpcId {
    fn from(value: i64) -> Self {
        Self::Num(value)
    }
}

impl From<&str> for RpcId {
    fn from(value: &str) -> Self {
        Self::Str(Arc::from(value))
    }
}

impl fmt::Display for RpcId {
    /// Integers print bare; strings print JSON-quoted (`"abc"`), so the two never collide.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Num(number) => write!(f, "{number}"),
            Self::Str(text) => {
                let quoted = serde_json::to_string(&**text).map_err(|_| fmt::Error)?;
                f.write_str(&quoted)
            }
        }
    }
}

impl Serialize for RpcId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Num(number) => serializer.serialize_i64(*number),
            Self::Str(text) => serializer.serialize_str(text),
        }
    }
}

impl<'de> Deserialize<'de> for RpcId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(RpcIdVisitor)
    }
}

struct RpcIdVisitor;

impl<'de> Visitor<'de> for RpcIdVisitor {
    type Value = RpcId;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON-RPC id: an integer that fits in i64, or a string (MCP forbids null)")
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<RpcId, E> {
        Ok(RpcId::Num(value))
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<RpcId, E> {
        i64::try_from(value)
            .map(RpcId::Num)
            .map_err(|_| E::invalid_value(Unexpected::Unsigned(value), &self))
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<RpcId, E> {
        Err(E::invalid_type(Unexpected::Float(value), &self))
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<RpcId, E> {
        Ok(RpcId::Str(Arc::from(value)))
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<RpcId, E> {
        Err(E::invalid_type(Unexpected::Bool(value), &self))
    }

    fn visit_unit<E: de::Error>(self) -> Result<RpcId, E> {
        Err(E::invalid_type(Unexpected::Unit, &self))
    }

    fn visit_none<E: de::Error>(self) -> Result<RpcId, E> {
        Err(E::invalid_type(Unexpected::Option, &self))
    }
}

/// Which way a frame travels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// From the MCP host (client) to the upstream server.
    HostToServer,
    /// From the upstream server to the MCP host.
    ServerToHost,
}

impl Direction {
    /// The opposite direction (where a reply to this frame goes).
    pub fn reverse(self) -> Self {
        match self {
            Self::HostToServer => Self::ServerToHost,
            Self::ServerToHost => Self::HostToServer,
        }
    }
}

/// Why a frame isn't a valid JSON-RPC 2.0 message.
///
/// This extends plan §7.1's sketch: keeping the reason (and, for a bad id, the raw id)
/// lets the floor still answer `-32600` addressed to the sender where possible.
#[derive(Clone, Debug, PartialEq)]
pub enum InvalidReason {
    /// `jsonrpc` is missing or isn't `"2.0"`.
    BadVersion,
    /// Both `result` and `error` are present.
    ResultAndError,
    /// `id` is present but isn't an integer or a string; the raw value is kept.
    BadId(Value),
    /// Any other shape: not an object, a non-string `method`, a response without an id…
    Shape,
}

/// What a frame is, decided once at decode time.
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// Has `method` and a valid `id`.
    Request,
    /// Has `method` and no `id`.
    Notification,
    /// Has `result` and a valid `id`.
    Response,
    /// Has `error`; the id may be `null`.
    ErrorResponse,
    /// A top-level JSON array (only 2025-03-26 allowed batches).
    Batch,
    /// Not a valid JSON-RPC 2.0 message.
    Invalid(InvalidReason),
}

impl Kind {
    /// `Response` or `ErrorResponse`.
    pub fn is_response(&self) -> bool {
        matches!(self, Self::Response | Self::ErrorResponse)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rpc_id_accepts_int_and_string() {
        assert_eq!(serde_json::from_str::<RpcId>("7").unwrap(), RpcId::Num(7));
        assert_eq!(serde_json::from_str::<RpcId>("-3").unwrap(), RpcId::Num(-3));
        assert_eq!(
            serde_json::from_str::<RpcId>(&i64::MAX.to_string()).unwrap(),
            RpcId::Num(i64::MAX)
        );
        assert_eq!(
            serde_json::from_str::<RpcId>(r#""abc""#).unwrap(),
            RpcId::from("abc")
        );
        assert_eq!(RpcId::from_value(&json!("x")), Some(RpcId::from("x")));
        assert_eq!(RpcId::from_value(&json!(5)), Some(RpcId::Num(5)));
    }

    #[test]
    fn rpc_id_rejects_null_float_bool() {
        for bad in [
            "null",
            "1.5",
            "1.0",
            "true",
            "[1]",
            r#"{"a":1}"#,
            "18446744073709551615",
        ] {
            let error = serde_json::from_str::<RpcId>(bad).expect_err(bad);
            assert!(
                error
                    .to_string()
                    .contains("integer that fits in i64, or a string"),
                "{bad}: {error}"
            );
        }
        for bad in [
            json!(null),
            json!(1.5),
            json!(true),
            json!([]),
            json!({}),
            json!(u64::MAX),
        ] {
            assert_eq!(RpcId::from_value(&bad), None, "{bad}");
        }
    }

    #[test]
    fn rpc_id_roundtrip_preserves_type() {
        for text in ["1", r#""1""#, "-9", r#""ac~0000beef~1""#] {
            let id: RpcId = serde_json::from_str(text).unwrap();
            assert_eq!(serde_json::to_string(&id).unwrap(), text);
            assert_eq!(serde_json::to_value(&id).unwrap(), id.to_value());
        }
        assert_ne!(RpcId::Num(1), RpcId::from("1"));
    }

    #[test]
    fn rpc_id_display_quotes_strings() {
        assert_eq!(RpcId::Num(1).to_string(), "1");
        assert_eq!(RpcId::from("1").to_string(), r#""1""#);
        assert_eq!(RpcId::from("a\"b").to_string(), r#""a\"b""#);
    }

    #[test]
    fn direction_reverses() {
        assert_eq!(Direction::HostToServer.reverse(), Direction::ServerToHost);
        assert_eq!(Direction::ServerToHost.reverse(), Direction::HostToServer);
    }

    #[test]
    fn limits_defaults() {
        let limits = crate::Limits::default();
        assert_eq!(limits.max_frame_bytes, 16 * 1024 * 1024);
        assert_eq!(limits.max_depth, 128);
    }
}
