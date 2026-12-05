//! The OAuth 2.1 exchanges: PKCE, dynamic client registration (RFC 7591), the token
//! endpoint (authorization code, refresh, client credentials), and the loopback
//! redirect listener (RFC 8252 §7.3) that receives the authorization code.

use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::RngCore as _;
use reqwest::{
    Client, Url,
    header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
};

use super::{
    OAuthError,
    discovery::{AuthServer, REQUEST_TIMEOUT, read_capped},
    store::{ClientReg, Token, now},
};

/// The most a token or registration response may weigh.
const MAX_RESPONSE_BYTES: usize = 256 * 1024;
/// The path of the loopback redirect.
pub const CALLBACK_PATH: &str = "/callback";
/// The client name sent with dynamic registration.
const CLIENT_NAME: &str = "aircurtain";

/// A PKCE verifier and its S256 challenge.
#[derive(Clone)]
pub struct Pkce {
    /// The secret verifier (sent to the token endpoint).
    pub verifier: String,
    /// `BASE64URL(SHA256(verifier))` (sent with the authorization request).
    pub challenge: String,
}

/// `n` random bytes, base64url.
pub fn random_token(n: usize) -> String {
    let mut bytes = vec![0u8; n];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// A fresh PKCE pair (a 43-character verifier, RFC 7636 §4.1).
pub fn pkce() -> Pkce {
    let verifier = random_token(32);
    Pkce {
        challenge: s256(&verifier),
        verifier,
    }
}

/// `BASE64URL(SHA256(text))`.
pub fn s256(text: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(text.as_bytes()))
}

/// The redirect URI for a loopback port.
pub fn redirect_uri(port: u16) -> String {
    format!("http://127.0.0.1:{port}{CALLBACK_PATH}")
}

