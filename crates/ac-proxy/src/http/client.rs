//! The outbound HTTP client (plan §8.6 "No redirects", §10 #36, D10).
//!
//! [`build_client`] is the only way to construct a `reqwest::Client` in the workspace
//! (clippy's `disallowed-methods` bans the others): redirects are never followed, so a
//! compromised or misconfigured server can't bounce our requests (and the headers they
//! carry) to another origin.

use std::time::Duration;

use reqwest::{Response, StatusCode, header};

/// Options for [`build_client`].
#[derive(Clone, Debug)]
pub struct ClientOpts {
    /// TCP + TLS connect timeout.
    pub connect_timeout: Duration,
}

impl Default for ClientOpts {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(10),
        }
    }
}

/// The `User-Agent` every request carries.
pub const USER_AGENT: &str = concat!("aircurtain/", env!("CARGO_PKG_VERSION"));

/// Why an upstream HTTP exchange failed.
#[derive(Debug, thiserror::Error)]
pub enum UpstreamError {
    /// The upstream answered with a redirect, which is never followed.
    #[error(
        "upstream answered {status} redirect to {location}; update the server URL (aircurtain never follows redirects)"
    )]
    Redirect {
        /// The 3xx status.
        status: u16,
        /// The `Location` header (empty when absent).
        location: String,
    },
    /// A non-success status without a JSON-RPC body.
    #[error("upstream answered HTTP {status}")]
    Status {
        /// The status.
        status: u16,
    },
    /// The server wants authorization: 401, or 403 with a Bearer challenge.
    #[error(
        "upstream answered HTTP {status}: authorization required (see `aircurtain auth login --help`)"
    )]
    Unauthorized {
        /// The status.
        status: u16,
        /// The server's `WWW-Authenticate`, if any.
        www_authenticate: Option<String>,
    },
    /// Signing in or renewing the token failed.
    #[error("upstream authorization failed: {0}")]
    Auth(String),
    /// The legacy session id was not recognised any more.
    #[error("upstream session expired; restart the host")]
    SessionExpired,
    /// Connecting, sending or reading failed.
    #[error("upstream request failed: {0}")]
    Transport(String),
    /// The body wasn't JSON-RPC.
    #[error("upstream sent an unreadable body: {0}")]
    Decode(String),
    /// The client could not be built (TLS setup).
    #[error("could not build the HTTP client: {0}")]
    Build(String),
}

impl From<reqwest::Error> for UpstreamError {
    fn from(error: reqwest::Error) -> Self {
        // Without the URL: it may carry credentials in its query.
        Self::Transport(error.without_url().to_string())
    }
}

/// Builds the workspace's HTTP client: no redirects, rustls, a connect timeout, **no**
/// overall timeout (responses can be long-lived SSE streams), no system proxy, and the
/// aircurtain user agent. Building fails only if TLS can't initialise.
#[allow(
    clippy::disallowed_methods,
    reason = "this is the one sanctioned place to construct a reqwest client"
)]
pub fn build_client(opts: ClientOpts) -> Result<reqwest::Client, UpstreamError> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(opts.connect_timeout)
        .user_agent(USER_AGENT)
        .no_proxy()
        .build()
        .map_err(|e| UpstreamError::Build(e.to_string()))
}

/// Turns a 3xx response into [`UpstreamError::Redirect`]; passes others through.
pub fn reject_redirect(response: Response) -> Result<Response, UpstreamError> {
    let status = response.status();
    if status.is_redirection() && status != StatusCode::NOT_MODIFIED {
        let location = response
            .headers()
            .get(header::LOCATION)
            .and_then(|l| l.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        return Err(UpstreamError::Redirect {
            status: status.as_u16(),
            location,
        });
    }
    Ok(response)
}
