//! `FrameGuard` (plan §9.1, §8.1, §8.8): invalid envelopes and batches.
//!
//! Strict-parse failures (duplicate keys, bad UTF-8, too deep, too large) never reach the
//! pipeline: the links answer them with `-32700` themselves (E03-EN02), because there is no
//! parsed frame to run. This guard handles frames that parsed but aren't valid JSON-RPC,
//! and batches outside protocol version 2025-03-26.

use ac_proto::{Frame, Kind, batch::batch_allowed, errors::INVALID_REQUEST};

use crate::{DenyStyle, FrameCtx, Hook, Interceptor, Interest, Stage, Verdict, verdict::Deny};

/// Rejects invalid frames and disallowed batches.
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameGuard;

/// The rule for invalid envelopes.
pub const RULE_INVALID: &str = "frame_invalid";
/// The rule for rejected batches.
pub const RULE_BATCH: &str = "batch_unsupported";

impl Interceptor for FrameGuard {
    fn name(&self) -> &'static str {
        "frame_guard"
    }

    fn stage(&self) -> Stage {
        Stage::FloorPre
    }

    fn interest(&self) -> Interest {
        Interest::hooks(Hook::Frame)
    }

    fn on_frame(&self, cx: &mut FrameCtx, frame: &Frame) -> Verdict {
        match frame.kind() {
            Kind::Invalid(reason) => {
                let deny = Deny::new(
                    INVALID_REQUEST,
                    RULE_INVALID,
                    format!("invalid JSON-RPC message: {reason:?}"),
                );
                // With a usable id the sender gets an error reply; without one there is
                // nobody to answer, so the frame is dropped (with a High finding).
                let style = if frame.id().is_some() {
                    DenyStyle::RpcError
                } else {
                    DenyStyle::Drop
                };
                deny.style(style).into()
            }
            Kind::Batch => {
                let allowed = cx.session.era.version().is_some_and(batch_allowed);
                if allowed {
                    Verdict::Allow
                } else {
                    Verdict::deny(
                        INVALID_REQUEST,
                        RULE_BATCH,
                        "batches are not supported in this protocol version",
                    )
                }
            }
            _ => Verdict::Allow,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ac_proto::{Direction, Era, ProtocolVersion};

    use super::*;
    use crate::{
        Action, Outcome, SessionView, Severity,
        floor::test_support::{ctx, frame, run_one},
    };

    #[test]
    fn frame_guard_invalid_shapes() {
        // (frame, expected: Some(id) → error reply with that id; None → drop)
        let cases: &[(&str, Option<serde_json::Value>)] = &[
            (r#"{"id":1,"method":"ping"}"#, Some(1.into())),
            (
                r#"{"jsonrpc":"1.0","id":"a","method":"ping"}"#,
                Some("a".into()),
            ),
            (
                r#"{"jsonrpc":"2.0","id":2,"result":{},"error":{"code":1,"message":"x"}}"#,
                Some(2.into()),
            ),
            (r#"{"jsonrpc":"2.0","id":1.5,"method":"ping"}"#, None),
            (r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#, None),
            (r#"{"jsonrpc":"2.0","id":3,"method":7}"#, Some(3.into())),
            (r#"{"jsonrpc":"2.0","result":{}}"#, None),
            ("42", None),
        ];
        for (text, expected) in cases {
            let (outcome, findings) = run_one(
                Arc::new(FrameGuard),
                ctx(SessionView::new("s", "srv")),
                frame(Direction::HostToServer, text),
            );
            match (expected, outcome) {
                (Some(id), Outcome::Reply(reply)) => {
                    assert_eq!(&reply.value()["id"], id, "{text}");
                    assert_eq!(reply.value()["error"]["code"], -32600, "{text}");
                    assert_eq!(reply.dir(), Direction::ServerToHost);
                }
                (None, Outcome::Drop) => {
                    let finding = &findings[0];
                    assert_eq!(finding.rule.as_str(), RULE_INVALID, "{text}");
                    assert_eq!(finding.severity, Severity::High);
                    assert_eq!(finding.action, Action::Dropped);
                }
                (expected, outcome) => panic!("{text}: expected {expected:?}, got {outcome:?}"),
            }
        }
        // Valid frames pass untouched.
        let (outcome, findings) = run_one(
            Arc::new(FrameGuard),
            ctx(SessionView::new("s", "srv")),
            frame(
                Direction::HostToServer,
                r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
            ),
        );
        assert!(matches!(outcome, Outcome::Forward(f) if !f.is_dirty()));
        assert!(findings.is_empty());
    }

    #[test]
    fn frame_guard_rejects_batch_outside_2025_03_26() {
        let batch = r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#;
        for era in [
            Era::Unknown,
            Era::Legacy(ProtocolVersion::V2025_06_18),
            Era::Legacy(ProtocolVersion::V2025_11_25),
            Era::Modern(ProtocolVersion::V2026_07_28),
        ] {
            let mut session = SessionView::new("s", "srv");
            session.era = era.clone();
            let (outcome, _) = run_one(
                Arc::new(FrameGuard),
                ctx(session),
                frame(Direction::HostToServer, batch),
            );
            let Outcome::Reply(reply) = outcome else {
                panic!("{era:?}: batch must be rejected")
            };
            assert_eq!(reply.value()["id"], serde_json::Value::Null);
            assert_eq!(reply.value()["error"]["code"], -32600);
            assert_eq!(
                reply.value()["error"]["message"],
                "batches are not supported in this protocol version"
            );
        }
        let mut session = SessionView::new("s", "srv");
        session.era = Era::Legacy(ProtocolVersion::V2025_03_26);
        let (outcome, _) = run_one(
            Arc::new(FrameGuard),
            ctx(session),
            frame(Direction::HostToServer, batch),
        );
        assert!(matches!(outcome, Outcome::Forward(_)));
    }
}
