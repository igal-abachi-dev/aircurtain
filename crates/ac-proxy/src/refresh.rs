//! The session `ListFetcher` (plan §8.9, §15.10, §10 #35): cold-start catalog refreshes
//! are synthetic list requests sent **through the session**, so their replies pass the
//! server→host pipeline (`CatalogCommit` applies them) and never reach the host.

use std::sync::Arc;

use ac_engine::{
    Origin,
    catalog::{FetchError, ItemKind, ListFetcher},
};
use ac_proto::{Era, Kind, meta};
use futures::{FutureExt as _, future::BoxFuture};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

use crate::session::{ControlCmd, SessionShared, synthetic};

/// The most pages one refresh follows (a server looping on `nextCursor` can't pin us).
pub const MAX_PAGES: usize = 1_000;

/// Capabilities a synthetic request never advertises: the server must not ask us (the
/// proxy) to sample, elicit or list roots on the host's behalf.
const ASK_CAPABILITIES: [&str; 3] = ["sampling", "elicitation", "roots"];

/// Lists one kind through the session.
#[derive(Debug, Clone)]
pub struct SessionFetcher {
    ctl: mpsc::Sender<ControlCmd>,
    shared: Arc<SessionShared>,
}

impl SessionFetcher {
    /// A fetcher bound to a session's control channel and state.
    pub fn new(ctl: mpsc::Sender<ControlCmd>, shared: Arc<SessionShared>) -> Self {
        Self { ctl, shared }
    }
}

/// The `_meta` a modern synthetic request carries: the triggering request's (else the
/// latest seen) protocol version and client info, with the ask capabilities removed.
pub fn synthetic_meta(trigger: Option<&Value>, last: Option<&Value>) -> Option<Value> {
    let source = trigger
        .filter(|m| m.get(meta::PROTOCOL_VERSION).is_some())
        .or(last)?;
    let mut out = Map::new();
    for key in [meta::PROTOCOL_VERSION, meta::CLIENT_INFO] {
        if let Some(value) = source.get(key) {
            out.insert(key.to_owned(), value.clone());
        }
    }
    let mut caps = source
        .get(meta::CLIENT_CAPABILITIES)
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for key in ASK_CAPABILITIES {
        caps.remove(key);
    }
    out.insert(meta::CLIENT_CAPABILITIES.to_owned(), Value::Object(caps));
    Some(Value::Object(out))
}

impl ListFetcher for SessionFetcher {
    fn refresh(
        &self,
        kind: ItemKind,
        trigger_meta: Option<Value>,
    ) -> BoxFuture<'static, Result<(), FetchError>> {
        let ctl = self.ctl.clone();
        let state = self.shared.snapshot();
        async move {
            let meta = match &state.era {
                Era::Modern(_) => synthetic_meta(trigger_meta.as_ref(), state.last_meta.as_ref()),
                _ if !state.initialized => return Err(FetchError::NotInitialized),
                _ => None,
            };
            let method = kind.list_method();
            let mut cursor: Option<String> = None;
            for _ in 0..MAX_PAGES {
                let mut params = Map::new();
                if let Some(cursor) = &cursor {
                    params.insert("cursor".into(), Value::from(cursor.clone()));
                }
                if let Some(meta) = &meta {
                    params.insert("_meta".into(), meta.clone());
                }
                let request = json!({"method": method.as_str(), "params": params});
                let reply = synthetic(&ctl, request, Origin::Refresh, Vec::new())
                    .await
                    .map_err(|e| FetchError::Upstream(e.to_string()))?;
                let frame = reply
                    .response
                    .await
                    .map_err(|_| FetchError::Upstream("the list request was dropped".into()))?;
                if frame.kind() != &Kind::Response {
                    let message = frame
                        .error()
                        .and_then(|e| e.get("message"))
                        .and_then(Value::as_str)
                        .unwrap_or("error response");
                    return Err(FetchError::Upstream(format!(
                        "{}: {message}",
                        method.as_str()
                    )));
                }
                cursor = frame
                    .result()
                    .and_then(|r| r.get("nextCursor"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                if cursor.is_none() {
                    return Ok(());
                }
            }
            Err(FetchError::Upstream(format!(
                "{} returned more than {MAX_PAGES} pages",
                method.as_str()
            )))
        }
        .boxed()
    }
}
