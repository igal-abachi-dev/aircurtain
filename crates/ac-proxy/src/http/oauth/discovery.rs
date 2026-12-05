//! Discovery (MCP authorization, 2025-11-25): the protected-resource metadata
//! (RFC 9728) names the authorization server, whose metadata (RFC 8414, or OpenID
//! Connect Discovery) gives the endpoints.
//!
//! Every URL must be `https`, or `http` to a loopback address. Our HTTP client never
//! follows redirects, so a metadata document can't be swapped by bouncing a request.

use std::time::Duration;

use futures::StreamExt as _;
use reqwest::{
    Client, StatusCode, Url,
    header::{ACCEPT, CONTENT_TYPE, WWW_AUTHENTICATE},
};
use serde::Deserialize;
use serde_json::Value;

use super::{OAuthError, challenge::Challenge};

/// The most a metadata document may weigh.
const MAX_METADATA_BYTES: usize = 1 << 20;
/// The protocol version sent on discovery requests.
const PROTOCOL_VERSION: &str = "2025-11-25";
/// How long one discovery request may take.
pub(crate) const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// Protected-resource metadata (RFC 9728 §2).
#[derive(Clone, Debug, Deserialize)]
pub struct ProtectedResource {
    /// The resource identifier tokens are requested for (RFC 8707).
    pub resource: String,
    /// Authorization server issuer URLs.
    #[serde(default)]
    pub authorization_servers: Vec<String>,
    /// Scopes the resource understands.
    #[serde(default)]
    pub scopes_supported: Vec<String>,
}

/// Authorization server metadata (RFC 8414 §2).
#[derive(Clone, Debug, Deserialize)]
pub struct AuthServer {
    /// The issuer identifier.
    pub issuer: String,
    /// Where the user signs in (absent for client-credentials-only servers).
    #[serde(default)]
    pub authorization_endpoint: Option<String>,
    /// Where codes and refresh tokens are exchanged.
    pub token_endpoint: String,
    /// Dynamic client registration (RFC 7591).
    #[serde(default)]
    pub registration_endpoint: Option<String>,
    /// Scopes the server knows.
    #[serde(default)]
    pub scopes_supported: Vec<String>,
    /// PKCE methods; MCP clients must see `S256` here.
    #[serde(default)]
    pub code_challenge_methods_supported: Vec<String>,
    /// How clients authenticate at the token endpoint.
    #[serde(default)]
    pub token_endpoint_auth_methods_supported: Vec<String>,
    /// Grant types the server issues.
    #[serde(default)]
    pub grant_types_supported: Vec<String>,
}

