//! `InflightGuard` (plan §9.1, §8.4): duplicate request ids and the in-flight cap.

use ac_proto::{AcCode, errors::INVALID_REQUEST, event::ClientRequest};

use crate::{FrameCtx, Hook, Interceptor, Interest, Stage, Verdict};

/// The default cap on host requests in flight per session.
pub const DEFAULT_MAX_INFLIGHT: usize = 256;

/// Rejects duplicate in-flight ids and requests over the cap.
#[derive(Clone, Copy, Debug)]
pub struct InflightGuard {
    max_inflight: usize,
}

impl InflightGuard {
    /// A guard with the given cap.
    pub fn new(max_inflight: usize) -> Self {
        Self { max_inflight }
    }
}

impl Default for InflightGuard {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_INFLIGHT)
    }
}

impl Interceptor for InflightGuard {
    fn name(&self) -> &'static str {
        "inflight_guard"
    }

    fn stage(&self) -> Stage {
        Stage::FloorPre
    }

    fn interest(&self) -> Interest {
        Interest::hooks(Hook::ClientRequest)
    }

    fn on_client_request(&self, cx: &mut FrameCtx, _ev: &ClientRequest<'_>) -> Verdict {
        if cx.session.duplicate_inflight_id {
            return Verdict::deny(
                INVALID_REQUEST,
                "duplicate_request_id",
                "duplicate request id",
            );
        }
        if cx.session.inflight >= self.max_inflight {
            return Verdict::deny(
                AcCode::FrameLimit,
                "inflight_cap",
                "too many requests in flight",
            );
        }
        Verdict::Allow
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ac_proto::Direction;

    use super::*;
    use crate::{
        Outcome, SessionView,
        floor::test_support::{ctx, frame, run_one},
    };

    const CALL: &str = r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"x"}}"#;

    #[test]
    fn inflight_guard_denies_duplicates() {
        let mut session = SessionView::new("s", "srv");
        session.duplicate_inflight_id = true;
        let (outcome, _) = run_one(
            Arc::new(InflightGuard::default()),
            ctx(session),
            frame(Direction::HostToServer, CALL),
        );
        let Outcome::Reply(reply) = outcome else {
            panic!()
        };
        assert_eq!(reply.value()["error"]["code"], -32600);
        assert_eq!(reply.value()["error"]["message"], "duplicate request id");
    }

    #[test]
    fn inflight_guard_denies_over_cap() {
        let mut session = SessionView::new("s", "srv");
        session.inflight = 2;
        let (outcome, _) = run_one(
            Arc::new(InflightGuard::new(2)),
            ctx(session.clone()),
            frame(Direction::HostToServer, CALL),
        );
        let Outcome::Reply(reply) = outcome else {
            panic!()
        };
        assert_eq!(reply.value()["error"]["code"], -32012);
        session.inflight = 1;
        let (outcome, _) = run_one(
            Arc::new(InflightGuard::new(2)),
            ctx(session),
            frame(Direction::HostToServer, CALL),
        );
        assert!(matches!(outcome, Outcome::Forward(_)));
    }
}
