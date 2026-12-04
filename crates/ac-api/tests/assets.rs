//! The embedded SPA: files, fallback, caching, the placeholder build.

mod support;

use ac_api::assets::AssetSource;

fn dist() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.html"),
        "<!doctype html><title>optics</title>",
    )
    .unwrap();
    std::fs::create_dir(dir.path().join("assets")).unwrap();
    std::fs::write(
        dir.path().join("assets").join("app-3f9a1c.js"),
        "console.log(1)",
    )
    .unwrap();
    std::fs::write(dir.path().join("favicon.svg"), "<svg/>").unwrap();
    dir
}

#[tokio::test]
async fn serves_index_and_assets() {
    let dir = dist();
    let hub = support::start_with(AssetSource::Dir(dir.path().to_owned())).await;
    let host = support::host(&hub);
    let index = support::request(hub.addr, "GET", "/", &host, &[]).await;
    assert_eq!(index.status, 200, "no token for the SPA");
    assert!(index.body.contains("optics"));
    assert!(index.headers["content-type"].starts_with("text/html"));
    assert_eq!(index.headers["cache-control"], "no-cache");
    let js = support::request(hub.addr, "GET", "/assets/app-3f9a1c.js", &host, &[]).await;
    assert_eq!(js.status, 200);
    assert!(
        js.headers["content-type"].contains("javascript"),
        "{:?}",
        js.headers
    );
    assert_eq!(
        js.headers["cache-control"],
        "public, max-age=31536000, immutable"
    );
    let svg = support::request(hub.addr, "GET", "/favicon.svg", &host, &[]).await;
    assert_eq!(svg.headers["content-type"], "image/svg+xml");
    let missing = support::request(hub.addr, "GET", "/assets/gone-000.js", &host, &[]).await;
    assert_eq!(missing.status, 404);
    let traversal = support::request(hub.addr, "GET", "/../Cargo.toml", &host, &[]).await;
    assert_ne!(
        traversal.body,
        std::fs::read_to_string("Cargo.toml").unwrap()
    );
}

#[tokio::test]
async fn spa_fallback_returns_index() {
    let dir = dist();
    let hub = support::start_with(AssetSource::Dir(dir.path().to_owned())).await;
    let host = support::host(&hub);
    for path in ["/sessions/abc", "/frames/12?tab=raw", "/deep/link/x"] {
        let reply = support::request(hub.addr, "GET", path, &host, &[]).await;
        assert_eq!(reply.status, 200, "{path}");
        assert!(reply.body.contains("optics"), "{path}");
    }
    let api = support::request(
        hub.addr,
        "GET",
        "/api/v1/unknown",
        &host,
        &[("Authorization", &format!("Bearer {}", hub.state.token))],
    )
    .await;
    assert_eq!(api.status, 404, "unknown API paths are not the SPA");
    assert!(api.body.contains("not_found"));
}

#[tokio::test]
async fn builds_without_ui_dist() {
    // The embedded bundle is ui/dist when built, else the generated placeholder; either
    // way the crate compiled and serves an index.
    let hub = support::start_with(AssetSource::Embedded).await;
    let reply = support::request(hub.addr, "GET", "/", &support::host(&hub), &[]).await;
    assert_eq!(reply.status, 200);
    let built = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../ui/dist/index.html")
        .is_file();
    if !built {
        assert!(reply.body.contains("UI not built"), "{}", reply.body);
        assert!(reply.body.contains("cargo xtask build-ui"));
        return;
    }
    // The real bundle: its entry script is embedded and served too.
    assert!(reply.body.contains("RPC Optics"), "{}", reply.body);
    let script = reply
        .body
        .split("src=\"./")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .expect("an entry script");
    let js = support::request(
        hub.addr,
        "GET",
        &format!("/{script}"),
        &support::host(&hub),
        &[],
    )
    .await;
    assert_eq!(js.status, 200, "{script}");
    assert!(js.headers["content-type"].contains("javascript"));
}