/// Whether `url` may carry OAuth traffic: `https`, or `http` to a loopback host.
pub fn secure(url: &Url) -> bool {
    url.scheme() == "https" || (url.scheme() == "http" && is_loopback(url))
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// Where to look for the protected-resource metadata: the challenge's
/// `resource_metadata`, then the path-specific and root well-known URLs.
pub fn prm_candidates(server: &Url, hint: Option<&str>) -> Vec<Url> {
    let mut out = Vec::new();
    if let Some(url) = hint.and_then(|h| server.join(h).ok()) {
        out.push(url);
    }
    let mut base = server.clone();
    base.set_query(None);
    base.set_fragment(None);
    let path = server.path().trim_end_matches('/');
    if !path.is_empty() {
        let mut url = base.clone();
        url.set_path(&format!("/.well-known/oauth-protected-resource{path}"));
        out.push(url);
    }
    base.set_path("/.well-known/oauth-protected-resource");
    out.push(base);
    out.dedup();
    out
}

/// Where to look for an issuer's metadata, in the order the MCP spec gives.
pub fn as_candidates(issuer: &Url) -> Vec<Url> {
    let at = |path: String| {
        let mut url = issuer.clone();
        url.set_query(None);
        url.set_fragment(None);
        url.set_path(&path);
        url
    };
    let path = issuer.path().trim_end_matches('/');
    if path.is_empty() {
        vec![
            at("/.well-known/oauth-authorization-server".into()),
            at("/.well-known/openid-configuration".into()),
        ]
    } else {
        vec![
            at(format!("/.well-known/oauth-authorization-server{path}")),
            at(format!("/.well-known/openid-configuration{path}")),
            at(format!("{path}/.well-known/openid-configuration")),
        ]
    }
}

/// Whether the metadata's `resource` covers `server`: same origin, and the server's
/// path is the resource's path or below it.
pub fn resource_matches(server: &Url, resource: &str) -> bool {
    let Ok(resource) = Url::parse(resource) else {
        return false;
    };
    if resource.scheme() != server.scheme()
        || resource.host_str() != server.host_str()
        || resource.port_or_known_default() != server.port_or_known_default()
    {
        return false;
    }
    let base = resource.path().trim_end_matches('/');
    let path = server.path().trim_end_matches('/');
    base.is_empty() || path == base || path.starts_with(&format!("{base}/"))
}

/// GETs one metadata document; the error is a short reason naming the URL.
async fn get_json(client: &Client, url: &Url) -> Result<Value, String> {
    if !secure(url) {
        return Err(format!("{url}: not https"));
    }
    let response = client
        .get(url.clone())
        .header(ACCEPT, "application/json")
        .header("mcp-protocol-version", PROTOCOL_VERSION)
        .timeout(REQUEST_TIMEOUT)
        .send()
        .await
        .map_err(|e| format!("{url}: {}", e.without_url()))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("{url}: HTTP {}", status.as_u16()));
    }
    let bytes = read_capped(response, MAX_METADATA_BYTES)
        .await
        .map_err(|e| format!("{url}: {e}"))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("{url}: not JSON ({e})"))
}

