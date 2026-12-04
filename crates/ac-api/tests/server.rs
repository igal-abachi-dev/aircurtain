//! Binding with fallback, `hub.json`, `/api/v1/health`.

#[path = "support.rs"]
mod support;

use std::{
    io,
    sync::atomic::{AtomicUsize, Ordering},
};

use ac_api::{
    HubInfo, bind_hub, bind_hub_with, find_hub, read_hub_file, remove_hub_file, write_hub_file,
};

#[test]
fn bind_falls_back_when_port_taken() {
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let (_listener, bound) = bind_hub(port).unwrap();
        assert!(bound > port && bound <= port + 10, "{bound}");
    });
}

#[test]
fn bind_falls_back_on_permission_denied() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let calls = AtomicUsize::new(0);
        let (_listener, _port) = bind_hub_with(6274, |addr| {
            let n = calls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(
                usize::from(addr.port() - 6274),
                n,
                "ports are tried in order"
            );
            if n < 2 {
                // Windows reports reserved ranges as os error 10013.
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            } else {
                std::net::TcpListener::bind("127.0.0.1:0")
            }
        })
        .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        // Every port refused: the error lists all eleven.
        let error =
            bind_hub_with(6274, |_| Err(io::Error::from(io::ErrorKind::AddrInUse))).unwrap_err();
        assert_eq!(error.tried, (6274..=6284).collect::<Vec<_>>());
        // Any other error stops at once.
        let error = bind_hub_with(6274, |_| Err(io::Error::other("boom"))).unwrap_err();
        assert_eq!(error.tried, [6274]);
    });
}

#[tokio::test]
async fn health_identifies_hub() {
    let hub = support::start().await;
    let reply =
        support::request(hub.addr, "GET", "/api/v1/health", &support::host(&hub), &[]).await;
    assert_eq!(reply.status, 200, "no token needed");
    let body: serde_json::Value = serde_json::from_str(&reply.body).unwrap();
    assert_eq!(body["name"], "aircurtain");
    assert_eq!(body["pid"], std::process::id());
    let dir = tempfile::tempdir().unwrap();
    assert!(find_hub(dir.path()).await.is_none(), "no hub.json");
    let info = HubInfo {
        port: hub.addr.port(),
        pid: std::process::id(),
        started_at: 1,
        version: "x".into(),
    };
    write_hub_file(dir.path(), &info).unwrap();
    assert_eq!(find_hub(dir.path()).await, Some(info.clone()));
    // A stale file pointing at a dead port is not a hub.
    let free = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    write_hub_file(dir.path(), &HubInfo { port: free, ..info }).unwrap();
    assert!(find_hub(dir.path()).await.is_none());
}

#[test]
fn hub_json_written_and_removed() {
    let dir = tempfile::tempdir().unwrap();
    let info = HubInfo {
        port: 6274,
        pid: 4242,
        started_at: 7,
        version: "0.1.0".into(),
    };
    write_hub_file(dir.path(), &info).unwrap();
    assert_eq!(read_hub_file(dir.path()), Some(info));
    assert!(
        !remove_hub_file(dir.path(), 1),
        "another process's file stays"
    );
    assert!(read_hub_file(dir.path()).is_some());
    assert!(remove_hub_file(dir.path(), 4242));
    assert!(read_hub_file(dir.path()).is_none());
}
