//! Cold-start refresh: single-flight with a timeout (plan §8.9, §15.10).

use std::{
    collections::HashMap,
    fmt,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use ac_proto::AcCode;
use futures::{
    FutureExt as _,
    future::{BoxFuture, Shared},
};
use serde_json::Value;
use tokio::sync::oneshot;

use super::{BlockReason, Callable, CatalogHandle, ItemKind, NotCallable};
use crate::{
    finding::{Action, Finding, Layer, Severity},
    policy::PolicyMode,
    verdict::{Resolution, Verdict},
};

/// The default refresh timeout.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

/// Why a fetch failed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FetchError {
    /// The upstream failed or answered with an error.
    #[error("upstream error: {0}")]
    Upstream(String),
    /// Legacy era before `initialize` completed.
    #[error("the session is not initialized yet")]
    NotInitialized,
}

/// Why a refresh failed. `Clone`, because every waiter gets the same result.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RefreshError {
    /// No answer in time.
    #[error("catalog refresh timed out")]
    Timeout,
    /// The upstream failed.
    #[error("catalog refresh failed: {0}")]
    Upstream(String),
    /// Legacy era before `initialize` completed.
    #[error("catalog refresh impossible before initialize")]
    NotInitialized,
}

impl From<FetchError> for RefreshError {
    fn from(error: FetchError) -> Self {
        match error {
            FetchError::Upstream(message) => Self::Upstream(message),
            FetchError::NotInitialized => Self::NotInitialized,
        }
    }
}

/// Lists one kind from the upstream. The implementation (ac-proxy, E03-EN03-T06) sends
/// synthetic list requests **through the pipeline** and resolves once `CatalogCommit` has
/// applied the last page.
pub trait ListFetcher: Send + Sync {
    /// Fetches every page of `kind`. `meta` is the triggering request's `_meta`.
    fn refresh(
        &self,
        kind: ItemKind,
        meta: Option<Value>,
    ) -> BoxFuture<'static, Result<(), FetchError>>;
}

type SharedRefresh = Shared<BoxFuture<'static, Result<(), RefreshError>>>;

/// Refreshes one catalog; concurrent callers share one fetch per kind.
pub struct CatalogRefresher {
    fetcher: Arc<dyn ListFetcher>,
    catalog: CatalogHandle,
    inflight: Mutex<HashMap<ItemKind, SharedRefresh>>,
    timeout: Duration,
    /// Kinds with a re-verification loop running, and whether another `list_changed`
    /// arrived since its last refresh started.
    reverifying: Mutex<HashMap<ItemKind, bool>>,
    cooldown: Duration,
}

/// The minimum gap between two re-verifications of one kind (a `list_changed` storm
/// costs one refresh per gap, never more than one at a time).
pub const REVERIFY_COOLDOWN: Duration = Duration::from_millis(250);

impl fmt::Debug for CatalogRefresher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CatalogRefresher")
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl CatalogRefresher {
    /// A refresher for `catalog` with the default 10 s timeout.
    pub fn new(fetcher: Arc<dyn ListFetcher>, catalog: CatalogHandle) -> Self {
        Self {
            fetcher,
            catalog,
            inflight: Mutex::new(HashMap::new()),
            timeout: DEFAULT_TIMEOUT,
            reverifying: Mutex::new(HashMap::new()),
            cooldown: REVERIFY_COOLDOWN,
        }
    }

    /// The same refresher with another timeout.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The same refresher with another re-verification cooldown.
    #[must_use]
    pub fn with_cooldown(mut self, cooldown: Duration) -> Self {
        self.cooldown = cooldown;
        self
    }

    /// The catalog it refreshes.
    pub fn catalog(&self) -> &CatalogHandle {
        &self.catalog
    }

    /// Proactive re-verification after `list_changed` (plan §9.2): refreshes `kind` in
    /// the background right away, so the lock verifier sees the new list before the
    /// host re-lists. Pokes that arrive while a refresh runs (or during the cooldown
    /// after it) are coalesced into one trailing refresh. Without a Tokio runtime it
    /// only marks the kind stale.
    pub fn reverify(self: &Arc<Self>, kind: ItemKind, meta: Option<Value>) {
        self.catalog.write().mark_stale(kind);
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        {
            let mut running = self
                .reverifying
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(dirty) = running.get_mut(&kind) {
                *dirty = true;
                return;
            }
            running.insert(kind, false);
        }
        let this = Arc::clone(self);
        runtime.spawn(async move {
            loop {
                this.catalog.write().mark_stale(kind);
                let _ = this.ensure_fresh(kind, meta.clone()).await;
                tokio::time::sleep(this.cooldown).await;
                let mut running = this
                    .reverifying
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                match running.get_mut(&kind) {
                    Some(dirty) if *dirty => *dirty = false,
                    _ => {
                        running.remove(&kind);
                        return;
                    }
                }
            }
        });
    }

    /// Returns at once when `kind` is fresh. Otherwise joins the in-flight refresh of
    /// `kind`, or starts one; every waiter gets the same result.
    pub async fn ensure_fresh(
        &self,
        kind: ItemKind,
        meta: Option<Value>,
    ) -> Result<(), RefreshError> {
        if self.catalog.read().is_fresh(kind) {
            return Ok(());
        }
        let shared = {
            let mut inflight = self.inflight.lock().unwrap_or_else(PoisonError::into_inner);
            inflight
                .entry(kind)
                .or_insert_with(|| {
                    let fetch = self.fetcher.refresh(kind, meta);
                    let timeout = self.timeout;
                    async move {
                        match tokio::time::timeout(timeout, fetch).await {
                            Ok(result) => result.map_err(RefreshError::from),
                            Err(_) => Err(RefreshError::Timeout),
                        }
                    }
                    .boxed()
                    .shared()
                })
                .clone()
        };
        let result = shared.clone().await;
        {
            let mut inflight = self.inflight.lock().unwrap_or_else(PoisonError::into_inner);
            if inflight
                .get(&kind)
                .is_some_and(|current| current.ptr_eq(&shared))
            {
                inflight.remove(&kind);
            }
        }
        if result.is_err() {
            self.catalog.write().mark_stale(kind);
        }
        result
    }
}

