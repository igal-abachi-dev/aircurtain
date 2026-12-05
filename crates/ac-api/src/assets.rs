//! The SPA (plan §5 "UI", ADR-0005): embedded assets with an `index.html` fallback, or,
//! in debug builds with `AC_UI_DEV=http://localhost:5173`, a proxy to Vite.

use std::{
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use axum::{
    body::Body,
    extract::State,
    http::{HeaderValue, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};

use crate::{security::api_error, server::AppState};

#[cfg(feature = "embed-ui")]
#[derive(rust_embed::RustEmbed)]
#[folder = "$AIRCURTAIN_EMBED_ROOT"]
struct Embedded;

/// Where the UI's files come from.
#[derive(Clone, Debug)]
pub enum AssetSource {
    /// Compiled into the binary (`ui/dist`, or the placeholder page).
    Embedded,
    /// A directory on disk (tests, local builds).
    Dir(PathBuf),
    /// Proxied to a Vite dev server (debug builds only).
    Dev {
        /// The Vite base URL.
        base: String,
        /// The no-redirect client.
        client: reqwest::Client,
    },
}

impl AssetSource {
    /// `AC_UI_DEV` (debug builds only) selects the Vite proxy; otherwise the embedded files.
    pub fn from_env() -> Self {
        if cfg!(debug_assertions)
            && let Ok(base) = std::env::var("AC_UI_DEV")
            && let Ok(client) = ac_proxy::http::build_client(ac_proxy::http::ClientOpts::default())
        {
            return Self::Dev {
                base: base.trim_end_matches('/').to_owned(),
                client,
            };
        }
        Self::Embedded
    }

    async fn read(&self, name: &str) -> Option<Vec<u8>> {
        match self {
            Self::Embedded => embedded(name),
            Self::Dir(root) => tokio::fs::read(root.join(name)).await.ok(),
            Self::Dev { .. } => None,
        }
    }
}

/// The UI bundle's third-party notices (`ui/dist/THIRD-PARTY-NOTICES-UI.txt`, written by
/// the build's license plugin), when the embedded UI is a real build.
pub fn ui_notices() -> Option<String> {
    embedded("THIRD-PARTY-NOTICES-UI.txt").and_then(|bytes| String::from_utf8(bytes).ok())
}

#[cfg(feature = "embed-ui")]
fn embedded(name: &str) -> Option<Vec<u8>> {
    Embedded::get(name).map(|file| file.data.into_owned())
}

#[cfg(not(feature = "embed-ui"))]
fn embedded(_name: &str) -> Option<Vec<u8>> {
    None
}

/// A safe relative asset name: no `..`, roots, drive prefixes or backslashes.
fn safe_name(path: &str) -> Option<&str> {
    let name = path.trim_start_matches('/');
    let clean = !name.contains(['\\', ':'])
        && Path::new(name)
            .components()
            .all(|c| matches!(c, Component::Normal(_)));
    clean.then_some(name)
}

fn file_response(name: &str, data: Vec<u8>) -> Response {
    let mime = mime_guess::from_path(name).first_or_octet_stream();
    let cache = if name.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let mut response = Response::new(Body::from(data));
    let headers = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(mime.as_ref()) {
        headers.insert(header::CONTENT_TYPE, value);
    }
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    response
}

/// The fallback for every non-API path: the file if it exists, else `index.html`.
pub async fn spa(State(state): State<AppState>, method: Method, uri: Uri) -> Response {
    if method != Method::GET && method != Method::HEAD {
        return api_error(
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
            "the UI is read-only",
        );
    }
    let source: &Arc<AssetSource> = &state.assets;
    if let AssetSource::Dev { base, client } = source.as_ref() {
        return proxy(client, base, &uri).await;
    }
    let Some(name) = safe_name(uri.path()) else {
        return api_error(StatusCode::NOT_FOUND, "not_found", "no such file");
    };
    if !name.is_empty()
        && let Some(data) = source.read(name).await
    {
        return file_response(name, data);
    }
    // Missing files under /assets/ are real 404s (a stale bundle), not routes.
    if name.starts_with("assets/") {
        return api_error(StatusCode::NOT_FOUND, "not_found", "no such file");
    }
    match source.read("index.html").await {
        Some(data) => file_response("index.html", data),
        None => api_error(
            StatusCode::NOT_FOUND,
            "not_found",
            "the UI is not available",
        ),
    }
}

async fn proxy(client: &reqwest::Client, base: &str, uri: &Uri) -> Response {
    let path = uri.path_and_query().map_or("/", |p| p.as_str());
    let upstream = match client.get(format!("{base}{path}")).send().await {
        Ok(upstream) => upstream,
        Err(_) => {
            return api_error(
                StatusCode::BAD_GATEWAY,
                "ui_dev_unreachable",
                "the Vite dev server is not answering",
            );
        }
    };
    let status = upstream.status().as_u16();
    let content_type = upstream.headers().get(header::CONTENT_TYPE).cloned();
    let Ok(bytes) = upstream.bytes().await else {
        return api_error(
            StatusCode::BAD_GATEWAY,
            "ui_dev_unreachable",
            "the Vite dev server dropped the response",
        );
    };
    let mut response = Response::new(Body::from(bytes));
    *response.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
    if let Some(value) = content_type {
        response.headers_mut().insert(header::CONTENT_TYPE, value);
    }
    response.into_response()
}
