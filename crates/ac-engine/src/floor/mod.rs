//! Sublayer 1: the floor (plan §9.1). Floor interceptors run in `FloorPre` and
//! `FloorPost`, are never relaxed by policy, and are never converted by monitor mode.

pub mod ask_correlation;
pub mod call_target;
pub mod catalog_commit;
pub mod config;
pub mod egress;
pub mod frame_guard;
pub mod header_guard;
pub mod inflight_guard;
pub mod list_changed;
pub mod lock_verifier;
pub mod response_correlation;
pub mod unicode_guard;
pub mod xmcp_filter;

pub use ask_correlation::{AskCorrelation, AskLedger, AskRecorder};
pub use call_target::CallTargetGuard;
pub use catalog_commit::CatalogCommit;
pub use config::{FloorConfig, FloorConfigError};
pub use egress::{EgressGuard, EgressPolicy, PathRule, Resolve, Resolver, SystemResolver};
pub use frame_guard::FrameGuard;
pub use header_guard::HeaderGuard;
pub use inflight_guard::InflightGuard;
pub use list_changed::ListChangedWatcher;
pub use lock_verifier::{LockEvents, LockVerifier, NoLockEvents, OnMismatch, StoreLockEvents};
pub use response_correlation::ResponseCorrelation;
pub use unicode_guard::{ConfusableRegistry, UnicodeGuard};
pub use xmcp_filter::XMcpHeaderFilter;

use std::sync::Arc;

use crate::Interceptor;

/// Every floor interceptor, in registration order. Policy, callouts and the UI broker
/// are added after these by the wiring.
pub fn standard() -> Vec<Arc<dyn Interceptor>> {
    standard_with(Arc::new(LockVerifier::default()), EgressPolicy::default())
}

/// [`standard`] with a configured lock verifier (store events, `block_all`) and egress
/// allowlist.
pub fn standard_with(lock: Arc<LockVerifier>, egress: EgressPolicy) -> Vec<Arc<dyn Interceptor>> {
    standard_from(Some(lock), egress, inflight_guard::DEFAULT_MAX_INFLIGHT)
}

/// The floor in order: without a lock verifier only under `--unsafe-ignore-lock`
/// ([`config::FloorConfig::interceptors`]).
pub fn standard_from(
    lock: Option<Arc<LockVerifier>>,
    egress: EgressPolicy,
    max_inflight: usize,
) -> Vec<Arc<dyn Interceptor>> {
    let asks = AskLedger::new();
    let mut floor: Vec<Arc<dyn Interceptor>> = vec![
        Arc::new(FrameGuard),
        Arc::new(InflightGuard::new(max_inflight)),
        Arc::new(ResponseCorrelation),
        Arc::new(AskCorrelation::new(asks.clone())),
        Arc::new(XMcpHeaderFilter),
        Arc::new(HeaderGuard),
        Arc::new(UnicodeGuard::default()),
    ];
    if let Some(lock) = lock {
        floor.push(lock);
    }
    floor.extend([
        Arc::new(ListChangedWatcher) as Arc<dyn Interceptor>,
        Arc::new(CallTargetGuard),
        Arc::new(EgressGuard::new(egress)),
        Arc::new(CatalogCommit),
        Arc::new(AskRecorder::new(asks)),
    ]);
    floor
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::sync::Arc;

    use ac_proto::{Direction, Frame, FrameMeta, Limits, NoCorrelation, Transport};
    use bytes::Bytes;

    use crate::{
        FrameCtx, Interceptor, Outcome, Pipeline, SessionView, Step, VecSink,
        catalog::CatalogHandle,
    };

    pub fn frame(dir: Direction, text: &str) -> Frame {
        Frame::decode(
            Bytes::copy_from_slice(text.as_bytes()),
            dir,
            FrameMeta::new(1, Transport::Stdio),
            &Limits::default(),
        )
        .unwrap()
    }

    pub fn ctx(session: SessionView) -> FrameCtx {
        FrameCtx::new(Arc::new(session), CatalogHandle::default())
    }

    /// Runs one interceptor alone; returns the outcome and the traced findings.
    pub fn run_one(
        ic: Arc<dyn Interceptor>,
        cx: FrameCtx,
        frame: Frame,
    ) -> (Outcome, Vec<crate::Finding>) {
        let sink = Arc::new(VecSink::new());
        let pipeline = Pipeline::builder().add(ic).sink(sink.clone()).build();
        let Step::Done(outcome) = pipeline.run(cx, frame, &NoCorrelation) else {
            panic!("a floor guard never holds")
        };
        let findings = sink.events().pop().map(|e| e.findings).unwrap_or_default();
        (outcome, findings)
    }
}