/// What a frame needs to start a refresh check: the refresher and the operating mode.
#[derive(Clone, Debug)]
pub struct RefreshHandle {
    refresher: Arc<CatalogRefresher>,
    mode: PolicyMode,
}

/// The rule for blocked targets.
pub const RULE_BLOCKED: &str = "call_target_blocked";
/// The rule for a call to an item the policy hides.
pub const RULE_HIDDEN: &str = "call_target_hidden";
/// The rule for unlisted targets.
pub const RULE_UNLISTED: &str = "unknown_target";
/// The rule for failed refreshes.
pub const RULE_REFRESH: &str = "catalog_refresh_failed";

impl RefreshHandle {
    /// A handle for frames of a session in `mode`.
    pub fn new(refresher: Arc<CatalogRefresher>, mode: PolicyMode) -> Self {
        Self { refresher, mode }
    }

    /// See [`CatalogRefresher::reverify`].
    pub fn reverify(&self, kind: ItemKind, meta: Option<Value>) {
        self.refresher.reverify(kind, meta);
    }

    /// Spawns a task that refreshes `kind`, re-checks `key` and resolves to the verdict
    /// `CallTargetGuard` would have returned on a fresh catalog. Never resolves to
    /// `Allow` on failure. Without a Tokio runtime it resolves at once to a deny.
    pub fn spawn_check(
        &self,
        kind: ItemKind,
        key: String,
        meta: Option<Value>,
    ) -> oneshot::Receiver<Resolution> {
        let (tx, rx) = oneshot::channel();
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            let _ = tx.send(unavailable("no async runtime to refresh the catalog").into());
            return rx;
        };
        let refresher = self.refresher.clone();
        let mode = self.mode;
        runtime.spawn(async move {
            let resolution = match refresher.ensure_fresh(kind, meta).await {
                Ok(()) => {
                    let callable = refresher.catalog.read().is_callable_refreshed(kind, &key);
                    decide(&callable, &key, mode)
                }
                Err(error) => unavailable(&error.to_string()).into(),
            };
            let _ = tx.send(resolution);
        });
        rx
    }
}

fn unavailable(message: &str) -> Verdict {
    Verdict::deny(AcCode::UpstreamUnavailable, RULE_REFRESH, message)
}

/// Maps a definite catalog answer to a verdict (plan §9.1 CallTargetGuard table).
pub fn decide(callable: &Callable, key: &str, mode: PolicyMode) -> Resolution {
    match callable {
        Callable::Yes => Verdict::Allow.into(),
        Callable::No(NotCallable::Blocked(BlockReason::Hidden)) => Verdict::deny(
            AcCode::PolicyDenied,
            RULE_HIDDEN,
            format!("{key} is hidden by mcp-policy.yaml"),
        )
        .into(),
        Callable::No(NotCallable::Blocked(reason)) => Verdict::deny(
            AcCode::LockViolation,
            RULE_BLOCKED,
            format!("{key} is blocked: {reason}"),
        )
        .into(),
        Callable::No(NotCallable::NotListed) if mode == PolicyMode::Dev => Resolution {
            restart: None,
            verdict: Verdict::Allow,
            findings: vec![Finding::new(
                Layer::Floor,
                RULE_UNLISTED,
                Severity::Info,
                Action::Allowed,
                format!("{key} is not in the server's catalog (allowed in dev mode)"),
            )],
        },
        Callable::No(NotCallable::NotListed) => Verdict::deny(
            AcCode::PolicyDenied,
            RULE_UNLISTED,
            format!("{key} is not in the server's catalog"),
        )
        .into(),
        Callable::Unknown => unavailable("the catalog could not be refreshed").into(),
    }
}