/// Reads a body of at most `cap` bytes.
pub(crate) async fn read_capped(
    response: reqwest::Response,
    cap: usize,
) -> Result<Vec<u8>, String> {
    if response
        .content_length()
        .is_some_and(|len| len > cap as u64)
    {
        return Err(format!("larger than {cap} bytes"));
    }
    let mut out = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| e.without_url().to_string())?;
        if out.len() + chunk.len() > cap {
            return Err(format!("larger than {cap} bytes"));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// The server's protected-resource metadata; `None` when it publishes none.
pub async fn protected_resource(
    client: &Client,
    server: &Url,
    hint: Option<&str>,
) -> Result<Option<ProtectedResource>, OAuthError> {
    Ok(protected_resource_document(client, server, hint)
        .await?
        .map(|(prm, _)| prm))
}

/// The protected-resource metadata, parsed and as published (a proxy republishes the
/// document for its own URL).
pub async fn protected_resource_document(
    client: &Client,
    server: &Url,
    hint: Option<&str>,
) -> Result<Option<(ProtectedResource, Value)>, OAuthError> {
    for url in prm_candidates(server, hint) {
        let Ok(value) = get_json(client, &url).await else {
            continue;
        };
        let prm: ProtectedResource = serde_json::from_value(value.clone())
            .map_err(|e| OAuthError::Discovery(format!("{url}: bad metadata ({e})")))?;
        if !resource_matches(server, &prm.resource) {
            return Err(OAuthError::Discovery(format!(
                "{url} is for {}, not {server}",
                prm.resource
            )));
        }
        return Ok(Some((prm, value)));
    }
    Ok(None)
}

/// The authorization server's metadata.
pub async fn auth_server(client: &Client, issuer: &Url) -> Result<AuthServer, OAuthError> {
    let mut tried = Vec::new();
    for url in as_candidates(issuer) {
        let value = match get_json(client, &url).await {
            Ok(value) => value,
            Err(reason) => {
                tried.push(reason);
                continue;
            }
        };
        let meta: AuthServer = serde_json::from_value(value)
            .map_err(|e| OAuthError::Discovery(format!("{url}: bad metadata ({e})")))?;
        if meta.issuer.trim_end_matches('/') != issuer.as_str().trim_end_matches('/') {
            return Err(OAuthError::Discovery(format!(
                "{url} names issuer {}, not {issuer}",
                meta.issuer
            )));
        }
        for endpoint in [
            meta.authorization_endpoint.as_deref(),
            Some(meta.token_endpoint.as_str()),
            meta.registration_endpoint.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            let ok = Url::parse(endpoint).is_ok_and(|u| secure(&u));
            if !ok {
                return Err(OAuthError::Discovery(format!(
                    "{url}: endpoint {endpoint} is not an https URL"
                )));
            }
        }
        return Ok(meta);
    }
    Err(OAuthError::Discovery(format!(
        "no authorization server metadata for {issuer} ({})",
        tried.join("; ")
    )))
}

/// Asks the server once without a token; returns its Bearer challenge when it answers
/// 401, `None` when it doesn't ask for authorization.
pub async fn probe(client: &Client, server: &Url) -> Result<Option<Challenge>, OAuthError> {
    let body = r#"{"jsonrpc":"2.0","id":"aircurtain-auth-probe","method":"ping"}"#;
    let response = client
        .post(server.clone())
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "application/json, text/event-stream")
        .header("mcp-protocol-version", PROTOCOL_VERSION)
        .body(body)
        .timeout(REQUEST_TIMEOUT)
        .send()
        .await
        .map_err(|e| OAuthError::Discovery(format!("{server}: {}", e.without_url())))?;
    if response.status() != StatusCode::UNAUTHORIZED {
        return Ok(None);
    }
    let values = response.headers().get_all(WWW_AUTHENTICATE);
    Ok(Some(
        Challenge::from_values(values.iter().filter_map(|v| v.to_str().ok())).unwrap_or_default(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn prm_candidates_follow_the_spec_order() {
        let got = prm_candidates(
            &url("https://mcp.example.com/public/mcp?x=1"),
            Some("https://auth.example.com/prm"),
        );
        let got: Vec<String> = got.iter().map(Url::to_string).collect();
        assert_eq!(
            got,
            [
                "https://auth.example.com/prm",
                "https://mcp.example.com/.well-known/oauth-protected-resource/public/mcp",
                "https://mcp.example.com/.well-known/oauth-protected-resource",
            ]
        );
        let root = prm_candidates(&url("https://mcp.example.com/"), None);
        assert_eq!(root.len(), 1);
    }

    #[test]
    fn as_candidates_handle_issuers_with_paths() {
        let got: Vec<String> = as_candidates(&url("https://auth.example.com/tenant1"))
            .iter()
            .map(Url::to_string)
            .collect();
        assert_eq!(
            got,
            [
                "https://auth.example.com/.well-known/oauth-authorization-server/tenant1",
                "https://auth.example.com/.well-known/openid-configuration/tenant1",
                "https://auth.example.com/tenant1/.well-known/openid-configuration",
            ]
        );
        assert_eq!(as_candidates(&url("https://auth.example.com")).len(), 2);
    }

    #[test]
    fn resource_must_cover_the_server() {
        let server = url("https://mcp.example.com/mcp");
        assert!(resource_matches(&server, "https://mcp.example.com/mcp"));
        assert!(resource_matches(&server, "https://mcp.example.com/"));
        assert!(resource_matches(&server, "https://mcp.example.com"));
        assert!(!resource_matches(&server, "https://mcp.example.com/other"));
        assert!(!resource_matches(&server, "https://evil.example.com/mcp"));
        assert!(!resource_matches(&server, "http://mcp.example.com/mcp"));
        assert!(!resource_matches(
            &url("https://mcp.example.com/mcpx"),
            "https://mcp.example.com/mcp"
        ));
    }

    #[test]
    fn only_https_or_loopback_http() {
        assert!(secure(&url("https://a.example/x")));
        assert!(secure(&url("http://127.0.0.1:9/x")));
        assert!(secure(&url("http://localhost:9/x")));
        assert!(secure(&url("http://[::1]:9/x")));
        assert!(!secure(&url("http://a.example/x")));
    }
}
