//! `HostOriginGuard` header checks.

use ac_proxy::http::guard::HostOriginGuard;
use axum::http::{HeaderMap, HeaderValue, header};

fn headers(host: Option<&str>, origin: Option<&str>) -> HeaderMap {
    let mut map = HeaderMap::new();
    if let Some(host) = host {
        map.insert(header::HOST, HeaderValue::from_str(host).unwrap());
    }
    if let Some(origin) = origin {
        map.insert(header::ORIGIN, HeaderValue::from_str(origin).unwrap());
    }
    map
}

#[test]
fn guard_checks_host_and_origin() {
    let guard = HostOriginGuard::loopback(6274);
    assert!(guard.check(&headers(Some("127.0.0.1:6274"), None)).is_ok());
    assert!(
        guard
            .check(&headers(
                Some("LOCALHOST:6274"),
                Some("http://localhost:6274")
            ))
            .is_ok()
    );
    assert!(
        guard
            .check(&headers(
                Some("127.0.0.1:6274"),
                Some("http://127.0.0.1:6274")
            ))
            .is_ok()
    );
    for (host, origin) in [
        (None, None),
        (Some("evil.example:6274"), None),
        (Some("127.0.0.1"), None),
        (Some("127.0.0.1:6275"), None),
        (Some("127.0.0.1:6274"), Some("http://evil.example")),
        (Some("127.0.0.1:6274"), Some("https://127.0.0.1:6274")),
        (Some("127.0.0.1:6274"), Some("null")),
        (
            Some("127.0.0.1:6274"),
            Some("http://127.0.0.1:6274.evil.example"),
        ),
    ] {
        assert!(
            guard.check(&headers(host, origin)).is_err(),
            "{host:?} {origin:?}"
        );
    }
}
