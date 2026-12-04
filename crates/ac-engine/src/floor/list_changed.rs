//! `ListChangedWatcher` (plan §9.2 "Every path is verified", §15.4, §10 #2): on a
//! server's `*/list_changed` the kind goes stale and a background re-list starts, which
//! runs through the lock verifier, so a rug pull raises its alert before the host even
//! re-lists. The notification itself is forwarded unchanged.

use ac_proto::{Method, event::Notification};

use crate::{FrameCtx, Hook, Interceptor, Interest, Stage, Verdict, catalog::ItemKind};

/// Re-verifies a kind when the server says its list changed.
#[derive(Clone, Copy, Debug, Default)]
pub struct ListChangedWatcher;

/// The kind a `list_changed` notification is about.
pub fn changed_kind(method: &Method) -> Option<ItemKind> {
    match method {
        Method::ToolsListChanged => Some(ItemKind::Tool),
        Method::PromptsListChanged => Some(ItemKind::Prompt),
        Method::ResourcesListChanged => Some(ItemKind::Resource),
        _ => None,
    }
}

impl Interceptor for ListChangedWatcher {
    fn name(&self) -> &'static str {
        "list_changed_watcher"
    }

    fn stage(&self) -> Stage {
        Stage::FloorPre
    }

    fn interest(&self) -> Interest {
        Interest::hooks(Hook::Notification).methods([
            Method::ToolsListChanged,
            Method::PromptsListChanged,
            Method::ResourcesListChanged,
        ])
    }

    fn on_notification(&self, cx: &mut FrameCtx, ev: &Notification<'_>) -> Verdict {
        let Some(kind) = changed_kind(ev.method) else {
            return Verdict::Allow;
        };
        match &cx.refresh {
            // The synthetic list copies the session's last host `_meta` (modern era).
            Some(refresh) => refresh.reverify(kind, None),
            None => cx.catalog.write().mark_stale(kind),
        }
        Verdict::Allow
    }
}
