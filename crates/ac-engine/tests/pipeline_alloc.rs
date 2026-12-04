//! E02-EN01: a frame no interceptor is interested in passes the pipeline without
//! allocating beyond the trace event. dhat's global allocator counts heap blocks (it needs
//! no `unsafe` here, so `unsafe_code = forbid` holds); this file is its own test binary,
//! so the allocator only affects it.

use std::sync::Arc;

use ac_engine::{
    FrameCtx, Hook, HookSet, Interceptor, Interest, NullSink, Pipeline, SessionView, Stage, Step,
    Verdict, catalog::CatalogHandle,
};
use ac_proto::{
    Direction, Frame, FrameMeta, Limits, Method, NoCorrelation, Transport, event::ClientRequest,
};
use bytes::Bytes;

#[global_allocator]
static ALLOC: dhat::Alloc = dhat::Alloc;

/// Interested in `tools/call` only; never called for anything else.
struct ToolsOnly(&'static str);

impl Interceptor for ToolsOnly {
    fn name(&self) -> &'static str {
        self.0
    }
    fn stage(&self) -> Stage {
        Stage::Policy
    }
    fn interest(&self) -> Interest {
        Interest::hooks(HookSet::of(&[Hook::ClientRequest])).methods([Method::ToolsCall])
    }
    fn on_client_request(&self, _cx: &mut FrameCtx, _ev: &ClientRequest<'_>) -> Verdict {
        Verdict::Allow
    }
}

fn frame(text: &str) -> Frame {
    Frame::decode(
        Bytes::copy_from_slice(text.as_bytes()),
        Direction::HostToServer,
        FrameMeta::new(7, Transport::Stdio),
        &Limits::default(),
    )
    .unwrap()
}

fn ctx() -> FrameCtx {
    FrameCtx::new(
        Arc::new(SessionView::new("s1", "srv")),
        CatalogHandle::default(),
    )
}

/// Heap blocks allocated by one `run` of an uninterested `ping` frame (inputs are built
/// before counting; the outcome is dropped after).
fn blocks_for(pipeline: &Pipeline) -> u64 {
    let (cx, input) = (ctx(), frame(r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#));
    let before = dhat::HeapStats::get().total_blocks;
    let step = pipeline.run(cx, input, &NoCorrelation);
    let after = dhat::HeapStats::get().total_blocks;
    assert!(matches!(step, Step::Done(_)));
    drop(step);
    after - before
}

#[test]
fn uninterested_frame_allocates_only_the_trace_event() {
    let _profiler = dhat::Profiler::builder().testing().build();
    let empty = Pipeline::builder().sink(Arc::new(NullSink)).build();
    let names = [
        "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p",
    ];
    let mut builder = Pipeline::builder().sink(Arc::new(NullSink));
    for name in names {
        builder = builder.add(Arc::new(ToolsOnly(name)));
    }
    let busy = builder.build();
    // Warm up lazily initialized state.
    blocks_for(&empty);
    blocks_for(&busy);

    let baseline = blocks_for(&empty);
    let with_sixteen = blocks_for(&busy);
    eprintln!(
        "ping through the pipeline: empty {baseline} blocks, 16 uninterested interceptors {with_sixteen} blocks"
    );
    assert_eq!(
        with_sixteen, baseline,
        "16 uninterested interceptors add no allocation (empty pipeline: {baseline} blocks, i.e. the trace event)"
    );
    // And a frame they *are* interested in still reaches them (the test isn't vacuous).
    let (cx, call) = (
        ctx(),
        frame(r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"q"}}"#),
    );
    assert!(matches!(busy.run(cx, call, &NoCorrelation), Step::Done(_)));
}
