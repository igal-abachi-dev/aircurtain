//! `CatalogRefresher`: single-flight, timeout and error propagation (plan §8.9).

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use ac_engine::catalog::{
    CatalogHandle, CatalogRefresher, FetchError, ItemKind, ListFetcher, RefreshError,
};
use futures::{FutureExt as _, future::BoxFuture};
use serde_json::{Value, json};

/// Counts calls; after `delay`, either lists `tools` into the catalog or fails.
struct FakeFetcher {
    calls: AtomicUsize,
    delay: Duration,
    fail: Option<FetchError>,
    catalog: CatalogHandle,
}

impl ListFetcher for FakeFetcher {
    fn refresh(
        &self,
        kind: ItemKind,
        _meta: Option<Value>,
    ) -> BoxFuture<'static, Result<(), FetchError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let delay = self.delay;
        let fail = self.fail.clone();
        let catalog = self.catalog.clone();
        async move {
            tokio::time::sleep(delay).await;
            if let Some(error) = fail {
                return Err(error);
            }
            let mut state = catalog.write();
            state.commit_page(kind, &[json!({"name": "echo"})], true, true);
            state.mark_fresh(kind, None);
            Ok(())
        }
        .boxed()
    }
}

fn setup(delay: Duration, fail: Option<FetchError>) -> (Arc<FakeFetcher>, Arc<CatalogRefresher>) {
    let catalog = CatalogHandle::default();
    let fetcher = Arc::new(FakeFetcher {
        calls: AtomicUsize::new(0),
        delay,
        fail,
        catalog: catalog.clone(),
    });
    let refresher = Arc::new(CatalogRefresher::new(fetcher.clone(), catalog));
    (fetcher, refresher)
}

async fn burst(refresher: &Arc<CatalogRefresher>, n: usize) -> Vec<Result<(), RefreshError>> {
    let tasks: Vec<_> = (0..n)
        .map(|_| {
            let refresher = refresher.clone();
            tokio::spawn(async move { refresher.ensure_fresh(ItemKind::Tool, None).await })
        })
        .collect();
    let mut out = Vec::new();
    for task in tasks {
        out.push(task.await.unwrap());
    }
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_ensure_fresh_calls_fetch_once() {
    let (fetcher, refresher) = setup(Duration::from_millis(50), None);
    let results = burst(&refresher, 10).await;
    assert!(results.iter().all(Result::is_ok), "{results:?}");
    assert_eq!(fetcher.calls.load(Ordering::SeqCst), 1);
    // Fresh now: no further fetch.
    refresher.ensure_fresh(ItemKind::Tool, None).await.unwrap();
    assert_eq!(fetcher.calls.load(Ordering::SeqCst), 1);
    // Another kind refreshes separately.
    refresher
        .ensure_fresh(ItemKind::Prompt, None)
        .await
        .unwrap();
    assert_eq!(fetcher.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn refresh_timeout_returns_error() {
    let (fetcher, refresher) = setup(Duration::from_secs(60), None);
    let refresher = Arc::new(
        Arc::try_unwrap(refresher)
            .unwrap()
            .with_timeout(Duration::from_secs(10)),
    );
    let result = refresher.ensure_fresh(ItemKind::Tool, None).await;
    assert_eq!(result, Err(RefreshError::Timeout));
    assert_eq!(fetcher.calls.load(Ordering::SeqCst), 1);
    // The failed entry is gone: the next call tries again.
    let _ = refresher.ensure_fresh(ItemKind::Tool, None).await;
    assert_eq!(fetcher.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn refresh_error_propagates_to_all_waiters() {
    let (fetcher, refresher) = setup(
        Duration::from_millis(50),
        Some(FetchError::Upstream("child exited".into())),
    );
    let results = burst(&refresher, 10).await;
    assert_eq!(fetcher.calls.load(Ordering::SeqCst), 1);
    for result in results {
        assert_eq!(result, Err(RefreshError::Upstream("child exited".into())));
    }
    assert!(!refresher.catalog().read().is_fresh(ItemKind::Tool));
}
