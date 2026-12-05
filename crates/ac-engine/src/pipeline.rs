//! The pipeline: runs interceptors stage by stage and combines their verdicts
//! (plan §4.4 rules 1–7).
//!
//! [`Pipeline::run`] is synchronous. A held frame comes back as [`Step::Parked`], and the
//! session awaits [`Parked::resume`] on its own task, so other frames keep flowing. This
//! refines plan §7.2's `async fn run`.
//!
//! Further refinements, documented here:
//! - Hooks run interceptor-major: each interceptor sees the frame hook and then every
//!   event before the next interceptor runs. After a `Mutate`, the events are
//!   re-normalized and the same interceptor continues with the next event.
//! - A resolved hold is applied as if the holding interceptor had returned it, and the
//!   run continues right after that hook call.
//! - A `Hold` on anything but a request (rule 4) applies its `on_timeout` verdict at once
//!   and records an `Internal` finding.
//! - A `Respond` on anything but a request is ignored, with an `Internal` finding.
//! - Every non-`Allow` verdict leaves a finding (rule 7). If the interceptor already
//!   recorded one for the same rule during that call, that one is reused, and its id is
//!   echoed in `error.data.aircurtain.finding`.
//! - A deny on a response, in either direction, forwards an error response with the
//!   same id, so the waiting side is never left hanging.

use std::{
    collections::HashMap,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use ac_proto::{
    Direction, Frame, Kind, Method, RpcId,
    errors::{INTERNAL_ERROR, ac_data, error_response, result_response, tool_error_result},
    event::{Correlation, Event, normalize},
};
use bytes::Bytes;
use serde::Serialize;
use serde_json::Value;
use smallvec::SmallVec;
use ulid::Ulid;

use crate::{
    ctx::FrameCtx,
    finding::{Action, Finding, Layer, RuleId, Severity},
    interceptor::{Hook, Interceptor, Interest, MethodFilter, Stage, dispatch},
    policy::PolicyMode,
    telemetry::{FrameStatus, NullSink, TelemetrySink, TraceEvent},
    verdict::{Deny, DenyStyle, Hold, Verdict},
};

/// Builds a [`Pipeline`].
#[derive(Default)]
pub struct PipelineBuilder {
    interceptors: Vec<Arc<dyn Interceptor>>,
    sink: Option<Arc<dyn TelemetrySink>>,
    budget: Option<Duration>,
}

/// The default synchronous evaluation budget per frame (E09-EN02-T08): 5 ms in release
/// builds. Unoptimized builds run interceptors many times slower, so they get 50 ms to
/// keep the finding meaningful there (it is informational and never denies).
pub const DEFAULT_FRAME_BUDGET: Duration = if cfg!(debug_assertions) {
    Duration::from_millis(50)
} else {
    Duration::from_millis(5)
};

/// The rule of the over-budget finding.
pub const RULE_BUDGET: &str = "perf_budget_exceeded";

impl PipelineBuilder {
    /// An empty builder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers an interceptor. Within a stage, registration order is execution order.
    #[must_use]
    #[allow(
        clippy::should_implement_trait,
        reason = "`add` is the builder name plan §7.2 specifies"
    )]
    pub fn add(mut self, interceptor: Arc<dyn Interceptor>) -> Self {
        self.interceptors.push(interceptor);
        self
    }

    /// Sets the telemetry sink (default: [`NullSink`]).
    #[must_use]
    pub fn sink(mut self, sink: Arc<dyn TelemetrySink>) -> Self {
        self.sink = Some(sink);
        self
    }

    /// Sets the per-frame evaluation budget (default [`DEFAULT_FRAME_BUDGET`]). Frames
    /// over it get a `Medium` `perf_budget_exceeded` finding; nothing is denied.
    #[must_use]
    pub fn budget(mut self, budget: Duration) -> Self {
        self.budget = Some(budget);
        self
    }

    /// Groups interceptors by stage and precomputes the interest index.
    pub fn build(self) -> Pipeline {
        let mut stages: [Vec<Entry>; 4] = Default::default();
        for interceptor in self.interceptors {
            let interest = interceptor.interest();
            if let Some(stage) = stages.get_mut(interceptor.stage().index()) {
                stage.push(Entry {
                    interceptor,
                    interest,
                });
            }
        }
        let index = [
            InterestIndex::build(&stages[0]),
            InterestIndex::build(&stages[1]),
            InterestIndex::build(&stages[2]),
            InterestIndex::build(&stages[3]),
        ];
        Pipeline {
            stages,
            index,
            sink: self.sink.unwrap_or_else(|| Arc::new(NullSink)),
            budget: self.budget.unwrap_or(DEFAULT_FRAME_BUDGET),
        }
    }
}

