//! `/api/v1/stream`: the WebSocket. The browser can't send an `Authorization` header on
//! an upgrade, so the first message must be `{"type":"auth","token":"…"}` within 5 s,
//! else the socket is closed with code 4401.

use std::time::Duration;

use axum::{
    extract::{
        State, WebSocketUpgrade,
        ws::{CloseFrame, Message, WebSocket},
    },
    response::Response,
};
use serde_json::Value;

use crate::{security::token_matches, server::AppState};

/// How long the client has to authenticate.
pub const AUTH_TIMEOUT: Duration = Duration::from_secs(5);
/// The close code for a failed authentication.
pub const CLOSE_UNAUTHORIZED: u16 = 4401;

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
    let _ = socket
        .send(Message::Text(r#"{"type":"ready"}"#.into()))
        .await;
    // Until the live stream (WsHub) is attached, keep the socket open and answer
    // nothing; the client closes when it is done.
    while let Some(Ok(message)) = socket.recv().await {
        if matches!(message, Message::Close(_)) {
            break;
        }
    }
}
