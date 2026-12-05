//! The `Interceptor` trait and what interceptors subscribe to (plan §7.2, §4.3).

use ac_proto::{
    Frame, Method,
    event::{ClientAnswer, ClientRequest, Event, Notification, ServerAsk, ServerResult},
};
use globset::{Glob, GlobSet, GlobSetBuilder};

use crate::{ctx::FrameCtx, finding::Layer, verdict::Verdict};

/// Pipeline stages, in execution order (plan §4.4 rule 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// Sublayer 1, before policy.
    FloorPre,
    /// Sublayer 2: the user's policy.
    Policy,
    /// Sublayer 1 again, re-validating what policy produced.
    FloorPost,
    /// Callouts.
    Callout,
}

impl Stage {
    /// All stages, in order.
    pub const ALL: [Self; 4] = [Self::FloorPre, Self::Policy, Self::FloorPost, Self::Callout];

    /// The position in [`Stage::ALL`].
    pub fn index(self) -> usize {
        self as usize
    }

    /// The layer findings from this stage belong to.
    pub fn layer(self) -> Layer {
        match self {
            Self::FloorPre | Self::FloorPost => Layer::Floor,
            Self::Policy => Layer::Policy,
            Self::Callout => Layer::Callout,
        }
    }
}

/// Where in a frame's processing an interceptor is called.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Hook {
    /// A host request.
    ClientRequest,
    /// A server result.
    ServerResult,
    /// A server ask (legacy request or MRTR entry).
    ServerRequest,
    /// A host answer (legacy response or MRTR entry).
    ClientResponse,
    /// A notification.
    Notification,
    /// The whole frame, once, before its events, including batches and invalid frames,
    /// which have no events. An addition to plan §7.2 so FrameGuard can see them.
    Frame,
}

impl Hook {
    /// All hooks.
    pub const ALL: [Self; 6] = [
        Self::ClientRequest,
        Self::ServerResult,
        Self::ServerRequest,
        Self::ClientResponse,
        Self::Notification,
        Self::Frame,
    ];

    /// The hook an event is delivered to.
    pub fn of(event: &Event<'_>) -> Self {
        match event {
            Event::ClientRequest(_) => Self::ClientRequest,
            Event::ServerResult(_) => Self::ServerResult,
            Event::ServerRequest(_) => Self::ServerRequest,
            Event::ClientResponse(_) => Self::ClientResponse,
            Event::Notification(_) => Self::Notification,
        }
    }

    fn bit(self) -> u8 {
        1 << (self as u8)
    }
}

/// A small set of hooks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct HookSet(u8);

impl HookSet {
    /// No hooks.
    pub const EMPTY: Self = Self(0);
    /// Every event hook, but not [`Hook::Frame`].
    pub const EVENTS: Self = Self(0b1_1111);
    /// Every hook, [`Hook::Frame`] included.
    pub const ALL: Self = Self(0b11_1111);

    /// A set of the given hooks.
    pub fn of(hooks: &[Hook]) -> Self {
        hooks.iter().fold(Self::EMPTY, |set, hook| set.with(*hook))
    }

    /// This set plus `hook`.
    #[must_use]
    pub fn with(self, hook: Hook) -> Self {
        Self(self.0 | hook.bit())
    }

    /// Membership.
    pub fn contains(self, hook: Hook) -> bool {
        self.0 & hook.bit() != 0
    }

    /// The hooks in the set.
    pub fn iter(self) -> impl Iterator<Item = Hook> {
        Hook::ALL
            .into_iter()
            .filter(move |hook| self.contains(*hook))
    }
}

impl From<Hook> for HookSet {
    fn from(hook: Hook) -> Self {
        Self::EMPTY.with(hook)
    }
}

/// Which methods an interceptor wants.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum MethodFilter {
    /// Every method, and frames without one.
    #[default]
    Any,
    /// Only these methods.
    Only(Vec<Method>),
}

impl MethodFilter {
    /// Whether `method` passes.
    pub fn matches(&self, method: Option<&Method>) -> bool {
        match self {
            Self::Any => true,
            Self::Only(methods) => method.is_some_and(|method| methods.contains(method)),
        }
    }
}