struct Entry {
    interceptor: Arc<dyn Interceptor>,
    interest: Interest,
}

type Positions = SmallVec<[usize; 8]>;

/// `(hook, method) → interceptors` for one stage, plus a wildcard list per hook for
/// `MethodFilter::Any` (plan §4.4 "Interest index").
#[derive(Default)]
struct InterestIndex {
    by_method: HashMap<(Hook, Method), Positions>,
    wildcard: HashMap<Hook, Positions>,
}

impl InterestIndex {
    fn build(entries: &[Entry]) -> Self {
        let mut index = Self::default();
        for (position, entry) in entries.iter().enumerate() {
            for hook in entry.interest.hooks.iter() {
                match &entry.interest.methods {
                    MethodFilter::Any => index.wildcard.entry(hook).or_default().push(position),
                    MethodFilter::Only(methods) => {
                        for method in methods {
                            index
                                .by_method
                                .entry((hook, method.clone()))
                                .or_default()
                                .push(position);
                        }
                    }
                }
            }
        }
        index
    }

    fn lookup(&self, hook: Hook, method: Option<&Method>, out: &mut Positions) {
        if let Some(any) = self.wildcard.get(&hook) {
            out.extend_from_slice(any);
        }
        if let Some(method) = method
            && let Some(only) = self.by_method.get(&(hook, method.clone()))
        {
            out.extend_from_slice(only);
        }
    }
}

/// The filtering engine.
pub struct Pipeline {
    stages: [Vec<Entry>; 4],
    index: [InterestIndex; 4],
    sink: Arc<dyn TelemetrySink>,
    budget: Duration,
}

/// The result of [`Pipeline::run`].
#[derive(Debug)]
#[allow(
    clippy::large_enum_variant,
    reason = "Done is the per-frame fast path; boxing it would allocate on every frame"
)]
pub enum Step {
    /// Finished.
    Done(Outcome),
    /// Held; await [`Parked::resume`]. Boxed: a parked run owns its whole context.
    Parked(Box<Parked>),
}

/// What to do with the frame.
#[derive(Debug)]
pub enum Outcome {
    /// Send this frame on to its destination.
    Forward(Frame),
    /// Send this frame back to the sender instead.
    Reply(Frame),
    /// Send nothing.
    Drop,
}

/// A held frame with everything needed to finish it later. `Send + 'static`.
#[derive(Debug)]
pub struct Parked {
    run: Run,
    cursor: Cursor,
    hold: Hold,
}

impl Parked {
    /// The hold, for the approval UI.
    pub fn hold(&self) -> &Hold {
        &self.hold
    }

    /// The frame's context.
    pub fn ctx(&self) -> &FrameCtx {
        &self.run.cx
    }

