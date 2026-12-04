//! Cancellation across transport bindings (plan §8.5 rows 1–2, §7.3 "Bridge").
//!
//! The two eras cancel differently over HTTP: the modern era cancels by closing the
//! request's response stream (no notification on the wire), the legacy era by POSTing
//! `notifications/cancelled` (closing a stream is *not* a cancellation). A bridge
//! translates between the bindings in both directions.

use ac_proto::{Era, RpcId};
use serde_json::{Value, json};

/// What to do upstream (HTTP) with a host `notifications/cancelled`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpstreamCancel {
    /// Modern: abort the request's task, dropping its response stream; send nothing.
    AbortStream,
    /// Legacy: POST the notification; the stream stays open.
    PostNotification,
}

/// The upstream action for a host cancel when the upstream is HTTP.
pub fn upstream_cancel(era: &Era) -> UpstreamCancel {
    match era {
        Era::Modern(_) => UpstreamCancel::AbortStream,
        _ => UpstreamCancel::PostNotification,
    }
}

/// The frame for a stdio upstream when an HTTP downstream closes the response stream of
/// request `id`: modern → `notifications/cancelled { requestId }`; legacy → nothing.
pub fn stream_closed(era: &Era, id: &RpcId) -> Option<Value> {
    matches!(era, Era::Modern(_)).then(|| {
        json!({
            "jsonrpc": "2.0",
            "method": "notifications/cancelled",
            "params": {"requestId": id.to_value(), "reason": "the client closed the response stream"},
        })
    })
}
