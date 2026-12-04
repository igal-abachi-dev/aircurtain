//! `/api/v1/stream`: the live feed (plan §4.6 "Live feed", §12.2 "WS").
//!
//! The browser can't send an `Authorization` header on an upgrade, so the first message
//! must be `{"type":"auth","token":"…"}` within 5 s, else the socket is closed with code
//! 4401. Then the hub sends `ready`, and the client sends
//! `{"type":"subscribe","session":…|null,"since":<id>|null}`: stored frames above
//! `since` come first, then `{"type":"subscribed","last":<id>}`, then live events for
//! that session (or all).
//!
//! [`WsHub`] fans events out on one `broadcast` channel fed by two sources:
//! - [`WsHub::publish`]: events of the hub's own process (sessions, holds, catalog,
//!   policy reloads);
//! - [`WsHub::spawn_tail`]: a 75 ms `DbTail` poller that turns new `frames` rows, from
//!   this or any other process writing the same database, into frame events.
//!
//! Each client de-duplicates frames by id (the last 4096). A client that falls behind
//! the channel gets `{"type":"dropped","n":n}`, then a DB re-read from its last frame.

use std::{
    collections::{HashSet, VecDeque},
    fmt,
    sync::Arc,
    time::Duration,
};

use ac_store::{FrameRow, Store};
use axum::{
    extract::{
        State, WebSocketUpgrade,
        ws::{CloseFrame, Message, WebSocket},
    },
    response::Response,
};
use serde_json::Value;
use tokio::{sync::broadcast, task::JoinHandle};

use crate::{
    dto::{FrameRowDto, WsClientMessage, WsEvent},
    security::token_matches,
    server::AppState,
};

/// How long the client has to authenticate.
pub const AUTH_TIMEOUT: Duration = Duration::from_secs(5);
/// The close code for a failed authentication.
pub const CLOSE_UNAUTHORIZED: u16 = 4401;
/// The broadcast channel's capacity.
pub const EVENT_CAPACITY: usize = 1024;
/// How often the DB tail polls.
pub const TAIL_PERIOD: Duration = Duration::from_millis(75);
/// Frame ids each client remembers for de-duplication.
pub const DEDUP_WINDOW: usize = 4096;
/// Rows read per DB query (tail and backlog).
const PAGE: usize = 500;

/// The live event fan-out.
#[derive(Clone)]
pub struct WsHub {
    tx: broadcast::Sender<WsEvent>,
}

impl fmt::Debug for WsHub {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WsHub")
            .field("receivers", &self.tx.receiver_count())
            .finish()
    }
}

impl WsHub {
    /// A hub whose channel holds `capacity` events per slow client.
    pub fn new(capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity.max(1));
        Self { tx }
    }

    /// Sends an event to every subscribed client (dropped when nobody listens).
    pub fn publish(&self, event: WsEvent) {
        let _ = self.tx.send(event);
    }

    /// A new receiver.
    pub fn subscribe(&self) -> broadcast::Receiver<WsEvent> {
        self.tx.subscribe()
    }

    /// Starts the DB tail: every `period`, frames newer than the last seen id (starting
    /// at the newest row now) are published as frame events.
    pub fn spawn_tail(&self, store: Arc<Store>, period: Duration) -> JoinHandle<()> {
        let hub = self.clone();
        tokio::spawn(async move {
            let mut cursor = read(&store, |s| s.max_frame_id()).await.unwrap_or(0);
            let mut tick = tokio::time::interval(period);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                loop {
                    let since = cursor;
                    let Some(rows) = read(&store, move |s| s.frames_since(since, PAGE)).await
                    else {
                        break;
                    };
                    let full = rows.len() == PAGE;
                    for row in rows {
                        cursor = cursor.max(row.id);
                        hub.publish(WsEvent::Frame { frame: row.into() });
                    }
                    if !full {
                        break;
                    }
                }
            }
        })
    }
}

/// Runs a store query on the blocking pool; `None` (logged) on failure.
async fn read<T: Send + 'static>(
    store: &Arc<Store>,
    query: impl FnOnce(&Store) -> Result<T, ac_store::StoreError> + Send + 'static,
) -> Option<T> {
    let store = store.clone();
    match tokio::task::spawn_blocking(move || query(&store)).await {
        Ok(Ok(value)) => Some(value),
        Ok(Err(error)) => {
            eprintln!("aircurtain-api: live feed query failed: {error}");
            None
        }
        Err(_) => None,
    }
}

/// The upgrade handler.
pub async fn stream(State(state): State<AppState>, upgrade: WebSocketUpgrade) -> Response {
    upgrade.on_upgrade(move |socket| session(socket, state))
}

