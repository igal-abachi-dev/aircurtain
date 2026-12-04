//! JSON-RPC batches (plan §8.1). Only protocol version 2025-03-26 allowed them; in every
//! other version the floor rejects a batch with `-32600` (FrameGuard, E02-EN02-T01).

use bytes::Bytes;
use serde_json::Value;

use crate::{Frame, Kind, ProtocolVersion};

/// Why a batch couldn't be split.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum BatchError {
    /// `[]` is an invalid request in JSON-RPC 2.0.
    #[error("empty batch")]
    Empty,
    /// The frame isn't a batch.
    #[error("frame is not a batch")]
    NotBatch,
}

/// Splits a batch into one frame per element, in order, each with the batch's direction
/// and metadata. Elements were already strictly parsed with the batch, so each is
/// re-classified from its value (its raw bytes are its compact serialization).
pub fn split_batch(frame: &Frame) -> Result<Vec<Frame>, BatchError> {
    if frame.kind() != &Kind::Batch {
        return Err(BatchError::NotBatch);
    }
    let Value::Array(items) = frame.value() else {
        return Err(BatchError::NotBatch);
    };
    if items.is_empty() {
        return Err(BatchError::Empty);
    }
    Ok(items
        .iter()
        .map(|item| Frame::from_value(item.clone(), frame.dir(), frame.meta().clone()))
        .collect())
}

/// True only for 2025-03-26, the one version whose spec allowed batches.
pub fn batch_allowed(version: &ProtocolVersion) -> bool {
    *version == ProtocolVersion::V2025_03_26
}

/// Joins per-element responses into one batch response body.
pub fn join_responses(responses: Vec<Value>) -> Bytes {
    Bytes::from(serde_json::to_vec(&Value::Array(responses)).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Direction, FrameMeta, Limits, Method, RpcId, Transport};
    use serde_json::json;

    fn decode(text: &str) -> Frame {
        Frame::decode(
            Bytes::copy_from_slice(text.as_bytes()),
            Direction::HostToServer,
            FrameMeta::new(5, Transport::Http),
            &Limits::default(),
        )
        .unwrap()
    }

    #[test]
    fn batch_split_preserves_order() {
        let batch = decode(
            r#"[{"jsonrpc":"2.0","id":1,"method":"tools/list"},{"jsonrpc":"2.0","method":"notifications/initialized"},{"jsonrpc":"2.0","id":"b","method":"ping"},7]"#,
        );
        let frames = split_batch(&batch).unwrap();
        assert_eq!(frames.len(), 4);
        assert_eq!(frames[0].id(), Some(&RpcId::Num(1)));
        assert_eq!(frames[0].method(), Some(&Method::ToolsList));
        assert_eq!(frames[1].kind(), &Kind::Notification);
        assert_eq!(frames[2].id(), Some(&RpcId::from("b")));
        assert!(matches!(frames[3].kind(), Kind::Invalid(_)));
        for frame in &frames {
            assert_eq!(frame.dir(), Direction::HostToServer);
            assert_eq!(frame.meta().seq, 5);
        }
    }

    #[test]
    fn batch_empty_is_error() {
        assert_eq!(split_batch(&decode("[]")).unwrap_err(), BatchError::Empty);
        assert_eq!(
            split_batch(&decode(r#"{"jsonrpc":"2.0","method":"x"}"#)).unwrap_err(),
            BatchError::NotBatch
        );
    }

    #[test]
    fn batch_allowed_only_2025_03_26() {
        assert!(batch_allowed(&ProtocolVersion::V2025_03_26));
        for version in [
            ProtocolVersion::V2024_11_05,
            ProtocolVersion::V2025_06_18,
            ProtocolVersion::V2025_11_25,
            ProtocolVersion::V2026_07_28,
            ProtocolVersion::parse("2025-03-27"),
        ] {
            assert!(!batch_allowed(&version), "{version}");
        }
    }

    #[test]
    fn batch_join_responses() {
        let body = join_responses(vec![json!({"id": 1}), json!({"id": 2})]);
        assert_eq!(&body[..], br#"[{"id":1},{"id":2}]"#);
    }
}
