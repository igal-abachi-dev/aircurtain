//! The hub server (plan §4.6, §7.6): bind with fallback, routes, layers.

use std::{
    io,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    sync::Arc,
};

use ac_proxy::http::guard::HostOriginGuard;
use ac_store::Store;
use axum::{
    Json, Router, middleware,
    response::IntoResponse,
    routing::{delete, get, post},
};
use serde_json::json;
use tokio::net::TcpListener;

use crate::{assets, assets::AssetSource, routes, security, ws, ws::WsHub};

/// The preferred port.
pub const DEFAULT_PORT: u16 = 6274;
/// How many ports after the preferred one are tried.
pub const FALLBACK_PORTS: u16 = 10;

/// Why no port could be bound.
#[derive(Debug, thiserror::Error)]
#[error("no free loopback port among {tried:?}: {last}")]
pub struct BindError {
    /// The ports tried.
    pub tried: Vec<u16>,
    /// The last error.
    pub last: io::Error,
}

/// Binds `127.0.0.1:preferred`, then up to ten following ports.
pub fn bind_hub(preferred: u16) -> Result<(TcpListener, u16), BindError> {
    bind_hub_with(preferred, std::net::TcpListener::bind)
}

/// [`bind_hub`] with an injectable bind function (tests). `AddrInUse` and
/// `PermissionDenied` (Windows reserved ranges, os error 10013) move on to the next
/// port; other errors stop.
pub fn bind_hub_with(
    preferred: u16,
    mut bind: impl FnMut(SocketAddr) -> io::Result<std::net::TcpListener>,
) -> Result<(TcpListener, u16), BindError> {
    let mut tried = Vec::new();
    let mut last = io::Error::other("no port tried");
    for offset in 0..=FALLBACK_PORTS {
        let Some(port) = preferred.checked_add(offset) else {
            break;
        };
        tried.push(port);
        let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port));
        match bind(addr) {
            Ok(listener) => {
                let port = listener.local_addr().map_or(port, |a| a.port());
                let listener = listener
                    .set_nonblocking(true)
                    .and_then(|()| TcpListener::from_std(listener))
                    .map_err(|last| BindError {
                        tried: tried.clone(),
                        last,
                    })?;
                return Ok((listener, port));
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::AddrInUse | io::ErrorKind::PermissionDenied
                ) =>
            {
                last = error;
            }
            Err(error) => return Err(BindError { tried, last: error }),
        }
    }
    Err(BindError { tried, last })
}

/// Shared hub state.
#[derive(Clone, Debug)]
pub struct AppState {
    /// The API token.
    pub token: Arc<str>,
    /// The bound port.
    pub port: u16,
    /// Where the UI's files come from.
    pub assets: Arc<AssetSource>,
    /// The trace store (`None`: the data endpoints answer 503).
    pub store: Option<Arc<Store>>,
    /// The live event fan-out.
    pub hub: WsHub,
    /// The policy in force (`None`: the policy endpoints report dev mode).
    pub policy: Option<Arc<ac_engine::policy::PolicyStore>>,
    /// The lockfile the pin endpoint writes (`None`: it answers 503).
    pub lock_path: Option<std::path::PathBuf>,
}

impl AppState {
    /// State with a fresh random token.
    pub fn new(port: u16) -> Self {
        Self {
            token: Arc::from(security::new_token()),
            port,
            assets: Arc::new(AssetSource::from_env()),
            store: None,
            hub: WsHub::new(ws::EVENT_CAPACITY),
            policy: None,
            lock_path: None,
        }
    }

    /// Serves the policy and lockfile endpoints from these.
    #[must_use]
    pub fn with_policy(
        mut self,
        policy: Arc<ac_engine::policy::PolicyStore>,
        lock_path: Option<std::path::PathBuf>,
    ) -> Self {
        self.policy = Some(policy);
        self.lock_path = lock_path;
        self
    }

    /// Serves data from `store`.
    #[must_use]
    pub fn with_store(mut self, store: Arc<Store>) -> Self {
        self.store = Some(store);
        self
    }

    /// Serves the UI from `assets` instead.
    #[must_use]
    pub fn with_assets(mut self, assets: AssetSource) -> Self {
        self.assets = Arc::new(assets);
        self
    }

    /// The URL the CLI prints and opens.
    pub fn browser_url(&self) -> String {
        format!("http://127.0.0.1:{}/#t={}", self.port, self.token)
    }
}

async fn health() -> impl IntoResponse {
    Json(json!({
        "name": "aircurtain",
        "version": env!("CARGO_PKG_VERSION"),
        "pid": std::process::id(),
    }))
}

/// The whole hub router: health (no token), the token-protected API, the WebSocket
/// (in-band auth), then the security layers around everything.
pub fn router(state: AppState) -> Router {
    let api = Router::new()
        .route("/v1/health", get(health))
        .route("/v1/stream", get(ws::stream))
        .route("/v1/sessions", get(routes::sessions::list))
        .route("/v1/sessions/{id}", get(routes::sessions::get))
        .route("/v1/sessions/{id}/replay", post(routes::replay::replay))
        .route("/v1/sessions/{id}/mocks", post(routes::mocks::create))
        .route("/v1/mocks/{id}", delete(routes::mocks::delete))
        .route("/v1/approvals", get(routes::approvals::list))
        .route("/v1/approvals/{id}", post(routes::approvals::decide))
        .route("/v1/bench/runs", get(routes::bench::runs))
        .route("/v1/bench/runs/{id}", get(routes::bench::run))
        .route("/v1/bench/export-case", post(routes::bench::export_case))
        .route("/v1/frames", get(routes::frames::list))
        .route("/v1/frames/{id}", get(routes::frames::get))
        .route("/v1/catalog/{server}", get(routes::catalog::get))
        .route("/v1/lock/pin", post(routes::lock::pin))
        .route("/v1/policy", get(routes::policy::get))
        .route("/v1/policy/preview", post(routes::policy::preview))
        .route("/v1/policy/apply", post(routes::policy::apply))
        .route("/v1/policy/explain", post(routes::policy::explain))
        .fallback(security::not_found);
    let app = Router::new().nest("/api", api).fallback(assets::spa);
    // Outermost last: security headers wrap everything, including the guard's 403s.
    app.layer(middleware::from_fn_with_state(
        state.clone(),
        security::token_auth,
    ))
    .layer(HostOriginGuard::loopback(state.port))
    .layer(middleware::from_fn_with_state(
        state.clone(),
        security::security_headers,
    ))
    .with_state(state)
}

/// Serves `router` until `shutdown` resolves.
pub async fn serve(
    listener: TcpListener,
    router: Router,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown)
        .await
}
