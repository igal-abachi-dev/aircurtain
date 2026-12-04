//! `IdMux` (plan §8.4, §10 #17): host ids pass through untouched; synthetic requests get
//! namespaced ids; responses are routed back to whoever asked.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Instant,
};

use ac_engine::PendingRequest;
use ac_proto::{Correlation, Frame, Method, RpcId};
use tokio::sync::oneshot;

/// A pending server→host ask (legacy JSON-RPC request from the server).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AskSummary {
    /// The ask's method.
    pub method: Method,
    /// When it was relayed.
    pub started_at: Instant,
}

/// Where `notifications/progress` for a token we minted goes: to the UI or caller that
/// owns the synthetic request, never to the host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgressRoute {
    /// The synthetic request the token belongs to.
    pub owner: RpcId,
}

/// Where a response goes.
#[derive(Debug)]
pub enum Route {
    /// To the host.
    Host(PendingRequest),
    /// To the caller of a synthetic request; never to the host.
    Synthetic(PendingRequest, oneshot::Sender<Frame>),
    /// Nobody asked (or it was already answered).
    Unsolicited,
}

/// Why a host request was refused.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum MuxError {
    /// The id is already in flight (MCP forbids reuse within a session).
    #[error("request id {0:?} is already in flight")]
    Duplicate(RpcId),
}

/// The multiplexer. Owned by the session actor; no locking.
#[derive(Debug)]
pub struct IdMux {
    host_pending: HashMap<RpcId, PendingRequest>,
    synthetic: HashMap<RpcId, (PendingRequest, oneshot::Sender<Frame>)>,
    server_asks: HashMap<RpcId, AskSummary>,
    progress: HashMap<String, ProgressRoute>,
    cancelled: HashSet<RpcId>,
    salt: u32,
    next: u64,
}

impl Default for IdMux {
    fn default() -> Self {
        Self::new()
    }
}

impl IdMux {
    /// A mux with a random per-process salt.
    pub fn new() -> Self {
        Self::with_salt(rand::random())
    }

    /// A mux with a fixed salt (tests).
    pub fn with_salt(salt: u32) -> Self {
        Self {
            host_pending: HashMap::new(),
            synthetic: HashMap::new(),
            server_asks: HashMap::new(),
            progress: HashMap::new(),
            cancelled: HashSet::new(),
            salt,
            next: 0,
        }
    }

    /// Records a host request. An id already in flight — from the host **or** one of our
    /// synthetic requests — is refused, so two requests never share a response id.
    pub fn register_host(&mut self, id: RpcId, req: PendingRequest) -> Result<(), MuxError> {
        if self.host_pending.contains_key(&id) || self.synthetic.contains_key(&id) {
            return Err(MuxError::Duplicate(id));
        }
        self.cancelled.remove(&id);
        self.host_pending.insert(id, req);
        Ok(())
    }

    /// Records a synthetic request and returns its new id, `"ac~{salt:08x}~{n}"`, never
    /// one the host has in flight.
    pub fn register_synthetic(&mut self, req: PendingRequest, tx: oneshot::Sender<Frame>) -> RpcId {
        let id = loop {
            self.next += 1;
            let candidate = RpcId::Str(Arc::from(format!("ac~{:08x}~{}", self.salt, self.next)));
            if !self.host_pending.contains_key(&candidate)
                && !self.synthetic.contains_key(&candidate)
            {
                break candidate;
            }
        };
        self.synthetic.insert(id.clone(), (req, tx));
        id
    }

    /// Records a server→host ask.
    pub fn register_server_ask(&mut self, id: RpcId, summary: AskSummary) {
        self.server_asks.insert(id, summary);
    }

    /// Routes a server response, removing its entry.
    pub fn route_response(&mut self, id: &RpcId) -> Route {
        if let Some((req, tx)) = self.synthetic.remove(id) {
            return Route::Synthetic(req, tx);
        }
        match self.host_pending.remove(id) {
            Some(req) => Route::Host(req),
            None => Route::Unsolicited,
        }
    }

    /// Routes a host answer to a server ask, removing its entry.
    pub fn route_client_answer(&mut self, id: &RpcId) -> Option<AskSummary> {
        self.server_asks.remove(id)
    }

    /// Mints a progress token (`ac~p~…`) whose notifications go to `owner`'s caller.
    pub fn mint_progress_token(&mut self, owner: RpcId) -> String {
        self.next += 1;
        let token = format!("ac~p~{:08x}~{}", self.salt, self.next);
        self.progress.insert(token.clone(), ProgressRoute { owner });
        token
    }

    /// The route of a progress token we minted.
    pub fn progress_route(&self, token: &str) -> Option<&ProgressRoute> {
        self.progress.get(token)
    }

    /// The host cancelled `id`. A host request stays pending (a late response is still
    /// forwarded, plan §8.5) but is marked; a synthetic request is forgotten. Returns
    /// whether the id was in flight.
    pub fn cancel(&mut self, id: &RpcId) -> bool {
        if self.synthetic.remove(id).is_some() {
            self.progress.retain(|_, route| &route.owner != id);
            return true;
        }
        if self.host_pending.contains_key(id) {
            self.cancelled.insert(id.clone());
            return true;
        }
        false
    }

    /// Whether `id` was cancelled by the host; clears the mark.
    pub fn take_cancelled(&mut self, id: &RpcId) -> bool {
        self.cancelled.remove(id)
    }

    /// Host requests in flight.
    pub fn inflight(&self) -> usize {
        self.host_pending.len()
    }

    /// Fails every request in flight: the host ids (to answer with an error) and the
    /// synthetic senders are dropped, which tells their callers.
    pub fn drain_host(&mut self) -> Vec<(RpcId, PendingRequest)> {
        self.synthetic.clear();
        self.progress.clear();
        self.cancelled.clear();
        self.server_asks.clear();
        self.host_pending.drain().collect()
    }

    /// Whether `id` is one of our synthetic ids (by shape).
    pub fn is_synthetic_id(&self, id: &RpcId) -> bool {
        matches!(id, RpcId::Str(s) if s.starts_with(&format!("ac~{:08x}~", self.salt)))
    }
}

impl Correlation for IdMux {
    fn request_method(&self, id: &RpcId) -> Option<Method> {
        self.host_pending
            .get(id)
            .or_else(|| self.synthetic.get(id).map(|(req, _)| req))
            .map(|req| req.method.clone())
    }

    fn is_server_ask(&self, id: &RpcId) -> bool {
        self.server_asks.contains_key(id)
    }
}
