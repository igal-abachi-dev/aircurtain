//! `HostOriginGuard` (plan §9.6, §10 #24): a tower layer that refuses DNS-rebinding and
//! cross-site requests to loopback servers (the UI hub and `HttpDown`).
//!
//! - The `Host` header must be one of the configured `host:port` values, else 403.
//! - An `Origin` header, when present, must be `http://<allowed host:port>`, else 403.

use std::{
    sync::Arc,
    task::{Context, Poll},
};

use axum::{
    body::Body,
    http::{HeaderMap, Request, Response, StatusCode, header},
};
use futures::future::BoxFuture;

/// The allowed `host:port` values.
#[derive(Clone, Debug)]
pub struct HostOriginGuard {
    allowed: Arc<[String]>,
}

impl HostOriginGuard {
    /// Allows exactly these `host:port` values (compared case-insensitively).
    pub fn new(allowed: impl IntoIterator<Item = String>) -> Self {
        Self {
            allowed: allowed
                .into_iter()
                .map(|a| a.to_ascii_lowercase())
                .collect(),
        }
    }

    /// `127.0.0.1:<port>` and `localhost:<port>`.
    pub fn loopback(port: u16) -> Self {
        Self::new([format!("127.0.0.1:{port}"), format!("localhost:{port}")])
    }

    fn allows(&self, host: &str) -> bool {
        let host = host.to_ascii_lowercase();
        self.allowed.contains(&host)
    }

    /// Checks the headers of one request.
    pub fn check(&self, headers: &HeaderMap) -> Result<(), &'static str> {
        let host = headers
            .get(header::HOST)
            .and_then(|h| h.to_str().ok())
            .ok_or("missing Host header")?;
        if !self.allows(host) {
            return Err("unexpected Host header");
        }
        if let Some(origin) = headers.get(header::ORIGIN) {
            let origin = origin.to_str().map_err(|_| "unreadable Origin header")?;
            let allowed = origin
                .strip_prefix("http://")
                .is_some_and(|rest| self.allows(rest));
            if !allowed {
                return Err("cross-origin request");
            }
        }
        Ok(())
    }
}

fn forbidden(reason: &'static str) -> Response<Body> {
    let body = serde_json::json!({"error": reason, "code": "forbidden"}).to_string();
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = StatusCode::FORBIDDEN;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json"),
    );
    response
}

impl<S> tower::Layer<S> for HostOriginGuard {
    type Service = HostOriginService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        HostOriginService {
            inner,
            guard: self.clone(),
        }
    }
}

/// The service [`HostOriginGuard`] wraps around a router.
#[derive(Clone, Debug)]
pub struct HostOriginService<S> {
    inner: S,
    guard: HostOriginGuard,
}

impl<S, B> tower::Service<Request<B>> for HostOriginService<S>
where
    S: tower::Service<Request<B>, Response = Response<Body>> + Send + 'static,
    S::Future: Send + 'static,
    B: Send + 'static,
{
    type Response = Response<Body>;
    type Error = S::Error;
    type Future = BoxFuture<'static, Result<Response<Body>, S::Error>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, request: Request<B>) -> Self::Future {
        match self.guard.check(request.headers()) {
            Ok(()) => Box::pin(self.inner.call(request)),
            Err(reason) => Box::pin(async move { Ok(forbidden(reason)) }),
        }
    }
}
