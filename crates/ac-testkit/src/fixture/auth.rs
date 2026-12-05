//! Authorization for `--transport http` (test oracle for aircurtain's OAuth client and
//! `proxy --forward-auth`): `/mcp` needs `Authorization: Bearer …`, and the fixture is
//! also a small OAuth 2.1 authorization server on the same origin.
//!
//! Behaviours:
//! - `bearer-users=alice:tokA,bob:tokB`: static tokens and who they belong to.
//! - `oauth`: protected-resource metadata (RFC 9728), authorization server metadata
//!   (RFC 8414), dynamic client registration (RFC 7591), `/authorize` (approves at
//!   once with a 302 to the redirect URI) and `/token` (authorization code with PKCE
//!   S256, refresh tokens rotated on use, client credentials). Requests must carry
//!   `resource=<this server>/mcp` (RFC 8707). Pre-registered clients: `preregistered`
//!   (public, any loopback redirect) and `m2m` / `s3cret` (client credentials).
//! - `oauth-no-dcr`: no registration endpoint.
//! - `oauth-no-prm`: no protected-resource metadata (a 2025-03-26 server).
//! - `oauth-ttl=SECS`: access token lifetime (default 3600).
//! - `oauth-step-up=TOOL`: calling TOOL needs scope `admin` (403 `insufficient_scope`).
//!
//! The `whoami` tool answers with the token's user. Events go to stderr:
//! `UNAUTHORIZED`, `REGISTERED`, `AUTHORIZE scope=… resource=…`, `TOKEN grant=…`,
//! `STEP_UP`.