    /// Waits for the hold (or its timeout), applies the verdict as if the holding
    /// interceptor had returned it, and finishes the run. Emits the frame's trace event.
    pub async fn resume(self, pipeline: Arc<Pipeline>) -> Outcome {
        let Self {
            mut run,
            mut cursor,
            mut hold,
        } = self;
        loop {
            let name = pipeline.interceptor_name(cursor);
            let before = run.cx.findings.len();
            let verdict = match tokio::time::timeout(hold.timeout, hold.rx).await {
                Ok(Ok(resolution)) => {
                    run.cx.findings.extend(resolution.findings);
                    if let Some(body) = resolution.restart {
                        // Edit-and-approve: the edited request goes through everything
                        // again, from the first floor check.
                        run.frame = run.frame.with_body(body);
                        run.cx.hold_approved = true;
                        run.cx.add(Finding::new(
                            cursor.stage.layer(),
                            name,
                            Severity::Info,
                            Action::Mutated,
                            "approved with edited arguments; re-checking the edited request",
                        ));
                        match pipeline.drive(&mut run, Cursor::start()) {
                            Flow::Done(stop) => return pipeline.finish(run, stop),
                            Flow::Park(next, at) => {
                                hold = next;
                                cursor = at.prev_step();
                                continue;
                            }
                        }
                    }
                    resolution.verdict
                }
                Ok(Err(_)) => {
                    run.cx.add(Finding::new(
                        Layer::Internal,
                        RuleId::INTERNAL,
                        Severity::High,
                        Action::Held,
                        format!("hold by {name} was abandoned; applying its timeout verdict"),
                    ));
                    *hold.on_timeout
                }
                Err(_) => {
                    run.cx.add(Finding::new(
                        cursor.stage.layer(),
                        name,
                        Severity::Info,
                        Action::Held,
                        format!("hold by {name} timed out after {:?}", hold.timeout),
                    ));
                    *hold.on_timeout
                }
            };
            let flow = match pipeline.apply(&mut run, cursor.stage, name, verdict, before, false) {
                Applied::Continue => pipeline.drive(&mut run, cursor.next_step()),
                Applied::Stop(stop) => Flow::Done(stop),
                Applied::Park(next) => Flow::Park(next, cursor.next_step()),
            };
            match flow {
                Flow::Done(stop) => return pipeline.finish(run, stop),
                Flow::Park(next, at) => {
                    hold = next;
                    // `at` is the step after the hook; the hold belongs to the hook before it.
                    cursor = at.prev_step();
                }
            }
        }
    }
}

/// Where the run is: a stage, an interceptor position in it, and a step (0 is the frame
/// hook, `k + 1` is event `k`).
#[derive(Clone, Copy, Debug)]
struct Cursor {
    stage: Stage,
    position: usize,
    step: usize,
}

impl Cursor {
    fn start() -> Self {
        Self {
            stage: Stage::FloorPre,
            position: 0,
            step: 0,
        }
    }

    fn next_step(self) -> Self {
        Self {
            step: self.step.saturating_add(1),
            ..self
        }
    }

    fn prev_step(self) -> Self {
        Self {
            step: self.step.saturating_sub(1),
            ..self
        }
    }
}

/// The ingress facts, kept for the trace event.
#[derive(Debug)]
struct Ingress {
    raw: Bytes,
    dir: Direction,
    kind: Kind,
    method: Option<Method>,
    id: Option<RpcId>,
    seq: u64,
}

/// Correlation answers for the frame's id, captured at the start so a parked run can
/// re-normalize without borrowing the session.
#[derive(Debug, Default)]
struct CorrSnapshot {
    id: Option<RpcId>,
    method: Option<Method>,
    server_ask: bool,
}

impl CorrSnapshot {
    /// For responses the method falls back to `cx.correlated`, so interests on list
    /// methods match even when the caller passes no correlation.
    fn capture(frame: &Frame, corr: &dyn Correlation, cx: &FrameCtx) -> Self {
        let id = frame.id().cloned();
        let fallback = || {
            frame
                .kind()
                .is_response()
                .then(|| cx.correlated.as_ref().map(|p| p.method.clone()))
                .flatten()
        };
        Self {
            method: id
                .as_ref()
                .and_then(|id| corr.request_method(id))
                .or_else(fallback),
            server_ask: id.as_ref().is_some_and(|id| corr.is_server_ask(id)),
            id,
        }
    }
}

