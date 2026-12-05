//! The interception pipeline and policy engine.
#![forbid(unsafe_code)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unreachable
)]
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing,
        clippy::unreachable
    )
)]

pub mod approvals;
pub mod callouts;
pub mod catalog;
pub mod ctx;
pub mod finding;
pub mod floor;
pub mod fsutil;
pub mod interceptor;
pub mod lock;
pub mod netclass;
pub mod pathnorm;
pub mod pipeline;
pub mod policy;
pub mod secrets;
pub mod telemetry;
pub mod unicode;
pub mod verdict;

pub use ctx::{FrameCtx, Origin, PendingRequest, SessionView, TagSet, args_digest};
pub use finding::{Action, Finding, Layer, RuleId, Severity};
pub use interceptor::{Hook, HookSet, Interceptor, Interest, MethodFilter, Stage};
pub use pipeline::{ExplainStep, Outcome, Parked, Pipeline, PipelineBuilder, Step};
pub use policy::{CompiledPolicy, PolicyMode};
pub use telemetry::{
    FrameStatus, NullSink, NullStore, SessionRow, StoreControl, StoreRecord, TeeSink,
    TelemetrySink, TraceEvent, VecSink, VecStore,
};
pub use verdict::{Deny, DenyStyle, Hold, HoldId, HoldReason, Resolution, Verdict};
