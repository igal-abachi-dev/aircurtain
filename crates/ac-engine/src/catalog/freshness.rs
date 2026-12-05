//! Freshness: `Cold → Fresh(until) → Stale` (plan §8.9). `Unknown` is never `No`.

use std::{
    fmt,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use super::state::BlockReason;

/// The default cap on how long a listed catalog is trusted.
pub const DEFAULT_MAX_AGE: Duration = Duration::from_secs(5 * 60);

/// How current one kind of the catalog is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Freshness {
    /// Never listed.
    #[default]
    Cold,
    /// Listed; trusted until `until`.
    Fresh {
        /// The deadline.
        until: Instant,
    },
    /// A `list_changed` arrived or a refresh failed.
    Stale,
}

/// Whether a call target may be called.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Callable {
    /// Listed and visible.
    Yes,
    /// Definitely not.
    No(NotCallable),
    /// The catalog is cold, stale or expired: refresh first. **Never treat as `No`.**
    Unknown,
}

/// Why a target isn't callable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotCallable {
    /// Listed upstream but withheld.
    Blocked(BlockReason),
    /// Not listed at all.
    NotListed,
}

/// A time source, injectable for tests.
pub trait Clock: Send + Sync + fmt::Debug {
    /// The current instant.
    fn now(&self) -> Instant;
}

/// The real monotonic clock.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// A manually advanced clock for tests.
#[derive(Debug)]
pub struct FakeClock(Mutex<Instant>);

impl FakeClock {
    /// A clock frozen at the current instant.
    pub fn new() -> Self {
        Self(Mutex::new(Instant::now()))
    }

    /// Moves the clock forward.
    pub fn advance(&self, by: Duration) {
        let mut now = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        *now += by;
    }
}

impl Default for FakeClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Instant {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// `now + min(ttl or max_age, max_age)`.
pub fn fresh_until(now: Instant, ttl_ms: Option<u64>, max_age: Duration) -> Instant {
    let ttl = ttl_ms.map_or(max_age, Duration::from_millis).min(max_age);
    now + ttl
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::catalog::{
        CatalogState,
        state::{ItemKind, virtualize_identity},
    };

    fn state(clock: &Arc<FakeClock>) -> CatalogState {
        CatalogState::with_clock(clock.clone())
    }

    fn list(state: &mut CatalogState, names: &[&str]) {
        let items: Vec<_> = names.iter().map(|name| json!({"name": name})).collect();
        state.commit_page(ItemKind::Tool, &items, true, true);
    }

    /// `ttlMs: 0` (the Python SDK's default): expired at once for the fast path, but a
    /// call that awaited the refresh is answered from it; an invalidation still wins.
    #[test]
    fn ttl_zero_is_answered_after_a_refresh() {
        let clock = Arc::new(FakeClock::new());
        let mut state = state(&clock);
        list(&mut state, &["echo"]);
        state.mark_fresh(ItemKind::Tool, Some(0));
        assert!(!state.is_fresh(ItemKind::Tool));
        assert_eq!(state.is_callable(ItemKind::Tool, "echo"), Callable::Unknown);
        assert_eq!(
            state.is_callable_refreshed(ItemKind::Tool, "echo"),
            Callable::Yes
        );
        assert_eq!(
            state.is_callable_refreshed(ItemKind::Tool, "other"),
            Callable::No(NotCallable::NotListed)
        );
        state.mark_stale(ItemKind::Tool);
        assert_eq!(
            state.is_callable_refreshed(ItemKind::Tool, "echo"),
            Callable::Unknown
        );
        let cold = CatalogState::with_clock(clock.clone());
        assert_eq!(
            cold.is_callable_refreshed(ItemKind::Tool, "echo"),
            Callable::Unknown
        );
    }

    #[test]
    fn cold_catalog_is_unknown() {
        let clock = Arc::new(FakeClock::new());
        let state = state(&clock);
        assert_eq!(state.freshness(ItemKind::Tool), Freshness::Cold);
        assert_eq!(state.is_callable(ItemKind::Tool, "echo"), Callable::Unknown);
    }

    #[test]
    fn expired_catalog_is_unknown() {
        let clock = Arc::new(FakeClock::new());
        let mut state = state(&clock);
        list(&mut state, &["echo"]);
        state.mark_fresh(ItemKind::Tool, Some(1_000));
        assert_eq!(state.is_callable(ItemKind::Tool, "echo"), Callable::Yes);
        clock.advance(Duration::from_millis(1_001));
        assert_eq!(state.is_callable(ItemKind::Tool, "echo"), Callable::Unknown);
        assert!(!state.is_fresh(ItemKind::Tool));

        state.mark_fresh(ItemKind::Tool, None);
        state.mark_stale(ItemKind::Tool);
        assert_eq!(state.freshness(ItemKind::Tool), Freshness::Stale);
        assert_eq!(state.is_callable(ItemKind::Tool, "echo"), Callable::Unknown);
    }

    #[test]
    fn fresh_catalog_answers_yes_no() {
        let clock = Arc::new(FakeClock::new());
        let mut state = state(&clock);
        list(&mut state, &["echo", "exec"]);
        state.mark_fresh(ItemKind::Tool, None);
        let mut virtual_ = virtualize_identity(&state.upstream);
        virtual_
            .visible
            .shift_remove(&(ItemKind::Tool, "exec".to_owned()));
        virtual_.blocked.insert(
            (ItemKind::Tool, "exec".to_owned()),
            BlockReason::LockMismatch {
                fields_changed: vec!["description".into()],
            },
        );
        state.virtual_ = virtual_;
        assert_eq!(state.is_callable(ItemKind::Tool, "echo"), Callable::Yes);
        assert_eq!(
            state.is_callable(ItemKind::Tool, "exec"),
            Callable::No(NotCallable::Blocked(BlockReason::LockMismatch {
                fields_changed: vec!["description".into()]
            }))
        );
        assert_eq!(
            state.is_callable(ItemKind::Tool, "nope"),
            Callable::No(NotCallable::NotListed)
        );
        // Freshness is per kind: prompts are still cold.
        assert_eq!(
            state.is_callable(ItemKind::Prompt, "echo"),
            Callable::Unknown
        );
    }

    #[test]
    fn ttl_capped_by_max_age() {
        let now = Instant::now();
        let max = Duration::from_secs(300);
        assert_eq!(
            fresh_until(now, Some(60_000), max),
            now + Duration::from_secs(60)
        );
        assert_eq!(fresh_until(now, Some(3_600_000), max), now + max);
        assert_eq!(fresh_until(now, None, max), now + max);
        assert_eq!(fresh_until(now, Some(0), max), now);

        let clock = Arc::new(FakeClock::new());
        let mut state = state(&clock);
        state.max_age = Duration::from_secs(10);
        state.mark_fresh(ItemKind::Tool, Some(60_000));
        assert_eq!(
            state.freshness(ItemKind::Tool),
            Freshness::Fresh {
                until: clock.now() + Duration::from_secs(10)
            }
        );
    }
}