/// The authorization request URL.
pub fn authorize_url(
    endpoint: &str,
    client_id: &str,
    redirect: &str,
    pkce: &Pkce,
    state: &str,
    scope: Option<&str>,
    resource: &str,
) -> Result<Url, OAuthError> {
    let mut url = Url::parse(endpoint)
        .map_err(|e| OAuthError::Discovery(format!("bad authorization endpoint: {e}")))?;
    {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("response_type", "code")
            .append_pair("client_id", client_id)
            .append_pair("redirect_uri", redirect)
            .append_pair("code_challenge", &pkce.challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", state)
            .append_pair("resource", resource);
        if let Some(scope) = scope.filter(|s| !s.is_empty()) {
            query.append_pair("scope", scope);
        }
    }
    Ok(url)
}

/// Registers aircurtain as a public client (RFC 7591) for `redirect`.
pub async fn register(
    client: &Client,
    meta: &AuthServer,
    redirect: &str,
    scope: Option<&str>,
) -> Result<ClientReg, OAuthError> {
    let endpoint =
        meta.registration_endpoint
            .as_deref()
            .ok_or_else(|| OAuthError::NoRegistration {
                issuer: meta.issuer.clone(),
            })?;
    let mut body = json!({
        "client_name": CLIENT_NAME,
        "redirect_uris": [redirect],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
    });
    if let (Some(scope), Some(object)) = (scope, body.as_object_mut()) {
        object.insert("scope".into(), json!(scope));
    }
    let response = client
        .post(endpoint)
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "application/json")
        .body(body.to_string())
        .timeout(REQUEST_TIMEOUT)
        .send()
        .await
        .map_err(|e| OAuthError::Registration(e.without_url().to_string()))?;
    let status = response.status();
    let bytes = read_capped(response, MAX_RESPONSE_BYTES)
        .await
        .map_err(OAuthError::Registration)?;
    let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    if !status.is_success() {
        return Err(OAuthError::Registration(format!(
            "HTTP {}{}",
            status.as_u16(),
            oauth_error_text(&value)
        )));
    }
    let client_id = value
        .get("client_id")
        .and_then(Value::as_str)
        .ok_or_else(|| OAuthError::Registration("the response has no client_id".into()))?;
    Ok(ClientReg {
        client_id: client_id.to_owned(),
        client_secret: value
            .get("client_secret")
            .and_then(Value::as_str)
            .map(str::to_owned),
        redirect_uri: Some(redirect.to_owned()),
        registered: true,
        auth_method: value
            .get("token_endpoint_auth_method")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

/// `: error (description)` from an OAuth error body, or nothing.
fn oauth_error_text(value: &Value) -> String {
    let error = value.get("error").and_then(Value::as_str);
    let description = value.get("error_description").and_then(Value::as_str);
    match (error, description) {
        (Some(e), Some(d)) => format!(": {e} ({d})"),
        (Some(e), None) => format!(": {e}"),
        _ => String::new(),
    }
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    token_type: Option<String>,
    #[serde(default)]
    expires_in: Option<Value>,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    scope: Option<String>,
}

/// How the client authenticates at the token endpoint: HTTP Basic when it has a secret
/// and the server takes Basic (or doesn't say), else the secret in the body.
fn uses_basic(reg: &ClientReg, supported: &[String]) -> bool {
    reg.client_secret.is_some()
        && match reg.auth_method.as_deref() {
            Some(method) => method == "client_secret_basic",
            None => supported.is_empty() || supported.iter().any(|m| m == "client_secret_basic"),
        }
}

/// The token endpoint authentication method `reg` uses: `none` for a public client,
/// else `client_secret_basic` or `client_secret_post`.
pub fn auth_method(reg: &ClientReg, supported: &[String]) -> String {
    if reg.client_secret.is_none() {
        "none".into()
    } else if uses_basic(reg, supported) {
        "client_secret_basic".into()
    } else {
        "client_secret_post".into()
    }
}

/// One token endpoint request; `params` holds the grant's own fields.
pub async fn token_request(
    client: &Client,
    endpoint: &str,
    reg: &ClientReg,
    supported_auth: &[String],
    params: &[(&str, &str)],
) -> Result<Token, OAuthError> {
    let basic = uses_basic(reg, supported_auth);
    // The serializer isn't `Send`: finish it before any await.
    let body = {
        let mut form = url::form_urlencoded::Serializer::new(String::new());
        for (name, value) in params {
            form.append_pair(name, value);
        }
        if !basic {
            form.append_pair("client_id", &reg.client_id);
            if let Some(secret) = &reg.client_secret {
                form.append_pair("client_secret", secret);
            }
        }
        form.finish()
    };
    let mut request = client
        .post(endpoint)
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(ACCEPT, "application/json")
        .body(body)
        .timeout(REQUEST_TIMEOUT);
    if basic && let Some(secret) = &reg.client_secret {
        // RFC 6749 §2.3.1: both parts form-encoded before Basic.
        let enc = |s: &str| url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>();
        let pair = format!("{}:{}", enc(&reg.client_id), enc(secret));
        let value = format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(pair)
        );
        request = request.header(AUTHORIZATION, value);
    }
    let response = request
        .send()
        .await
        .map_err(|e| OAuthError::Token(e.without_url().to_string()))?;
    let status = response.status();
    let bytes = read_capped(response, MAX_RESPONSE_BYTES)
        .await
        .map_err(OAuthError::Token)?;
    if !status.is_success() {
        let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        let code = value.get("error").and_then(Value::as_str).unwrap_or("");
        return Err(if code == "invalid_grant" {
            OAuthError::InvalidGrant
        } else {
            OAuthError::Token(format!(
                "HTTP {}{}",
                status.as_u16(),
                oauth_error_text(&value)
            ))
        });
    }
    let parsed: TokenResponse = serde_json::from_slice(&bytes)
        .map_err(|e| OAuthError::Token(format!("unreadable token response: {e}")))?;
    let token_type = parsed.token_type.unwrap_or_else(|| "Bearer".into());
    if !token_type.eq_ignore_ascii_case("bearer") {
        return Err(OAuthError::Token(format!(
            "unsupported token type {token_type}"
        )));
    }
    let expires_in = match parsed.expires_in {
        Some(Value::Number(n)) => n.as_u64(),
        Some(Value::String(s)) => s.parse().ok(),
        _ => None,
    };
    Ok(Token {
        access_token: parsed.access_token,
        token_type: "Bearer".into(),
        refresh_token: parsed.refresh_token,
        expires_at: expires_in.map(|s| now().saturating_add(s)),
        scope: parsed.scope,
    })
}

/// A bound loopback listener for the redirect.
pub struct Callback {
    listener: TcpListener,
    /// The bound port.
    pub port: u16,
}

impl Callback {
    /// Binds `127.0.0.1:preferred`, or any free port when that's taken (or 0).
    pub async fn bind(preferred: Option<u16>) -> Result<Self, OAuthError> {
        if let Some(port) = preferred.filter(|p| *p != 0)
            && let Ok(listener) = TcpListener::bind(("127.0.0.1", port)).await
        {
            return Ok(Self { listener, port });
        }
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|e| OAuthError::Callback(format!("cannot listen on 127.0.0.1: {e}")))?;
        let port = listener
            .local_addr()
            .map_err(|e| OAuthError::Callback(e.to_string()))?
            .port();
        Ok(Self { listener, port })
    }

    /// Waits for the redirect that carries `state`; returns the code. Requests with
    /// another path or state are answered and ignored.
    pub async fn wait(
        self,
        state: &str,
        issuer: &str,
        timeout: Duration,
    ) -> Result<String, OAuthError> {
        let wait = async {
            loop {
                let Ok((stream, _)) = self.listener.accept().await else {
                    continue;
                };
                if let Some(result) = handle(stream, state, issuer).await {
                    return result;
                }
            }
        };
        tokio::time::timeout(timeout, wait)
            .await
            .map_err(|_| OAuthError::Timeout(timeout.as_secs()))?
    }
}

/// Serves one request on the listener; `Some` when it settles the sign-in.
async fn handle(
    mut stream: TcpStream,
    state: &str,
    issuer: &str,
) -> Option<Result<String, OAuthError>> {
    let mut head = Vec::new();
    let mut buffer = [0u8; 2048];
    let read = async {
        while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < 16 * 1024 {
            match stream.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(n) => head.extend_from_slice(buffer.get(..n).unwrap_or_default()),
            }
        }
    };
    if tokio::time::timeout(Duration::from_secs(10), read)
        .await
        .is_err()
    {
        return None;
    }
    let text = String::from_utf8_lossy(&head);
    let target = text
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("GET "))
        .and_then(|rest| rest.split(' ').next())
        .unwrap_or("");
    let url = Url::parse(&format!("http://127.0.0.1{target}")).ok();
    let Some(url) = url.filter(|u| u.path() == CALLBACK_PATH) else {
        respond(&mut stream, "404 Not Found", "Not found.").await;
        return None;
    };
    let param = |name: &str| {
        url.query_pairs()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    };
    if param("state").as_deref() != Some(state) {
        respond(
            &mut stream,
            "400 Bad Request",
            "This sign-in link is stale or not from aircurtain. Start the sign-in again.",
        )
        .await;
        return None;
    }
    if let Some(iss) = param("iss")
        && iss.trim_end_matches('/') != issuer.trim_end_matches('/')
    {
        respond(
            &mut stream,
            "400 Bad Request",
            "The response came from an unexpected authorization server.",
        )
        .await;
        return Some(Err(OAuthError::Denied(format!(
            "the response names issuer {iss}, not {issuer}"
        ))));
    }
    if let Some(error) = param("error") {
        let description = param("error_description").unwrap_or_default();
        respond(
            &mut stream,
            "200 OK",
            "Sign-in was not completed. You can close this tab.",
        )
        .await;
        return Some(Err(OAuthError::Denied(
            format!("{error} {description}").trim().to_owned(),
        )));
    }
    let Some(code) = param("code") else {
        respond(
            &mut stream,
            "400 Bad Request",
            "The response has no authorization code.",
        )
        .await;
        return None;
    };
    respond(
        &mut stream,
        "200 OK",
        "aircurtain is signed in. You can close this tab.",
    )
    .await;
    Some(Ok(code))
}

