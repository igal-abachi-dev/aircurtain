//! A hub on an ephemeral port and a tiny HTTP client.
#![allow(dead_code)]

use std::{collections::HashMap, net::SocketAddr, time::Duration};

use ac_api::{AppState, bind_hub, router, serve};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub mod data;

pub struct Hub {
    pub addr: SocketAddr,
    pub state: AppState,
    pub stop: Option<tokio::sync::oneshot::Sender<()>>,
}

pub async fn start() -> Hub {
    start_with(ac_api::assets::AssetSource::Embedded).await
}

pub async fn start_with(assets: ac_api::assets::AssetSource) -> Hub {
    start_state(|port| AppState::new(port).with_assets(assets)).await
}

/// A hub whose state `build` makes from the bound port.
pub async fn start_state(build: impl FnOnce(u16) -> AppState) -> Hub {
    // Port 0 is never "in use", so this binds an ephemeral port on the first try.
    let (listener, port) = bind_hub(0).unwrap();
    let state = build(port);
    let (stop, stopped) = tokio::sync::oneshot::channel();
    tokio::spawn(serve(listener, router(state.clone()), async move {
        let _ = stopped.await;
    }));
    Hub {
        addr: SocketAddr::from(([127, 0, 0, 1], port)),
        state,
        stop: Some(stop),
    }
}

pub struct Reply {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: String,
}

/// Sends one raw request; `extra` lines are added as headers.
pub async fn request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    host: &str,
    extra: &[(&str, &str)],
) -> Reply {
    request_body(addr, method, path, host, extra, "").await
}

/// [`request`] with a body.
pub async fn request_body(
    addr: SocketAddr,
    method: &str,
    path: &str,
    host: &str,
    extra: &[(&str, &str)],
    body: &str,
) -> Reply {
    let mut text = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n");
    for (name, value) in extra {
        text.push_str(&format!("{name}: {value}\r\n"));
    }
    if !body.is_empty() {
        text.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    text.push_str("\r\n");
    text.push_str(body);
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    stream.write_all(text.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut raw))
        .await
        .unwrap()
        .unwrap();
    let raw = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap();
    let mut lines = head.lines();
    let status = lines
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    Reply {
        status,
        headers,
        body: body.to_owned(),
    }
}

pub fn host(hub: &Hub) -> String {
    format!("127.0.0.1:{}", hub.addr.port())
}
