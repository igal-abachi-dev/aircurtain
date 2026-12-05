//! A local mock LLM endpoint: answers each POST with the next scripted response (the last
//! one repeats) and records what it received. No real network.

#![allow(
    dead_code,
    reason = "shared by several test binaries; each uses a subset"
)]

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

use axum::{
    Router,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::post,
};
use serde_json::Value;

/// One scripted answer: status, extra headers, body.
#[derive(Clone, Debug)]
pub struct Scripted {
    pub status: u16,
    pub headers: Vec<(&'static str, &'static str)>,
    pub body: String,
}

/// A recorded fixture under `testdata/llm/`.
pub fn fixture(rel: &str) -> String {
    std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("testdata/llm")
            .join(rel),
    )
    .unwrap()
}

/// 200 with a fixture.
pub fn ok(rel: &str) -> Scripted {
    Scripted {
        status: 200,
        headers: Vec::new(),
        body: fixture(rel),
    }
}

/// What the mock saw.
pub type Seen = Arc<Mutex<Vec<(HeaderMap, Value)>>>;

/// Serves `path`; returns the base URL and the recorded requests.
pub async fn serve(path: &'static str, script: Vec<Scripted>) -> (String, Seen) {
    let seen: Seen = Arc::default();
    let queue = Arc::new(Mutex::new(VecDeque::from(script)));
    let app = Router::new().route(
        path,
        post({
            let seen = seen.clone();
            move |headers: HeaderMap, body: String| {
                let seen = seen.clone();
                let queue = queue.clone();
                async move {
                    seen.lock()
                        .unwrap()
                        .push((headers, serde_json::from_str(&body).unwrap()));
                    let next = {
                        let mut queue = queue.lock().unwrap();
                        if queue.len() > 1 {
                            queue.pop_front().unwrap()
                        } else {
                            queue.front().cloned().unwrap()
                        }
                    };
                    let mut response = (
                        StatusCode::from_u16(next.status).unwrap(),
                        [("content-type", "application/json")],
                        next.body,
                    )
                        .into_response();
                    for (name, value) in next.headers {
                        response.headers_mut().insert(name, value.parse().unwrap());
                    }
                    response
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, seen)
}
