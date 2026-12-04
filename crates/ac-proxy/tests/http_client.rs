//! The outbound client never follows redirects (threat #36).

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use ac_proxy::http::{ClientOpts, UpstreamError, build_client, client::reject_redirect};
use axum::{
    Router,
    http::{StatusCode, header},
    response::IntoResponse,
    routing::any,
};

async fn serve(router: Router) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    port
}

#[tokio::test]
async fn client_does_not_follow_redirects() {
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = hits.clone();
    let b = serve(Router::new().route(
        "/mcp",
        any(move || {
            let counter = counter.clone();
            async move {
                counter.fetch_add(1, Ordering::SeqCst);
                "{}"
            }
        }),
    ))
    .await;
    let target = format!("http://127.0.0.1:{b}/mcp");
    for status in [301u16, 302, 303, 307, 308] {
        let location = target.clone();
        let a = serve(Router::new().route(
            "/mcp",
            any(move || {
                let location = location.clone();
                async move {
                    (
                        StatusCode::from_u16(status).unwrap(),
                        [(header::LOCATION, location)],
                    )
                        .into_response()
                }
            }),
        ))
        .await;
        let client = build_client(ClientOpts::default()).unwrap();
        let response = client
            .post(format!("http://127.0.0.1:{a}/mcp"))
            .body("{}")
            .send()
            .await
            .unwrap();
        match reject_redirect(response) {
            Err(UpstreamError::Redirect {
                status: got,
                location,
            }) => {
                assert_eq!(got, status);
                assert_eq!(location, target);
            }
            other => panic!("{status}: {other:?}"),
        }
    }
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "the redirect target was never contacted"
    );
    let message = UpstreamError::Redirect {
        status: 307,
        location: target,
    }
    .to_string();
    assert!(
        message.contains("aircurtain never follows redirects"),
        "{message}"
    );
}