async fn respond(stream: &mut TcpStream, status: &str, message: &str) {
    let body = format!(
        "<!doctype html><meta charset=\"utf-8\"><title>aircurtain</title><p style=\"font:16px system-ui;margin:3em\">{message}</p>"
    );
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

/// A stable port for `key` in the dynamic range, so a registered redirect URI can be
/// reused across sign-ins.
pub fn preferred_port(key: &str) -> u16 {
    let digest = Sha256::digest(key.as_bytes());
    let n = u16::from_be_bytes([
        digest.first().copied().unwrap_or(0),
        digest.get(1).copied().unwrap_or(0),
    ]);
    49_152 + n % 16_000
}

/// The port of a `http://127.0.0.1:PORT/…` redirect URI.
pub fn port_of(redirect: &str) -> Option<u16> {
    Url::parse(redirect).ok()?.port()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_matches_rfc7636_appendix_b() {
        assert_eq!(
            s256("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        let pair = pkce();
        assert_eq!(pair.verifier.len(), 43);
        assert_eq!(pair.challenge, s256(&pair.verifier));
    }

    #[test]
    fn authorize_url_carries_pkce_state_and_resource() {
        let pkce = Pkce {
            verifier: "v".into(),
            challenge: "c".into(),
        };
        let url = authorize_url(
            "https://auth.example.com/authorize?tenant=1",
            "client 1",
            "http://127.0.0.1:5000/callback",
            &pkce,
            "st",
            Some("a b"),
            "https://mcp.example.com/mcp",
        )
        .unwrap();
        let pairs: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(pairs["tenant"], "1");
        assert_eq!(pairs["response_type"], "code");
        assert_eq!(pairs["client_id"], "client 1");
        assert_eq!(pairs["code_challenge"], "c");
        assert_eq!(pairs["code_challenge_method"], "S256");
        assert_eq!(pairs["state"], "st");
        assert_eq!(pairs["scope"], "a b");
        assert_eq!(pairs["resource"], "https://mcp.example.com/mcp");
    }

    #[test]
    fn basic_auth_only_with_a_secret() {
        let mut reg = ClientReg {
            client_id: "c".into(),
            client_secret: None,
            redirect_uri: None,
            registered: false,
            auth_method: None,
        };
        assert!(!uses_basic(&reg, &[]));
        reg.client_secret = Some("s".into());
        assert!(uses_basic(&reg, &[]));
        assert!(!uses_basic(&reg, &["client_secret_post".into()]));
        reg.auth_method = Some("client_secret_post".into());
        assert!(!uses_basic(&reg, &[]));
    }

    #[test]
    fn preferred_port_is_stable_and_dynamic() {
        let a = preferred_port("https://mcp.example.com/mcp");
        assert_eq!(a, preferred_port("https://mcp.example.com/mcp"));
        assert!(a >= 49_152);
        assert_eq!(port_of("http://127.0.0.1:50123/callback"), Some(50123));
    }

    #[tokio::test]
    async fn callback_ignores_wrong_state_and_returns_the_code() {
        let callback = Callback::bind(None).await.unwrap();
        let port = callback.port;
        let waiter = tokio::spawn(async move {
            callback
                .wait("good", "https://auth.example.com", Duration::from_secs(10))
                .await
        });
        let get = |path: String| async move {
            let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes())
                .await
                .unwrap();
            let mut out = String::new();
            let _ = s.read_to_string(&mut out).await;
            out
        };
        assert!(get("/favicon.ico".into()).await.starts_with("HTTP/1.1 404"));
        assert!(
            get("/callback?code=x&state=bad".into())
                .await
                .starts_with("HTTP/1.1 400")
        );
        assert!(
            get("/callback?code=the-code&state=good".into())
                .await
                .starts_with("HTTP/1.1 200")
        );
        assert_eq!(waiter.await.unwrap().unwrap(), "the-code");
    }

    #[tokio::test]
    async fn callback_reports_a_denial() {
        let callback = Callback::bind(None).await.unwrap();
        let port = callback.port;
        let waiter = tokio::spawn(async move {
            callback
                .wait("s", "https://a.example", Duration::from_secs(10))
                .await
        });
        let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s.write_all(b"GET /callback?error=access_denied&state=s HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        let error = waiter.await.unwrap().unwrap_err();
        assert!(error.to_string().contains("access_denied"), "{error}");
    }
}