impl Correlation for CorrSnapshot {
    fn request_method(&self, id: &RpcId) -> Option<Method> {
        (self.id.as_ref() == Some(id))
            .then(|| self.method.clone())
            .flatten()
    }

    fn is_server_ask(&self, id: &RpcId) -> bool {
        self.server_ask && self.id.as_ref() == Some(id)
    }
}

/// One interceptor call, as `policy explain` shows it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ExplainStep {
    /// The stage.
    pub stage: Stage,
    /// The interceptor.
    pub interceptor: &'static str,
    /// What it returned (`allow`, `mutate`, `deny`, `respond`, `hold`).
    pub verdict: &'static str,
    /// The deny rule, or the rule of the first finding the call recorded.
    pub rule: Option<String>,
    /// The deny message, or that finding's message.
    pub message: Option<String>,
}

#[derive(Debug)]
struct Run {
    /// Set by [`Pipeline::explain`]: every call is recorded here.
    explain: Option<Vec<ExplainStep>>,
    cx: FrameCtx,
    frame: Frame,
    ingress: Ingress,
    corr: CorrSnapshot,
    /// Synchronous time spent per interceptor call (holds excluded). Empty, and so
    /// unallocated, when no interceptor is called.
    timings: Vec<(&'static str, Duration)>,
}

/// Why a run stopped.
#[derive(Debug)]
enum Stop {
    Completed,
    Respond(Value),
    Deny {
        deny: Deny,
        layer: Layer,
        finding: Ulid,
    },
}

enum Applied {
    Continue,
    Stop(Stop),
    Park(Hold),
}

enum Flow {
    Done(Stop),
    /// Park with this hold; resume at this cursor.
    Park(Hold, Cursor),
}

/// What an interest is matched against at one step.
struct Probe {
    hook: Hook,
    method: Option<Method>,
    target: Option<String>,
}

/// The target name of a host request (`params.name`, or `params.uri` for resources).
fn request_target(method: Option<&Method>, params: Option<&Value>) -> Option<String> {
    let field = method?.target_name_field()?;
    params?.get(field)?.as_str().map(str::to_owned)
}

fn frame_target(frame: &Frame, cx: &FrameCtx) -> Option<String> {
    match frame.kind() {
        Kind::Request => request_target(frame.method(), frame.params()),
        Kind::Response | Kind::ErrorResponse => cx.correlated.as_ref()?.name.clone(),
        _ => None,
    }
}

fn event_probe(event: &Event<'_>, cx: &FrameCtx) -> Probe {
    let target = match event {
        Event::ClientRequest(request) => request_target(Some(request.method), request.params),
        Event::ServerResult(_) => cx.correlated.as_ref().and_then(|p| p.name.clone()),
        _ => None,
    };
    Probe {
        hook: Hook::of(event),
        method: event.method().cloned(),
        target,
    }
}

fn now_us() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_micros()).unwrap_or(i64::MAX))
}

impl Pipeline {
    /// A builder.
    pub fn builder() -> PipelineBuilder {
        PipelineBuilder::new()
    }

    /// [`Self::run`], also recording every interceptor call (for `policy explain`).
    pub fn explain(
        &self,
        cx: FrameCtx,
        frame: Frame,
        corr: &dyn Correlation,
    ) -> (Step, Vec<ExplainStep>) {
        let mut run = self.start(cx, frame, corr);
        run.explain = Some(Vec::new());
        match self.drive(&mut run, Cursor::start()) {
            Flow::Done(stop) => {
                let steps = run.explain.take().unwrap_or_default();
                (Step::Done(self.finish(run, stop)), steps)
            }
            Flow::Park(hold, cursor) => {
                let steps = run.explain.take().unwrap_or_default();
                (Step::Parked(Box::new(Parked { run, cursor, hold })), steps)
            }
        }
    }

