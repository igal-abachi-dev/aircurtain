//! `TokenAuth` and `SecurityHeaders` (plan §9.6, §10 #24 #25). `HostOriginGuard` lives
//! in `ac_proxy::http::guard`, shared with `HttpDown`.

use axum::{
    Json,
    extract::{Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use subtle::ConstantTimeEq as _;

use crate::server::AppState;

/// 32 random bytes, hex.
pub fn new_token() -> String {
    hex::encode(rand::random::<[u8; 32]>())
}

/// Constant-time token comparison.
pub fn token_matches(presented: &str, token: &str) -> bool {
    bool::from(presented.as_bytes().ct_eq(token.as_bytes()))
}

/// A JSON error body.
pub fn api_error(status: StatusCode, code: &str, message: &str) -> Response {
    let body = crate::dto::ApiError {
        error: message.to_owned(),
        code: code.to_owned(),
    };
    (status, Json(body)).into_response()
}

/// Unknown API paths.
pub async fn not_found() -> Response {
    api_error(StatusCode::NOT_FOUND, "not_found", "no such endpoint")
}

/// Paths that skip the bearer check: health is public, the WebSocket authenticates
/// in-band (browsers can't set headers on an upgrade), and the SPA is static.
fn is_public(path: &str) -> bool {
    path == "/api/v1/health" || path == "/api/v1/stream" || !path.starts_with("/api/")
}

/// Requires `Authorization: Bearer <token>` on every `/api/**` route but the public ones.
pub async fn token_auth(State(state): State<AppState>, request: Request, next: Next) -> Response {
    if is_public(request.uri().path()) {
        return next.run(request).await;
    }
    let presented = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .unwrap_or_default();
    if !token_matches(presented, &state.token) {
        return api_error(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "missing or wrong token",
        );
    }
    next.run(request).await
}

/// The CSP for a hub on `port`.
pub fn content_security_policy(port: u16) -> String {
    format!(
        "default-src 'self'; connect-src 'self' ws://127.0.0.1:{port} ws://localhost:{port}; img-src 'self' data:; style-src 'self' 'unsafe-inline'"
    )
}

/// Adds the security headers to every response; refuses `OPTIONS` (no CORS, ever).
pub async fn security_headers(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let mut response = if request.method() == Method::OPTIONS {
        api_error(
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
            "OPTIONS is not supported",
        )
    } else {
        next.run(request).await
    };
    let headers = response.headers_mut();
    if let Ok(csp) = HeaderValue::from_str(&content_security_policy(state.port)) {
        headers.insert(header::CONTENT_SECURITY_POLICY, csp);
    }
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    // Belt and braces: nothing upstream may sneak CORS in.
    let cors: Vec<_> = headers
        .keys()
        .filter(|name| name.as_str().starts_with("access-control-"))
        .cloned()
        .collect();
    for name in cors {
        headers.remove(name);
    }
    response
}
