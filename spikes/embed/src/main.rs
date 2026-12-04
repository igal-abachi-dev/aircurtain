use axum::{
    Router,
    body::Body,
    http::{HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::get,
};
use rust_embed::RustEmbed;
use std::path::{Component, Path, PathBuf};

#[derive(RustEmbed)]
#[folder = "$AIRCURTAIN_EMBED_ROOT"]
struct Assets;

const VITE: &str = "http://127.0.0.1:5173";

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let app = if std::env::args().any(|arg| arg == "--dev") {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()?;
        Router::new().fallback_service(get(move |uri: Uri| proxy(client.clone(), uri)))
    } else {
        Router::new().fallback_service(get(static_asset))
    };
    let port = std::env::var("AC_EMBED_PORT").unwrap_or_else(|_| "6274".to_owned());
    let listener = tokio::net::TcpListener::bind(format!("127.0.0.1:{port}")).await?;
    eprintln!("Listening on {}", listener.local_addr()?);
    axum::serve(listener, app).await?;
    Ok(())
}

fn api_path(path: &str) -> bool {
    path == "/api" || path.starts_with("/api/")
}

async fn static_asset(uri: Uri) -> Response {
    if api_path(uri.path()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let name = uri.path().trim_start_matches('/');
    if name.contains(['\\', ':'])
        || Path::new(name)
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return StatusCode::NOT_FOUND.into_response();
    }

    if !name.is_empty()
        && let Some(data) = asset(name).await
    {
        return response(name, data);
    }
    match asset("index.html").await {
        Some(data) => response("index.html", data),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn asset(name: &str) -> Option<Vec<u8>> {
    if cfg!(debug_assertions) {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui");
        match tokio::fs::read(base.join("dist").join(name)).await {
            Ok(data) => Some(data),
            Err(_) if !base.join("dist").exists() => {
                tokio::fs::read(base.join("placeholder").join(name))
                    .await
                    .ok()
            }
            Err(_) => None,
        }
    } else {
        Assets::get(name).map(|asset| asset.data.into_owned())
    }
}

fn response(name: &str, data: Vec<u8>) -> Response {
    let content_type = mime_guess::from_path(name)
        .first_or_octet_stream()
        .to_string();
    ([(header::CONTENT_TYPE, content_type)], data).into_response()
}

async fn proxy(client: reqwest::Client, uri: Uri) -> Response {
    if api_path(uri.path()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let path = uri.path_and_query().map_or("/", |value| value.as_str());
    let Ok(upstream) = client.get(format!("{VITE}{path}")).send().await else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    let status = upstream.status();
    let content_type: Option<HeaderValue> = upstream.headers().get(header::CONTENT_TYPE).cloned();
    let Ok(bytes) = upstream.bytes().await else {
        return StatusCode::BAD_GATEWAY.into_response();
    };
    let mut response = Response::new(Body::from(bytes));
    *response.status_mut() = status;
    if let Some(value) = content_type {
        response.headers_mut().insert(header::CONTENT_TYPE, value);
    }
    response
}