/// What an interceptor subscribes to: hook × method × tool glob (the WFP filter
/// conditions, plan §4.3).
#[derive(Clone, Debug, Default)]
pub struct Interest {
    /// The hooks.
    pub hooks: HookSet,
    /// The methods.
    pub methods: MethodFilter,
    /// When set, only frames whose target name (tool, prompt, resource) matches.
    pub tools: Option<GlobSet>,
}

impl Interest {
    /// The given hooks, any method, any tool.
    pub fn hooks(hooks: impl Into<HookSet>) -> Self {
        Self {
            hooks: hooks.into(),
            methods: MethodFilter::Any,
            tools: None,
        }
    }

    /// Every event hook (not [`Hook::Frame`]), any method, any tool.
    pub fn all_events() -> Self {
        Self::hooks(HookSet::EVENTS)
    }

    /// Restricts to these methods.
    #[must_use]
    pub fn methods(mut self, methods: impl IntoIterator<Item = Method>) -> Self {
        self.methods = MethodFilter::Only(methods.into_iter().collect());
        self
    }

    /// Restricts to target names matching any of `globs`.
    pub fn tools<'a>(
        mut self,
        globs: impl IntoIterator<Item = &'a str>,
    ) -> Result<Self, globset::Error> {
        let mut builder = GlobSetBuilder::new();
        for glob in globs {
            builder.add(Glob::new(glob)?);
        }
        self.tools = Some(builder.build()?);
        Ok(self)
    }

    /// Whether a call at `hook` for `method` and target `tool` is wanted. With a tool
    /// filter set, frames without a target name never match.
    pub fn matches(&self, hook: Hook, method: Option<&Method>, tool: Option<&str>) -> bool {
        self.hooks.contains(hook)
            && self.methods.matches(method)
            && self
                .tools
                .as_ref()
                .is_none_or(|globs| tool.is_some_and(|tool| globs.is_match(tool)))
    }
}

/// A pipeline participant. Hooks are synchronous on purpose: async work goes through
/// [`Verdict::Hold`]. Every hook defaults to `Allow`.
pub trait Interceptor: Send + Sync + 'static {
    /// A stable name, used in findings and logs.
    fn name(&self) -> &'static str;
    /// The stage it runs in.
    fn stage(&self) -> Stage;
    /// What it wants to see.
    fn interest(&self) -> Interest;

    /// The whole frame, before its events (see [`Hook::Frame`]).
    fn on_frame(&self, _cx: &mut FrameCtx, _frame: &Frame) -> Verdict {
        Verdict::Allow
    }
    /// A host request.
    fn on_client_request(&self, _cx: &mut FrameCtx, _ev: &ClientRequest<'_>) -> Verdict {
        Verdict::Allow
    }
    /// A server result.
    fn on_server_result(&self, _cx: &mut FrameCtx, _ev: &ServerResult<'_>) -> Verdict {
        Verdict::Allow
    }
    /// A server ask.
    fn on_server_request(&self, _cx: &mut FrameCtx, _ev: &ServerAsk<'_>) -> Verdict {
        Verdict::Allow
    }
    /// A host answer.
    fn on_client_response(&self, _cx: &mut FrameCtx, _ev: &ClientAnswer<'_>) -> Verdict {
        Verdict::Allow
    }
    /// A notification.
    fn on_notification(&self, _cx: &mut FrameCtx, _ev: &Notification<'_>) -> Verdict {
        Verdict::Allow
    }
}

/// Calls the hook matching `event`.
pub(crate) fn dispatch(ic: &dyn Interceptor, cx: &mut FrameCtx, event: &Event<'_>) -> Verdict {
    match event {
        Event::ClientRequest(ev) => ic.on_client_request(cx, ev),
        Event::ServerResult(ev) => ic.on_server_result(cx, ev),
        Event::ServerRequest(ev) => ic.on_server_request(cx, ev),
        Event::ClientResponse(ev) => ic.on_client_response(cx, ev),
        Event::Notification(ev) => ic.on_notification(cx, ev),
    }
}