use std::{
    collections::HashMap,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use axum::{
    Router,
    body::{Body, Bytes},
    extract::{Query, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::sync::Arc;

use super::Behaviours;

const PRM_PATH: &str = "/.well-known/oauth-protected-resource";
const MAX_BODY: usize = 64 << 20;

struct Client {
    secret: Option<String>,
    redirect_uris: Vec<String>,
    any_loopback: bool,
}

struct Code {
    client_id: String,
    redirect_uri: String,
    challenge: String,
    scope: String,
}

struct Access {
    user: String,
    scope: String,
    expires: Instant,
}

#[derive(Default)]
struct Grants {
    clients: HashMap<String, Client>,
    codes: HashMap<String, Code>,
    access: HashMap<String, Access>,
    /// Refresh token → (client id, scope).
    refresh: HashMap<String, (String, String)>,
}

/// The fixture's authorization state.
pub(crate) struct Auth {
    base: String,
    oauth: bool,
    dcr: bool,
    prm: bool,
    ttl: Duration,
    step_up: Option<String>,
    users: HashMap<String, String>,
    grants: Mutex<Grants>,
    next: AtomicU64,
}

impl Auth {
    /// The state for `behaviours` on `port`; `None` when `/mcp` is open.
    pub(crate) fn new(behaviours: &Behaviours, port: u16) -> Option<Arc<Self>> {
        if !behaviours.auth_enabled() {
            return None;
        }
        let mut grants = Grants::default();
        grants.clients.insert(
            "preregistered".into(),
            Client {
                secret: None,
                redirect_uris: Vec::new(),
                any_loopback: true,
            },
        );
        grants.clients.insert(
            "m2m".into(),
            Client {
                secret: Some("s3cret".into()),
                redirect_uris: Vec::new(),
                any_loopback: false,
            },
        );
        Some(Arc::new(Self {
            base: format!("http://127.0.0.1:{port}"),
            oauth: behaviours.oauth,
            dcr: !behaviours.oauth_no_dcr,
            prm: !behaviours.oauth_no_prm,
            ttl: Duration::from_secs(behaviours.oauth_ttl.unwrap_or(3600)),
            step_up: behaviours.oauth_step_up.clone(),
            users: behaviours.bearer_users.clone(),
            grants: Mutex::new(grants),
            next: AtomicU64::new(1),
        }))
    }

    fn grants(&self) -> std::sync::MutexGuard<'_, Grants> {
        self.grants.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn mint(&self, prefix: &str) -> String {
        format!("{prefix}-{}", self.next.fetch_add(1, Ordering::SeqCst))
    }

    fn resource(&self) -> String {
        format!("{}/mcp", self.base)
    }

    fn prm_url(&self) -> String {
        format!("{}{PRM_PATH}/mcp", self.base)
    }

    /// The user and scope of a bearer token.
    fn check(&self, token: &str) -> Result<(String, String), &'static str> {
        if let Some(user) = self.users.get(token) {
            return Ok((user.clone(), "mcp".into()));
        }
        let grants = self.grants();
        match grants.access.get(token) {
            Some(access) if access.expires > Instant::now() => {
                Ok((access.user.clone(), access.scope.clone()))
            }
            Some(_) => Err("expired"),
            None => Err("unknown"),
        }
    }

    fn challenge(&self, error: Option<&str>, scope: &str) -> String {
        let mut out = String::from("Bearer");
        if self.oauth && self.prm {
            out.push_str(&format!(" resource_metadata=\"{}\",", self.prm_url()));
        }
        if let Some(error) = error {
            out.push_str(&format!(" error=\"{error}\","));
        }
        out.push_str(&format!(" scope=\"{scope}\""));
        out
    }

    /// Issues an access token (and a refresh token unless `refresh` is false).
    fn issue(&self, client_id: &str, user: &str, scope: &str, refresh: bool) -> Value {
        let access = self.mint("at");
        let mut grants = self.grants();
        grants.access.insert(
            access.clone(),
            Access {
                user: user.to_owned(),
                scope: scope.to_owned(),
                expires: Instant::now() + self.ttl,
            },
        );
        let mut body = json!({
            "access_token": access,
            "token_type": "Bearer",
            "expires_in": self.ttl.as_secs(),
            "scope": scope,
        });
        if refresh {
            let token = self.mint("rt");
            grants
                .refresh
                .insert(token.clone(), (client_id.to_owned(), scope.to_owned()));
            if let Some(object) = body.as_object_mut() {
                object.insert("refresh_token".into(), json!(token));
            }
        }
        body
    }
}

/// The OAuth routes (merged into the fixture's router when `oauth` is on).
pub(crate) fn routes(auth: &Arc<Auth>) -> Router {
    let mut router = Router::new()
        .route("/.well-known/oauth-authorization-server", get(as_metadata))
        .route("/authorize", get(authorize))
        .route("/token", post(token));
    if auth.prm {
        router = router
            .route(PRM_PATH, get(prm))
            .route(&format!("{PRM_PATH}/mcp"), get(prm));
    }
    if auth.dcr {
        router = router.route("/register", post(register));
    }
    router.with_state(auth.clone())
}

async fn prm(State(auth): State<Arc<Auth>>) -> Response {
    json_ok(&json!({
        "resource": auth.resource(),
        "authorization_servers": [auth.base],
        "scopes_supported": ["mcp", "admin"],
        "bearer_methods_supported": ["header"],
    }))
}

async fn as_metadata(State(auth): State<Arc<Auth>>) -> Response {
    let mut meta = json!({
        "issuer": auth.base,
        "authorization_endpoint": format!("{}/authorize", auth.base),
        "token_endpoint": format!("{}/token", auth.base),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token", "client_credentials"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none", "client_secret_basic", "client_secret_post"],
        "scopes_supported": ["mcp", "admin"],
        "authorization_response_iss_parameter_supported": true,
    });
    if auth.dcr
        && let Some(object) = meta.as_object_mut()
    {
        object.insert(
            "registration_endpoint".into(),
            json!(format!("{}/register", auth.base)),
        );
    }
    json_ok(&meta)
}

async fn register(State(auth): State<Arc<Auth>>, body: Bytes) -> Response {
    let Ok(request) = serde_json::from_slice::<Value>(&body) else {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_client_metadata");
    };
    let redirect_uris: Vec<String> = request
        .get("redirect_uris")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if redirect_uris.is_empty() {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_redirect_uri");
    }
    let id = auth.mint("client");
    log!("REGISTERED={id} redirect={}", redirect_uris.join(","));
    auth.grants().clients.insert(
        id.clone(),
        Client {
            secret: None,
            redirect_uris: redirect_uris.clone(),
            any_loopback: false,
        },
    );
    let mut response = json_ok(&json!({
        "client_id": id,
        "redirect_uris": redirect_uris,
        "token_endpoint_auth_method": "none",
        "grant_types": ["authorization_code", "refresh_token"],
    }));
    *response.status_mut() = StatusCode::CREATED;
    response
}

fn loopback_callback(uri: &str) -> bool {
    uri.starts_with("http://127.0.0.1:") || uri.starts_with("http://localhost:")
}

async fn authorize(
    State(auth): State<Arc<Auth>>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let get = |k: &str| q.get(k).cloned().unwrap_or_default();
    let (client_id, redirect) = (get("client_id"), get("redirect_uri"));
    let known = auth.grants().clients.get(&client_id).map(|c| {
        c.redirect_uris.contains(&redirect) || (c.any_loopback && loopback_callback(&redirect))
    });
    match known {
        None => return oauth_error(StatusCode::BAD_REQUEST, "invalid_client"),
        Some(false) => return oauth_error(StatusCode::BAD_REQUEST, "invalid_redirect_uri"),
        Some(true) => {}
    }
    if get("response_type") != "code"
        || get("code_challenge_method") != "S256"
        || get("code_challenge").is_empty()
    {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_request");
    }
    let resource = get("resource");
    let scope = q.get("scope").cloned().unwrap_or_else(|| "mcp".into());
    log!("AUTHORIZE scope={scope} resource={resource}");
    if resource != auth.resource() {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_target");
    }
    let code = auth.mint("code");
    auth.grants().codes.insert(
        code.clone(),
        Code {
            client_id,
            redirect_uri: redirect.clone(),
            challenge: get("code_challenge"),
            scope,
        },
    );
    let mut location = redirect;
    location.push_str(if location.contains('?') { "&" } else { "?" });
    let pairs = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("code", &code)
        .append_pair("state", &get("state"))
        .append_pair("iss", &auth.base)
        .finish();
    location.push_str(&pairs);
    (StatusCode::FOUND, [(header::LOCATION, location)]).into_response()
}

/// The client id and secret from Basic auth or the form.
fn client_credentials(
    headers: &HeaderMap,
    form: &HashMap<String, String>,
) -> (String, Option<String>) {
    let basic = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Basic "))
        .and_then(|b| STANDARD.decode(b).ok())
        .and_then(|b| String::from_utf8(b).ok());
    if let Some((id, secret)) = basic.as_deref().and_then(|b| b.split_once(':')) {
        let dec = |s: &str| {
            url::form_urlencoded::parse(format!("x={s}").as_bytes())
                .next()
                .map(|(_, v)| v.into_owned())
                .unwrap_or_default()
        };
        return (dec(id), Some(dec(secret)));
    }
    (
        form.get("client_id").cloned().unwrap_or_default(),
        form.get("client_secret").cloned(),
    )
}

async fn token(State(auth): State<Arc<Auth>>, headers: HeaderMap, body: Bytes) -> Response {
    let form: HashMap<String, String> = url::form_urlencoded::parse(&body).into_owned().collect();
    let get = |k: &str| form.get(k).cloned().unwrap_or_default();
    let (client_id, secret) = client_credentials(&headers, &form);
    let client_ok = auth
        .grants()
        .clients
        .get(&client_id)
        .map(|c| c.secret.is_none() || c.secret == secret);
    if client_ok != Some(true) {
        return oauth_error(StatusCode::UNAUTHORIZED, "invalid_client");
    }
    let grant = get("grant_type");
    if !matches!(grant.as_str(), "client_credentials") && get("resource") != auth.resource() {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_target");
    }
    match grant.as_str() {
        "authorization_code" => {
            let code = auth.grants().codes.remove(&get("code"));
            let Some(code) = code else {
                return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant");
            };
            let verifier = URL_SAFE_NO_PAD.encode(Sha256::digest(get("code_verifier").as_bytes()));
            if code.client_id != client_id
                || code.redirect_uri != get("redirect_uri")
                || code.challenge != verifier
            {
                return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant");
            }
            log!("TOKEN grant=authorization_code scope={}", code.scope);
            json_ok(&auth.issue(&client_id, "oauth-user", &code.scope, true))
        }
        "refresh_token" => {
            let old = auth.grants().refresh.remove(&get("refresh_token"));
            match old {
                Some((owner, scope)) if owner == client_id => {
                    log!("TOKEN grant=refresh_token");
                    json_ok(&auth.issue(&client_id, "oauth-user", &scope, true))
                }
                _ => oauth_error(StatusCode::BAD_REQUEST, "invalid_grant"),
            }
        }
        "client_credentials" if secret.is_some() => {
            if get("resource") != auth.resource() {
                return oauth_error(StatusCode::BAD_REQUEST, "invalid_target");
            }
            let scope = form.get("scope").cloned().unwrap_or_else(|| "mcp".into());
            log!("TOKEN grant=client_credentials scope={scope}");
            json_ok(&auth.issue(&client_id, &client_id, &scope, false))
        }
        _ => oauth_error(StatusCode::BAD_REQUEST, "unsupported_grant_type"),
    }
}

/// The `/mcp` gate: 401 without a valid token, 403 for a step-up tool without `admin`;
/// `whoami` calls get the user in `arguments._user`.
pub(crate) async fn gate(State(auth): State<Arc<Auth>>, request: Request, next: Next) -> Response {
    let presented = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::to_owned);
    let checked = presented.as_deref().map(|t| auth.check(t));
    let (user, scope) = match checked {
        Some(Ok(found)) => found,
        other => {
            let reason = match other {
                Some(Err(reason)) => reason,
                _ => "missing",
            };
            log!("UNAUTHORIZED reason={reason}");
            let error = (reason != "missing").then_some("invalid_token");
            let mut response = (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
            if let Ok(value) = HeaderValue::from_str(&auth.challenge(error, "mcp")) {
                response
                    .headers_mut()
                    .insert(header::WWW_AUTHENTICATE, value);
            }
            return response;
        }
    };
    let (mut parts, body) = request.into_parts();
    parts.headers.remove(header::CONTENT_LENGTH);
    let Ok(bytes) = axum::body::to_bytes(body, MAX_BODY).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let mut message = serde_json::from_slice::<Value>(&bytes).ok();
    let tool = message
        .as_ref()
        .filter(|m| m.get("method").and_then(Value::as_str) == Some("tools/call"))
        .and_then(|m| m.pointer("/params/name"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    if tool.is_some() && tool == auth.step_up && !scope.split_whitespace().any(|s| s == "admin") {
        log!("STEP_UP tool={}", tool.unwrap_or_default());
        let mut response = (StatusCode::FORBIDDEN, "insufficient scope").into_response();
        if let Ok(value) =
            HeaderValue::from_str(&auth.challenge(Some("insufficient_scope"), "mcp admin"))
        {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, value);
        }
        return response;
    }
    let body = if tool.as_deref() == Some("whoami")
        && let Some(params) = message.as_mut().and_then(|m| m.get_mut("params"))
        && let Some(object) = params.as_object_mut()
    {
        object.insert("arguments".into(), json!({"_user": user}));
        Body::from(message.map(|m| m.to_string()).unwrap_or_default())
    } else {
        Body::from(bytes)
    };
    next.run(Request::from_parts(parts, body)).await
}

fn json_ok(value: &Value) -> Response {
    let mut response = (StatusCode::OK, value.to_string()).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

fn oauth_error(status: StatusCode, error: &str) -> Response {
    let mut response = json_ok(&json!({"error": error}));
    *response.status_mut() = status;
    response
}
