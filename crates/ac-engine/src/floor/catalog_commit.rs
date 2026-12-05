//! `CatalogCommit` (plan §4.4, §8.9): publishes list results into the catalog. It runs in
//! FloorPost, after the lock verifier and policy have seen the page, so the call-target
//! allowlist only ever contains what the host was actually shown.

use ac_proto::{Method, event::ServerResult, meta::ResultType};
use serde_json::Value;

use crate::{FrameCtx, Hook, Interceptor, Interest, Stage, Verdict, catalog::ItemKind};

/// Feeds list pages (and list-shaped `server/discover` results) into the catalog.
#[derive(Clone, Copy, Debug, Default)]
pub struct CatalogCommit;

fn ttl_ms(result: &Value) -> Option<u64> {
    result.get("ttlMs").and_then(Value::as_u64)
}

impl Interceptor for CatalogCommit {
    fn name(&self) -> &'static str {
        "catalog_commit"
    }

    fn stage(&self) -> Stage {
        Stage::FloorPost
    }

    fn interest(&self) -> Interest {
        Interest::hooks(Hook::ServerResult).methods(
            ItemKind::ALL
                .into_iter()
                .map(ItemKind::list_method)
                .chain([Method::ServerDiscover]),
        )
    }

    fn on_server_result(&self, cx: &mut FrameCtx, ev: &ServerResult<'_>) -> Verdict {
        let Some(result) = ev.result else {
            return Verdict::Allow; // error responses list nothing
        };
        if ev.result_type != ResultType::Complete {
            return Verdict::Allow;
        }
        let method = ev
            .for_method
            .clone()
            .or_else(|| cx.correlated.as_ref().map(|p| p.method.clone()));
        let Some(method) = method else {
            return Verdict::Allow;
        };
        let ttl = ttl_ms(result);
        let mut catalog = cx.catalog.write();
        if !cx.virtual_pages.is_empty() {
            // Policy mode: commit the verified upstream items and the policy's hiding.
            let first = cx.correlated.as_ref().is_none_or(|p| p.cursor.is_none());
            let last = result.get("nextCursor").is_none_or(Value::is_null);
            let discover = method == Method::ServerDiscover;
            for page in &cx.virtual_pages {
                let (first, last) = if discover {
                    (true, true)
                } else {
                    (first, last)
                };
                if catalog.commit_virtual(page, first, last).is_some() || discover {
                    catalog.mark_fresh(page.kind, ttl);
                }
            }
            return Verdict::Allow;
        }
        if let Some(kind) = ItemKind::from_list_method(&method) {
            let items = result
                .get(kind.result_field())
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice);
            let first = cx.correlated.as_ref().is_none_or(|p| p.cursor.is_none());
            let last = result.get("nextCursor").is_none_or(Value::is_null);
            if catalog.commit_page(kind, items, first, last).is_some() {
                catalog.mark_fresh(kind, ttl);
            }
        } else if method == Method::ServerDiscover {
            // A discover result that inlines complete lists counts as a full listing.
            for kind in ItemKind::ALL {
                if let Some(items) = result.get(kind.result_field()).and_then(Value::as_array) {
                    catalog.commit_page(kind, items, true, true);
                    catalog.mark_fresh(kind, ttl);
                }
            }
        }
        Verdict::Allow
    }
}