    /// Runs `frame` through every stage. Emits the trace event when the result is
    /// [`Step::Done`]; a parked frame emits when [`Parked::resume`] finishes.
    pub fn run(&self, cx: FrameCtx, frame: Frame, corr: &dyn Correlation) -> Step {
        let mut run = self.start(cx, frame, corr);
        match self.drive(&mut run, Cursor::start()) {
            Flow::Done(stop) => Step::Done(self.finish(run, stop)),
            Flow::Park(hold, cursor) => Step::Parked(Box::new(Parked { run, cursor, hold })),
        }
    }

    fn start(&self, cx: FrameCtx, frame: Frame, corr: &dyn Correlation) -> Run {
        let ingress = Ingress {
            raw: frame.raw().clone(),
            dir: frame.dir(),
            kind: frame.kind().clone(),
            method: frame.method().cloned(),
            id: frame.id().cloned(),
            seq: frame.meta().seq,
        };
        Run {
            explain: None,
            corr: CorrSnapshot::capture(&frame, corr, &cx),
            cx,
            frame,
            ingress,
            timings: Vec::new(),
        }
    }

    fn entries(&self, stage: Stage) -> &[Entry] {
        self.stages.get(stage.index()).map_or(&[], Vec::as_slice)
    }

    fn interceptor_name(&self, cursor: Cursor) -> &'static str {
        self.entries(cursor.stage)
            .get(cursor.position)
            .map_or("unknown", |entry| entry.interceptor.name())
    }

    /// Every step's probe for the current frame: the frame hook first, then each event.
    fn probes(run: &Run) -> SmallVec<[Probe; 3]> {
        let mut probes = SmallVec::new();
        probes.push(Probe {
            hook: Hook::Frame,
            method: run.frame.method().cloned(),
            target: frame_target(&run.frame, &run.cx),
        });
        for event in &normalize(&run.frame, &run.corr) {
            probes.push(event_probe(event, &run.cx));
        }
        probes
    }

    /// The positions in `stage` interested in any of `probes`, sorted.
    fn candidates(&self, stage: Stage, probes: &[Probe]) -> Positions {
        let mut out = Positions::new();
        if let Some(index) = self.index.get(stage.index()) {
            for probe in probes {
                index.lookup(probe.hook, probe.method.as_ref(), &mut out);
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Runs from `cursor` until the run stops or parks.
    fn drive(&self, run: &mut Run, mut cursor: Cursor) -> Flow {
        let first = cursor.stage;
        for stage in Stage::ALL.into_iter().filter(|s| *s >= first) {
            if stage != cursor.stage {
                cursor = Cursor {
                    stage,
                    position: 0,
                    step: 0,
                };
            }
            let entries = self.entries(stage);
            let mut probes = Self::probes(run);
            let mut candidates = self.candidates(stage, &probes);
            let mut i = 0;
            while let Some(&position) = candidates.get(i) {
                i += 1;
                if position < cursor.position {
                    continue;
                }
                let Some(entry) = entries.get(position) else {
                    continue;
                };
                let mut step = if position == cursor.position {
                    cursor.step
                } else {
                    0
                };
                let mut called = false;
                while let Some(probe) = probes.get(step) {
                    let wanted = entry.interest.matches(
                        probe.hook,
                        probe.method.as_ref(),
                        probe.target.as_deref(),
                    );
                    if wanted {
                        let here = Cursor {
                            stage,
                            position,
                            step,
                        };
                        match self.call(run, entry, here) {
                            Applied::Continue => {}
                            Applied::Stop(stop) => return Flow::Done(stop),
                            Applied::Park(hold) => return Flow::Park(hold, here.next_step()),
                        }
                        called = true;
                        // The body may have changed: refresh what later steps match on.
                        probes = Self::probes(run);
                    }
                    step += 1;
                }
                if called {
                    candidates = self.candidates(stage, &probes);
                    // Continue after `position` in the refreshed list.
                    i = candidates.iter().take_while(|p| **p <= position).count();
                }
                cursor.position = position.saturating_add(1);
                cursor.step = 0;
            }
        }
        Flow::Done(Stop::Completed)
    }

    /// Calls one hook, catching panics (rule 6), and applies its verdict.
    fn call(&self, run: &mut Run, entry: &Entry, at: Cursor) -> Applied {
        let ic = entry.interceptor.as_ref();
        let name = ic.name();
        let before = run.cx.findings.len();
        let started = Instant::now();
        let result = {
            let Run {
                cx, frame, corr, ..
            } = run;
            catch_unwind(AssertUnwindSafe(|| {
                if at.step == 0 {
                    return ic.on_frame(cx, frame);
                }
                let events = normalize(frame, &*corr);
                match events.get(at.step.saturating_sub(1)) {
                    Some(event) => dispatch(ic, cx, event),
                    None => Verdict::Allow,
                }
            }))
        };
        run.timings.push((name, started.elapsed()));
        if let (Some(steps), Ok(verdict)) = (run.explain.as_mut(), &result) {
            let fresh = run.cx.findings.get(before..).and_then(<[Finding]>::first);
            let (rule, message) = match verdict {
                Verdict::Deny(deny) => (Some(deny.rule.to_string()), Some(deny.message.clone())),
                _ => (
                    fresh.map(|f| f.rule.to_string()),
                    fresh.map(|f| f.message.clone()),
                ),
            };
            steps.push(ExplainStep {
                stage: at.stage,
                interceptor: name,
                verdict: verdict.name(),
                rule,
                message,
            });
        }
        match result {
            Ok(verdict) => self.apply(run, at.stage, name, verdict, before, false),
            Err(_) => {
                run.cx.add(Finding::new(
                    Layer::Internal,
                    RuleId::INTERNAL,
                    Severity::Critical,
                    Action::Denied,
                    format!("interceptor {name} panicked"),
                ));
                let deny = Verdict::deny(INTERNAL_ERROR, RuleId::INTERNAL, "internal error");
                self.apply(run, at.stage, name, deny, before, true)
            }
        }
    }

    /// Applies one verdict (rules 2–5, 7). `internal` marks engine-made denies, which
    /// monitor mode never converts.
    fn apply(
        &self,
        run: &mut Run,
        stage: Stage,
        name: &'static str,
        verdict: Verdict,
        before: usize,
        internal: bool,
    ) -> Applied {
        let layer = if internal {
            Layer::Internal
        } else {
            stage.layer()
        };
        let is_request = run.frame.kind() == &Kind::Request;
        // Monitor mode (plan §4.4 rule 5): the policy layer never changes traffic. A
        // policy rewrite, answer or hold is recorded as what it would have done.
        let monitored = !internal
            && stage == Stage::Policy
            && run.cx.session.policy_mode == PolicyMode::Monitor;
        if monitored
            && matches!(
                verdict,
                Verdict::Mutate(_) | Verdict::Respond(_) | Verdict::Hold(_)
            )
        {
            let what = verdict.name();
            // What the interceptor reported doing didn't happen.
            if let Some(fresh) = run.cx.findings.get_mut(before..) {
                for finding in fresh.iter_mut().filter(|f| {
                    matches!(
                        f.action,
                        Action::Mutated
                            | Action::Stripped
                            | Action::Redacted
                            | Action::Annotated
                            | Action::Denied
                    )
                }) {
                    finding.action = Action::WouldDeny;
                }
            }
            record(
                run,
                before,
                layer,
                name,
                Severity::Medium,
                Action::WouldDeny,
                || format!("{name} would {what} this frame (monitor mode)"),
            );
            return Applied::Continue;
        }
        match verdict {
            Verdict::Allow => Applied::Continue,
            Verdict::Mutate(body) => {
                run.frame = run.frame.with_body(body);
                record(
                    run,
                    before,
                    layer,
                    name,
                    Severity::Info,
                    Action::Mutated,
                    || format!("body mutated by {name}"),
                );
                Applied::Continue
            }
            Verdict::Respond(result) if is_request => {
                record(
                    run,
                    before,
                    layer,
                    name,
                    Severity::Info,
                    Action::Annotated,
                    || format!("answered by {name}"),
                );
                Applied::Stop(Stop::Respond(result))
            }
            Verdict::Respond(_) => {
                run.cx.add(Finding::new(
                    Layer::Internal,
                    RuleId::INTERNAL,
                    Severity::High,
                    Action::Allowed,
                    format!("{name} returned Respond for a non-request; ignored"),
                ));
                Applied::Continue
            }
            Verdict::Deny(deny)
                if !internal
                    && stage == Stage::Policy
                    && run.cx.session.policy_mode == PolicyMode::Monitor =>
            {
                let rule = deny.rule.clone();
                record(
                    run,
                    before,
                    layer,
                    rule,
                    Severity::Medium,
                    Action::WouldDeny,
                    || deny.message.clone(),
                );
                // An interceptor-made finding for this rule becomes a would-deny too.
                if let Some(finding) = run
                    .cx
                    .findings
                    .get_mut(before..)
                    .and_then(|fresh| fresh.iter_mut().find(|f| f.rule == deny.rule))
                {
                    finding.action = Action::WouldDeny;
                }
                Applied::Continue
            }
            Verdict::Deny(deny) => {
                let dropped =
                    deny.style == DenyStyle::Drop || matches!(run.frame.kind(), Kind::Notification);
                let action = if dropped {
                    Action::Dropped
                } else {
                    Action::Denied
                };
                let severity = if layer == Layer::Policy {
                    Severity::Medium
                } else {
                    Severity::High
                };
                let finding = record(
                    run,
                    before,
                    layer,
                    deny.rule.clone(),
                    severity,
                    action,
                    || deny.message.clone(),
                );
                Applied::Stop(Stop::Deny {
                    deny,
                    layer,
                    finding,
                })
            }
            Verdict::Hold(hold) if is_request => {
                record(
                    run,
                    before,
                    layer,
                    name,
                    Severity::Info,
                    Action::Held,
                    || format!("held by {name}: {:?}", hold.reason),
                );
                Applied::Park(hold)
            }
            Verdict::Hold(hold) => {
                run.cx.add(Finding::new(
                    Layer::Internal,
                    RuleId::INTERNAL,
                    Severity::High,
                    Action::Held,
                    format!("{name} held a non-request; applying its timeout verdict at once"),
                ));
                let before = run.cx.findings.len();
                self.apply(run, stage, name, *hold.on_timeout, before, internal)
            }
        }
    }

    /// Builds the outcome (plan §4.4 table) and emits the trace event.
    fn finish(&self, mut run: Run, stop: Stop) -> Outcome {
        let spent: Duration = run.timings.iter().map(|(_, d)| *d).sum();
        if spent > self.budget {
            let micros = |d: Duration| u64::try_from(d.as_micros()).unwrap_or(u64::MAX);
            let per: Vec<Value> = run
                .timings
                .iter()
                .map(|(name, d)| serde_json::json!({"interceptor": name, "us": micros(*d)}))
                .collect();
            run.cx.add(
                Finding::new(
                    Layer::Internal,
                    RULE_BUDGET,
                    Severity::Medium,
                    Action::Annotated,
                    format!(
                        "the pipeline spent {} µs on this frame (budget {} µs)",
                        micros(spent),
                        micros(self.budget)
                    ),
                )
                .with_detail(serde_json::json!({
                    "totalUs": micros(spent),
                    "budgetUs": micros(self.budget),
                    "interceptors": per,
                })),
            );
        }
        let Run {
            cx, frame, ingress, ..
        } = run;
        let correlated = cx.correlated.as_ref();
        let name = match ingress.kind {
            Kind::Request => request_target(ingress.method.as_ref(), frame.params()),
            _ => correlated.and_then(|p| p.name.clone()),
        };
        let method = ingress
            .method
            .as_ref()
            .or(correlated.map(|p| &p.method))
            .map(|m| m.as_str().to_owned());
        let latency_us = if ingress.kind.is_response() {
            correlated
                .map(|p| i64::try_from(p.started_at.elapsed().as_micros()).unwrap_or(i64::MAX))
        } else {
            None
        };
        let (outcome, status) = match stop {
            Stop::Completed => {
                let status = if frame.is_dirty() {
                    FrameStatus::Mutated
                } else {
                    FrameStatus::Allowed
                };
                (Outcome::Forward(frame), status)
            }
            Stop::Respond(result) => match frame.id() {
                Some(id) => {
                    let reply = result_response(id, result);
                    (reply_to(&frame, reply), FrameStatus::Mocked)
                }
                None => (Outcome::Drop, FrameStatus::Dropped),
            },
            Stop::Deny {
                deny,
                layer,
                finding,
            } => deny_outcome(&frame, &deny, layer, finding),
        };
        let final_ = match &outcome {
            Outcome::Forward(sent) if sent.is_dirty() => Some(sent.encode()),
            Outcome::Reply(sent) => Some(sent.encode()),
            _ => None,
        };
        let rpc_id = ingress.id.as_ref().map(ToString::to_string);
        self.sink.emit(TraceEvent {
            session: cx.session.id.clone(),
            seq: ingress.seq,
            ts_us: now_us(),
            dir: ingress.dir,
            kind: ingress.kind,
            method,
            pair_hint: rpc_id.clone(),
            rpc_id,
            name,
            raw: ingress.raw,
            final_,
            status,
            origin: cx.session.origin,
            findings: cx.findings,
            latency_us,
        });
        outcome
    }
}

/// Records a verdict finding unless the interceptor already recorded one for `rule`
/// during this call; returns the id of the finding that stands for the verdict.
fn record(
    run: &mut Run,
    before: usize,
    layer: Layer,
    rule: impl Into<RuleId>,
    severity: Severity,
    action: Action,
    message: impl FnOnce() -> String,
) -> Ulid {
    let rule = rule.into();
    let existing = run
        .cx
        .findings
        .get(before..)
        .and_then(|fresh| fresh.iter().find(|f| f.rule == rule));
    if let Some(finding) = existing {
        return finding.id;
    }
    let finding = Finding::new(layer, rule, severity, action, message());
    let id = finding.id;
    run.cx.add(finding);
    id
}

fn reply_to(frame: &Frame, body: Value) -> Outcome {
    Outcome::Reply(Frame::from_value(
        body,
        frame.dir().reverse(),
        frame.meta().clone(),
    ))
}

fn deny_outcome(frame: &Frame, deny: &Deny, layer: Layer, finding: Ulid) -> (Outcome, FrameStatus) {
    let dropped = (Outcome::Drop, FrameStatus::Dropped);
    if deny.style == DenyStyle::Drop {
        return dropped;
    }
    let data = || {
        Some(ac_data(
            deny.rule.as_str(),
            layer.as_str(),
            &finding.to_string(),
        ))
    };
    let error = |id: Option<&RpcId>| error_response(id, deny.code, &deny.message, data());
    match frame.kind() {
        Kind::Request => {
            let Some(id) = frame.id() else {
                return dropped;
            };
            let tool_error = deny.style == DenyStyle::ToolError
                && frame.dir() == Direction::HostToServer
                && frame.method() == Some(&Method::ToolsCall);
            let body = if tool_error {
                result_response(id, tool_error_result(&deny.message))
            } else {
                error(Some(id))
            };
            (reply_to(frame, body), FrameStatus::Denied)
        }
        Kind::Response | Kind::ErrorResponse => match frame.id() {
            Some(id) => {
                let body = error(Some(id));
                let forward = Frame::from_value(body, frame.dir(), frame.meta().clone());
                (Outcome::Forward(forward), FrameStatus::Denied)
            }
            None => dropped,
        },
        Kind::Notification => dropped,
        Kind::Batch => (reply_to(frame, error(None)), FrameStatus::Denied),
        Kind::Invalid(_) => match frame.id() {
            Some(id) => (reply_to(frame, error(Some(id))), FrameStatus::Denied),
            None => dropped,
        },
    }
}
