//! Per-frame context handed to every interceptor (plan §7.2 `FrameCtx`).

use std::{collections::BTreeSet, sync::Arc, time::Instant};

use ac_proto::{Era, Method, Transport};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    catalog::{CatalogHandle, RefreshHandle},
    finding::{Finding, RuleId},
    lock::LockSnapshot,
    policy::{CompiledPolicy, PolicyMode},
};

/// Where a frame came from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// Real host or server traffic.
    #[default]
    Live,
    /// Edit & replay.
    Replay,
    /// A bench run.
    Bench,
    /// Answered by a mock.
    Mock,
    /// A synthetic catalog refresh (plan §8.9).
    Refresh,
}

/// A read-only snapshot of the session, taken when the frame arrived.
#[derive(Clone, Debug)]
pub struct SessionView {
    /// The session id.
    pub id: Arc<str>,
    /// The server name (from the host config).
    pub name: Arc<str>,
    /// The protocol era.
    pub era: Era,
    /// The host's `clientInfo`.
    pub client_info: Option<Value>,
    /// The server's `serverInfo`.
    pub server_info: Option<Value>,
    /// The upstream transport.
    pub transport: Transport,
    /// Where the frame came from.
    pub origin: Origin,
    /// The operating mode.
    pub policy_mode: PolicyMode,
    /// Host requests in flight, this one excluded.
    pub inflight: usize,
    /// The IdMux saw this request id already in flight.
    pub duplicate_inflight_id: bool,
}

impl SessionView {
    /// A live stdio session in dev mode, era unknown, with nothing in flight.
    pub fn new(id: impl Into<Arc<str>>, name: impl Into<Arc<str>>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            era: Era::Unknown,
            client_info: None,
            server_info: None,
            transport: Transport::Stdio,
            origin: Origin::Live,
            policy_mode: PolicyMode::Dev,
            inflight: 0,
            duplicate_inflight_id: false,
        }
    }
}

/// What the session remembers about a request awaiting its response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingRequest {
    /// The request's method.
    pub method: Method,
    /// The target name (tool, prompt or resource), when the method has one.
    pub name: Option<String>,
    /// SHA-256 of the canonical arguments.
    pub args_digest: [u8; 32],
    /// When the request was forwarded.
    pub started_at: Instant,
    /// Sent by aircurtain itself (replay, refresh), not by the host.
    pub synthetic: bool,
    /// For list requests: the `params.cursor` sent, so `CatalogCommit` knows whether a
    /// result is the first page (an addition to the backlog's field list).
    pub cursor: Option<String>,
}

/// Tags policy attaches for later stages, for example [`TagSet::UNTRUSTED_OUTPUT`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TagSet(BTreeSet<Arc<str>>);

impl TagSet {
    /// The output came from a tool policy marks as untrusted; the sanitizer scans it.
    pub const UNTRUSTED_OUTPUT: &'static str = "UNTRUSTED_OUTPUT";

    /// Adds a tag.
    pub fn insert(&mut self, tag: &str) {
        self.0.insert(Arc::from(tag));
    }

    /// Membership.
    pub fn contains(&self, tag: &str) -> bool {
        self.0.contains(tag)
    }

    /// The tags, sorted.
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(|tag| &**tag)
    }
}

/// Everything an interceptor may consult or record for one frame.
///
/// **A deliberate refinement of plan §7.2:** the plan sketch borrows its snapshots, but this
/// context *owns* `Arc`s so a held frame can be parked across `.await` and moved into a
/// spawned task (`FrameCtx: Send + 'static`).
#[derive(Debug)]
pub struct FrameCtx {
    /// The session snapshot.
    pub session: Arc<SessionView>,
    /// The policy snapshot, pinned for the whole frame.
    pub policy: Arc<CompiledPolicy>,
    /// The lock snapshot, pinned for the whole frame.
    pub lock: Arc<LockSnapshot>,
    /// The catalog (upstream truth, virtual view, freshness).
    pub catalog: CatalogHandle,
    /// For responses: the request they answer.
    pub correlated: Option<PendingRequest>,
    /// HTTP headers, for HTTP transports.
    pub headers: Option<http::HeaderMap>,
    /// Tags set by policy, read by callouts.
    pub tags: TagSet,
    /// Findings so far.
    pub findings: Vec<Finding>,
    /// Starts cold-start refreshes; `None` where refreshing is impossible (unit tests).
    pub refresh: Option<RefreshHandle>,
}

impl FrameCtx {
    /// A context with dev policy, no lock, the given catalog and nothing else.
    pub fn new(session: Arc<SessionView>, catalog: CatalogHandle) -> Self {
        Self {
            session,
            policy: Arc::new(CompiledPolicy::dev()),
            lock: Arc::new(LockSnapshot::none()),
            catalog,
            correlated: None,
            headers: None,
            tags: TagSet::default(),
            findings: Vec::new(),
            refresh: None,
        }
    }

    /// Records a finding.
    pub fn add(&mut self, finding: Finding) {
        self.findings.push(finding);
    }

    /// The first finding for `rule`, if any.
    pub fn finding_for(&self, rule: &RuleId) -> Option<&Finding> {
        self.findings.iter().find(|finding| &finding.rule == rule)
    }
}
