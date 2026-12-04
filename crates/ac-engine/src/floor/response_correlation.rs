//! `ResponseCorrelation` (plan §9.1, §10 #17): responses nobody is waiting for.
//!
//! The session fills `FrameCtx.correlated` from the IdMux. A response with no pending
//! entry is either unsolicited or a duplicate (the IdMux removes an entry once routed), so
//! it is dropped with a `High` finding and never reaches the other side.

use ac_proto::event::{AnswerVia, ClientAnswer, ServerResult};

use crate::{
    DenyStyle, FrameCtx, Hook, HookSet, Interceptor, Interest, Stage, Verdict, verdict::Deny,
};

/// The rule for dropped responses.
pub const RULE: &str = "unsolicited_response";

/// Drops responses that match no pending request.
#[derive(Clone, Copy, Debug, Default)]
pub struct ResponseCorrelation;

fn check(cx: &FrameCtx, what: &str) -> Verdict {
    if cx.correlated.is_some() {
        return Verdict::Allow;
    }
    Deny::new(
        ac_proto::errors::INVALID_REQUEST,
        RULE,
        format!("dropped {what}: no request with this id is pending"),
    )
    .style(DenyStyle::Drop)
    .into()
}

impl Interceptor for ResponseCorrelation {
    fn name(&self) -> &'static str {
        "response_correlation"
    }

    fn stage(&self) -> Stage {
        Stage::FloorPre
    }

    fn interest(&self) -> Interest {
        Interest::hooks(HookSet::of(&[Hook::ServerResult, Hook::ClientResponse]))
    }

    fn on_server_result(&self, cx: &mut FrameCtx, _ev: &ServerResult<'_>) -> Verdict {
        check(cx, "server response")
    }

    fn on_client_response(&self, cx: &mut FrameCtx, ev: &ClientAnswer<'_>) -> Verdict {
        // MRTR answers ride inside a host *request*; AskCorrelation checks those keys.
        match ev.via {
            AnswerVia::Legacy { .. } => check(cx, "host response"),
            AnswerVia::Mrtr { .. } => Verdict::Allow,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Instant};

    use ac_proto::{Direction, Method};

    use super::*;
    use crate::{
        Action, Outcome, PendingRequest, SessionView, Severity,
        floor::test_support::{ctx, frame, run_one},
    };

    fn pending() -> PendingRequest {
        PendingRequest {
            method: Method::ToolsList,
            name: None,
            args_digest: [0; 32],
            started_at: Instant::now(),
            synthetic: false,
            cursor: None,
        }
    }

    #[test]
    fn response_correlation_drops_unsolicited() {
        for (dir, text) in [
            (
                Direction::ServerToHost,
                r#"{"jsonrpc":"2.0","id":5,"result":{}}"#,
            ),
            (
                Direction::ServerToHost,
                r#"{"jsonrpc":"2.0","id":5,"error":{"code":-1,"message":"x"}}"#,
            ),
            (
                Direction::HostToServer,
                r#"{"jsonrpc":"2.0","id":"s9","result":{}}"#,
            ),
        ] {
            let (outcome, findings) = run_one(
                Arc::new(ResponseCorrelation),
                ctx(SessionView::new("s", "srv")),
                frame(dir, text),
            );
            assert!(matches!(outcome, Outcome::Drop), "{text}");
            assert_eq!(findings[0].rule.as_str(), RULE);
            assert_eq!(findings[0].severity, Severity::High);
            assert_eq!(findings[0].action, Action::Dropped);
        }
    }

    #[test]
    fn response_correlation_allows_correlated() {
        let mut cx = ctx(SessionView::new("s", "srv"));
        cx.correlated = Some(pending());
        let (outcome, findings) = run_one(
            Arc::new(ResponseCorrelation),
            cx,
            frame(
                Direction::ServerToHost,
                r#"{"jsonrpc":"2.0","id":5,"result":{}}"#,
            ),
        );
        assert!(matches!(outcome, Outcome::Forward(_)));
        assert!(findings.is_empty());
        // An MRTR retry carries answers inside a request, which is never "unsolicited".
        let retry = r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"ask","inputResponses":{"k":{}}}}"#;
        let (outcome, _) = run_one(
            Arc::new(ResponseCorrelation),
            ctx(SessionView::new("s", "srv")),
            frame(Direction::HostToServer, retry),
        );
        assert!(matches!(outcome, Outcome::Forward(_)));
    }
}