/// Waits for the auth message; true when it carried the right token.
pub async fn authenticate(socket: &mut WebSocket, token: &str) -> bool {
    let first = tokio::time::timeout(AUTH_TIMEOUT, socket.recv()).await;
    let Ok(Some(Ok(Message::Text(text)))) = first else {
        return false;
    };
    let Ok(message) = serde_json::from_str::<Value>(&text) else {
        return false;
    };
    message.get("type").and_then(Value::as_str) == Some("auth")
        && message
            .get("token")
            .and_then(Value::as_str)
            .is_some_and(|presented| token_matches(presented, token))
}

/// One client's subscription.
struct Subscription {
    session: Option<String>,
    /// The highest frame id considered (the resync cursor).
    last: i64,
    seen: VecDeque<i64>,
    seen_set: HashSet<i64>,
}

impl Subscription {
    fn new(session: Option<String>, last: i64) -> Self {
        Self {
            session,
            last,
            seen: VecDeque::with_capacity(DEDUP_WINDOW),
            seen_set: HashSet::with_capacity(DEDUP_WINDOW),
        }
    }

    fn wants(&self, event: &WsEvent) -> bool {
        match (&self.session, event.session_id()) {
            (Some(wanted), Some(actual)) => wanted == actual,
            _ => true,
        }
    }

    /// Records a frame id; false when it was already sent.
    fn first_sight(&mut self, id: i64) -> bool {
        self.last = self.last.max(id);
        if !self.seen_set.insert(id) {
            return false;
        }
        self.seen.push_back(id);
        if self.seen.len() > DEDUP_WINDOW
            && let Some(old) = self.seen.pop_front()
        {
            self.seen_set.remove(&old);
        }
        true
    }
}

async fn send(socket: &mut WebSocket, event: &WsEvent) -> bool {
    let Ok(text) = serde_json::to_string(event) else {
        return true;
    };
    socket.send(Message::Text(text.into())).await.is_ok()
}

/// Sends one event if the subscription wants it (frames once).
async fn deliver(socket: &mut WebSocket, sub: &mut Subscription, event: WsEvent) -> bool {
    if let WsEvent::Frame { frame } = &event
        && !sub.first_sight(frame.id)
    {
        return true;
    }
    if !sub.wants(&event) {
        return true;
    }
    send(socket, &event).await
}

/// Sends stored frames above `sub.last`, page by page.
async fn backlog(
    socket: &mut WebSocket,
    store: Option<&Arc<Store>>,
    sub: &mut Subscription,
) -> bool {
    let Some(store) = store else {
        return true;
    };
    loop {
        let since = sub.last;
        let Some(rows): Option<Vec<FrameRow>> =
            read(store, move |s| s.frames_since(since, PAGE)).await
        else {
            return true;
        };
        let full = rows.len() == PAGE;
        for row in rows {
            let event = WsEvent::Frame {
                frame: FrameRowDto::from(row),
            };
            if !deliver(socket, sub, event).await {
                return false;
            }
        }
        if !full {
            return true;
        }
    }
}

async fn session(mut socket: WebSocket, state: AppState) {
    if !authenticate(&mut socket, &state.token).await {
        let _ = socket
            .send(Message::Close(Some(CloseFrame {
                code: CLOSE_UNAUTHORIZED,
                reason: "unauthorized".into(),
            })))
            .await;
        return;
    }
    if !send(&mut socket, &WsEvent::Ready).await {
        return;
    }
    let mut events = state.hub.subscribe();
    let mut sub: Option<Subscription> = None;
    loop {
        tokio::select! {
            message = socket.recv() => match message {
                Some(Ok(Message::Text(text))) => {
                    let Ok(WsClientMessage::Subscribe { session, since }) =
                        serde_json::from_str::<WsClientMessage>(&text)
                    else {
                        continue;
                    };
                    // Subscribe before reading the backlog so nothing falls in between;
                    // the overlap is removed by the frame-id de-duplication.
                    events = state.hub.subscribe();
                    let start = match since {
                        Some(since) => since,
                        None => match &state.store {
                            Some(store) => read(store, |s| s.max_frame_id()).await.unwrap_or(0),
                            None => 0,
                        },
                    };
                    let mut fresh = Subscription::new(session, start);
                    if !backlog(&mut socket, state.store.as_ref(), &mut fresh).await
                        || !send(&mut socket, &WsEvent::Subscribed { last: fresh.last }).await
                    {
                        return;
                    }
                    sub = Some(fresh);
                }
                Some(Ok(Message::Close(_)) | Err(_)) | None => return,
                Some(Ok(_)) => {}
            },
            event = events.recv(), if sub.is_some() => {
                let Some(current) = sub.as_mut() else { continue };
                match event {
                    Ok(event) => {
                        if !deliver(&mut socket, current, event).await {
                            return;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        if !send(&mut socket, &WsEvent::Dropped { n }).await
                            || !backlog(&mut socket, state.store.as_ref(), current).await
                        {
                            return;
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        }
    }
}
