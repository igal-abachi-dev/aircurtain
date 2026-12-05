//! OAuth for remote MCP servers (MCP authorization, 2025-11-25): aircurtain signs in
//! to a server the way an MCP host would, so `wrap --url` and `proxy --upstream-url`
//! can front servers that need OAuth.
//!
//! - **Discovery:** the server's 401 challenge (or the well-known URLs) leads to the
//!   protected-resource metadata, which names the authorization server.
//! - **Client:** a pre-registered client id (`--oauth-client-id`), the one registered on
//!   an earlier sign-in, or a new dynamic registration (RFC 7591).
//! - **Sign-in:** authorization code with PKCE (S256), the `resource` parameter
//!   (RFC 8707), and a loopback redirect on `127.0.0.1` (RFC 8252); or the client
//!   credentials grant for machine-to-machine clients.
//! - **Use:** the access token goes on every request; it is refreshed a minute before it
//!   expires, and a 401 triggers one refresh (or a new sign-in) and a retry. A 403 with
//!   `insufficient_scope` signs in again with the larger scope (step-up).
//!
//! Tokens are stored per server URL in a private file ([`store`]); every process that
//! fronts the same server shares them. Renewals are single-flight within a process,
//! and a refresh token rotated by another process is picked up from the file.

pub mod challenge;
pub mod discovery;
pub mod flow;
pub mod store;

use std::{fmt, path::PathBuf, sync::Arc, time::Duration};

use reqwest::{Client, Url, header::HeaderValue};
use tokio::sync::Mutex;

pub use challenge::Challenge;
pub use store::{ClientReg, Record, Store, Token};

use super::client::{ClientOpts, build_client};

/// Refresh a token this many seconds before it expires.
pub const REFRESH_SKEW_SECS: i64 = 60;
/// How long a browser sign-in may take by default.
pub const DEFAULT_LOGIN_TIMEOUT: Duration = Duration::from_secs(300);

/// Why OAuth failed.
#[derive(Debug, thiserror::Error)]
pub enum OAuthError {
    /// The metadata could not be found or is invalid.
    #[error("OAuth discovery failed: {0}")]
    Discovery(String),
    /// The server needs a pre-registered client.
    #[error(
        "{issuer} does not offer dynamic client registration; register an OAuth app with it and pass --oauth-client-id (and the secret with --oauth-client-secret-env)"
    )]
    NoRegistration {
        /// The authorization server.
        issuer: String,
    },
    /// Dynamic registration failed.
    #[error("client registration failed: {0}")]
    Registration(String),
    /// The token endpoint refused or failed.
    #[error("the token request failed: {0}")]
    Token(String),
    /// The grant (code or refresh token) is expired or revoked.
    #[error("the authorization server refused the grant (expired or revoked)")]
    InvalidGrant,
    /// The user or the server declined the sign-in.
    #[error("sign-in was not completed: {0}")]
    Denied(String),
    /// The loopback redirect could not be served.
    #[error("the sign-in redirect could not be received: {0}")]
    Callback(String),
    /// Nobody finished the sign-in in time.
    #[error("no sign-in within {0} s")]
    Timeout(u64),
    /// A sign-in is needed and this process may not start one.
    #[error("sign-in needed: run `aircurtain auth login {0}`")]
    LoginRequired(String),
    /// The server doesn't support PKCE with S256.
    #[error(
        "the authorization server does not advertise PKCE with S256; aircurtain will not sign in without it"
    )]
    NoPkce,
    /// The token file could not be read or written.
    #[error("the stored sign-in could not be read or written: {0}")]
    Store(String),
    /// Bad settings.
    #[error("{0}")]
    Config(String),
}

/// Which OAuth grant to use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Grant {
    /// A user signs in in the browser (authorization code + PKCE).
    #[default]
    AuthorizationCode,
    /// A machine client with its own secret (no user).
    ClientCredentials,
}

/// Opens a URL in the user's browser; returns whether it did.
pub type Opener = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// OAuth settings for one server.
#[derive(Clone)]
pub struct OAuthConfig {
    /// The MCP server URL.
    pub server_url: String,
    /// Where sign-ins are stored.
    pub store_dir: PathBuf,
    /// A pre-registered client id.
    pub client_id: Option<String>,
    /// Its secret (confidential clients).
    pub client_secret: Option<String>,
    /// The scopes to ask for, overriding what the server suggests.
    pub scope: Option<String>,
    /// The grant.
    pub grant: Grant,
    /// The loopback port for the redirect (a pre-registered client may need a fixed one).
    pub callback_port: Option<u16>,
    /// Opens the sign-in page; `None` only prints its URL.
    pub opener: Option<Opener>,
    /// Whether a rejected request may start a browser sign-in.
    pub interactive: bool,
    /// How long a browser sign-in may take.
    pub login_timeout: Duration,
}

impl OAuthConfig {
    /// Settings for `server_url` with sign-ins stored in `store_dir`.
    pub fn new(server_url: impl Into<String>, store_dir: impl Into<PathBuf>) -> Self {
        Self {
            server_url: server_url.into(),
            store_dir: store_dir.into(),
            client_id: None,
            client_secret: None,
            scope: None,
            grant: Grant::AuthorizationCode,
            callback_port: None,
            opener: None,
            interactive: true,
            login_timeout: DEFAULT_LOGIN_TIMEOUT,
        }
    }
}

impl fmt::Debug for OAuthConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthConfig")
            .field("server_url", &self.server_url)
            .field("client_id", &self.client_id)
            .field("has_secret", &self.client_secret.is_some())
            .field("scope", &self.scope)
            .field("grant", &self.grant)
            .field("interactive", &self.interactive)
            .finish_non_exhaustive()
    }
}

/// What `auth login` and `auth status` show (never a token).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginInfo {
    /// The MCP server.
    pub server_url: String,
    /// The authorization server.
    pub issuer: String,
    /// The client id.
    pub client_id: String,
    /// Whether aircurtain registered the client.
    pub registered: bool,
    /// The granted scopes.
    pub scope: Option<String>,
    /// Seconds until the access token expires (`None`: no lifetime given, or no token).
    pub expires_in: Option<i64>,
    /// Whether there is an access token.
    pub has_token: bool,
    /// Whether it can be refreshed without the browser.
    pub refreshable: bool,
}

impl LoginInfo {
    /// The summary of a stored record.
    pub fn of(record: &Record) -> Self {
        let token = record.token.as_ref();
        Self {
            server_url: record.server_url.clone(),
            issuer: record.issuer.clone(),
            client_id: record.client.client_id.clone(),
            registered: record.client.registered,
            scope: token.and_then(|t| t.scope.clone()),
            expires_in: token.and_then(|t| t.expires_in(store::now())),
            has_token: token.is_some(),
            refreshable: token.is_some_and(|t| t.refresh_token.is_some()),
        }
    }
}

/// OAuth for one server: hands out the `Authorization` header and renews it.
pub struct OAuth {
    cfg: OAuthConfig,
    url: Url,
    client: Client,
    store: Store,
    state: Mutex<Option<Record>>,
}

impl fmt::Debug for OAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuth")
            .field("server", &self.url.as_str())
            .field("cfg", &self.cfg)
            .finish_non_exhaustive()
    }
}

fn say(message: &str) {
    crate::session::warn(message);
}

fn header_of(state: &Option<Record>) -> Option<HeaderValue> {
    let token = state.as_ref()?.token.as_ref()?;
    let mut value = HeaderValue::from_str(&format!("Bearer {}", token.access_token)).ok()?;
    value.set_sensitive(true);
    Some(value)
}

fn expiring(state: &Option<Record>) -> bool {
    state
        .as_ref()
        .and_then(|r| r.token.as_ref())
        .and_then(|t| t.expires_in(store::now()))
        .is_some_and(|left| left < REFRESH_SKEW_SECS)
}

/// The union of two space-separated scope lists, in order.
fn union_scopes(a: Option<&str>, b: Option<&str>) -> Option<String> {
    let mut out: Vec<&str> = Vec::new();
    for scope in a.into_iter().chain(b).flat_map(str::split_whitespace) {
        if !out.contains(&scope) {
            out.push(scope);
        }
    }
    (!out.is_empty()).then(|| out.join(" "))
}

impl OAuth {
    /// OAuth for `cfg.server_url`, starting from the stored sign-in (if any).
    pub fn new(cfg: OAuthConfig) -> Result<Arc<Self>, OAuthError> {
        let url = Url::parse(&cfg.server_url)
            .map_err(|e| OAuthError::Config(format!("invalid server URL: {e}")))?;
        if !discovery::secure(&url) {
            return Err(OAuthError::Config(
                "OAuth needs an https server URL (or http to localhost)".into(),
            ));
        }
        if cfg.grant == Grant::ClientCredentials
            && (cfg.client_id.is_none() || cfg.client_secret.is_none())
        {
            return Err(OAuthError::Config(
                "the client credentials grant needs --oauth-client-id and --oauth-client-secret-env"
                    .into(),
            ));
        }
        let client =
            build_client(ClientOpts::default()).map_err(|e| OAuthError::Config(e.to_string()))?;
        let store = Store::new(&cfg.store_dir);
        let record = store.load(&url).unwrap_or_else(|error| {
            say(&error.to_string());
            None
        });
        Ok(Arc::new(Self {
            cfg,
            url,
            client,
            store,
            state: Mutex::new(record),
        }))
    }

    /// The server URL.
    pub fn server(&self) -> &Url {
        &self.url
    }

    /// The header for the next request: the stored token, refreshed first when it
    /// expires within a minute. `None` before the first sign-in.
    pub async fn authorization(&self) -> Option<HeaderValue> {
        let mut state = self.state.lock().await;
        if header_of(&state).is_none() || expiring(&state) {
            // Another process may have signed in or refreshed.
            if let Ok(Some(disk)) = self.store.load(&self.url) {
                *state = Some(disk);
            }
        }
        if expiring(&state)
            && let Err(error) = self.renew(&mut state).await
        {
            say(&format!(
                "could not refresh the token for {}: {error}",
                self.url
            ));
        }
        header_of(&state)
    }

    /// The server refused the request that carried `used` (or none) with `challenge`:
    /// get a better token. A refresh comes first; then the client credentials grant, or
    /// a browser sign-in when this process may start one. The work runs on its own
    /// task, so a request that gives up doesn't abort a sign-in half-way.
    pub async fn recover(
        self: &Arc<Self>,
        used: Option<HeaderValue>,
        challenge: Option<Challenge>,
    ) -> Result<(), OAuthError> {
        let this = self.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let _ = tx.send(this.recover_now(used, challenge).await);
        });
        rx.await
            .unwrap_or_else(|_| Err(OAuthError::Config("the sign-in task stopped".into())))
    }

    async fn recover_now(
        &self,
        used: Option<HeaderValue>,
        challenge: Option<Challenge>,
    ) -> Result<(), OAuthError> {
        let mut state = self.state.lock().await;
        if let Ok(Some(disk)) = self.store.load(&self.url) {
            *state = Some(disk);
        }
        let step_up = challenge
            .as_ref()
            .is_some_and(Challenge::insufficient_scope);
        let current = header_of(&state);
        if !step_up && current.is_some() && current != used {
            // Someone renewed it while this request was out.
            return Ok(());
        }
        if !step_up && current.is_some() {
            match self.renew(&mut state).await {
                Ok(()) => return Ok(()),
                Err(OAuthError::LoginRequired(_) | OAuthError::InvalidGrant) => {}
                Err(error) => say(&format!("token refresh failed: {error}")),
            }
        }
        if self.cfg.grant == Grant::AuthorizationCode && !self.cfg.interactive {
            return Err(OAuthError::LoginRequired(self.url.to_string()));
        }
        self.sign_in(&mut state, challenge.as_ref()).await
    }

    /// A full sign-in now (`aircurtain auth login`).
    pub async fn login(&self) -> Result<LoginInfo, OAuthError> {
        let mut state = self.state.lock().await;
        self.sign_in(&mut state, None).await?;
        state
            .as_ref()
            .map(LoginInfo::of)
            .ok_or_else(|| OAuthError::Config("no sign-in was stored".into()))
    }

    /// A new access token from the refresh token (or the client credentials grant).
    async fn renew(&self, state: &mut Option<Record>) -> Result<(), OAuthError> {
        let login_required = || OAuthError::LoginRequired(self.url.to_string());
        let record = state.as_mut().ok_or_else(login_required)?;
        if self.cfg.grant == Grant::ClientCredentials {
            let scope = record.token.as_ref().and_then(|t| t.scope.clone());
            let token = self.client_credentials(record, scope.as_deref()).await?;
            record.token = Some(token);
            return self.store.save(record);
        }
        let old = record.token.clone();
        let refresh = old
            .as_ref()
            .and_then(|t| t.refresh_token.clone())
            .ok_or_else(login_required)?;
        let result = flow::token_request(
            &self.client,
            &record.token_endpoint,
            &record.client,
            &[],
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", &refresh),
                ("resource", &record.resource),
            ],
        )
        .await;
        match result {
            Ok(mut token) => {
                if token.refresh_token.is_none() {
                    token.refresh_token = Some(refresh);
                }
                if token.scope.is_none() {
                    token.scope = old.and_then(|t| t.scope);
                }
                record.token = Some(token);
                self.store.save(record)
            }
            Err(OAuthError::InvalidGrant) => {
                // Another process may have rotated the refresh token: take its result.
                if let Ok(Some(disk)) = self.store.load(&self.url)
                    && disk.token.is_some()
                    && disk.token != old
                {
                    *record = disk;
                    return Ok(());
                }
                record.token = None;
                let _ = self.store.save(record);
                Err(OAuthError::InvalidGrant)
            }
            Err(error) => Err(error),
        }
    }

    async fn client_credentials(
        &self,
        record: &Record,
        scope: Option<&str>,
    ) -> Result<Token, OAuthError> {
        let mut params = vec![
            ("grant_type", "client_credentials"),
            ("resource", record.resource.as_str()),
        ];
        if let Some(scope) = scope {
            params.push(("scope", scope));
        }
        flow::token_request(
            &self.client,
            &record.token_endpoint,
            &record.client,
            &[],
            &params,
        )
        .await
    }

    /// Discovery, client registration and a new token.
    async fn sign_in(
        &self,
        state: &mut Option<Record>,
        challenge: Option<&Challenge>,
    ) -> Result<(), OAuthError> {
        let challenge = match challenge {
            Some(challenge) => Some(challenge.clone()),
            None => discovery::probe(&self.client, &self.url).await?,
        };
        let hint = challenge
            .as_ref()
            .and_then(|c| c.resource_metadata.as_deref());
        let prm = discovery::protected_resource(&self.client, &self.url, hint).await?;
        let (resource, issuer, prm_scopes) = match prm {
            Some(prm) => {
                let issuer = prm.authorization_servers.first().cloned().ok_or_else(|| {
                    OAuthError::Discovery(format!(
                        "the metadata for {} names no authorization server",
                        self.url
                    ))
                })?;
                (prm.resource, issuer, prm.scopes_supported)
            }
            // Servers from before RFC 9728 (MCP 2025-03-26) host the authorization
            // server metadata at their own origin.
            None => (
                store::normalize(&self.url),
                self.url.origin().ascii_serialization(),
                Vec::new(),
            ),
        };
        let issuer_url = Url::parse(&issuer)
            .ok()
            .filter(discovery::secure)
            .ok_or_else(|| OAuthError::Discovery(format!("bad issuer URL {issuer}")))?;
        let meta = discovery::auth_server(&self.client, &issuer_url).await?;
        let granted = state
            .as_ref()
            .and_then(|r| r.token.as_ref())
            .and_then(|t| t.scope.clone());
        let scope = match (&self.cfg.scope, &challenge) {
            (Some(scope), _) => Some(scope.clone()),
            (None, Some(c)) if c.insufficient_scope() => {
                union_scopes(granted.as_deref(), c.scope.as_deref())
            }
            (None, Some(Challenge { scope: Some(s), .. })) => Some(s.clone()),
            _ => (!prm_scopes.is_empty()).then(|| prm_scopes.join(" ")),
        };
        let mut record = Record {
            version: store::RECORD_VERSION,
            server_url: store::normalize(&self.url),
            resource,
            issuer: meta.issuer.clone(),
            token_endpoint: meta.token_endpoint.clone(),
            client: ClientReg {
                client_id: self.cfg.client_id.clone().unwrap_or_default(),
                client_secret: self.cfg.client_secret.clone(),
                redirect_uri: None,
                registered: false,
                auth_method: None,
            },
            token: None,
        };
        if self.cfg.grant == Grant::ClientCredentials {
            record.client.auth_method = Some(flow::auth_method(
                &record.client,
                &meta.token_endpoint_auth_methods_supported,
            ));
            let token = self.client_credentials(&record, scope.as_deref()).await?;
            record.token = Some(token);
        } else {
            let previous = state
                .as_ref()
                .filter(|r| r.issuer == meta.issuer && r.client.registered)
                .map(|r| r.client.clone());
            let (client, token) = self
                .authorize(&meta, &record.resource, scope.as_deref(), previous)
                .await?;
            record.client = client;
            record.token = Some(token);
        }
        self.store.save(&record)?;
        *state = Some(record);
        Ok(())
    }

    /// The browser part: a client, the loopback redirect, the code and its exchange.
    async fn authorize(
        &self,
        meta: &discovery::AuthServer,
        resource: &str,
        scope: Option<&str>,
        previous: Option<ClientReg>,
    ) -> Result<(ClientReg, Token), OAuthError> {
        let endpoint = meta.authorization_endpoint.as_deref().ok_or_else(|| {
            OAuthError::Discovery(format!("{} has no authorization endpoint", meta.issuer))
        })?;
        if !meta
            .code_challenge_methods_supported
            .iter()
            .any(|m| m == "S256")
        {
            return Err(OAuthError::NoPkce);
        }
        let mut client = match &self.cfg.client_id {
            Some(id) => Some(ClientReg {
                client_id: id.clone(),
                client_secret: self.cfg.client_secret.clone(),
                redirect_uri: None,
                registered: false,
                auth_method: None,
            }),
            None => previous,
        };
        let preferred = self
            .cfg
            .callback_port
            .or_else(|| {
                client
                    .as_ref()
                    .and_then(|c| c.redirect_uri.as_deref())
                    .and_then(flow::port_of)
            })
            .unwrap_or_else(|| flow::preferred_port(self.url.as_str()));
        let callback = flow::Callback::bind(Some(preferred)).await?;
        let redirect = flow::redirect_uri(callback.port);
        let stale = client
            .as_ref()
            .is_none_or(|c| c.registered && c.redirect_uri.as_deref() != Some(redirect.as_str()));
        if stale {
            client = Some(flow::register(&self.client, meta, &redirect, scope).await?);
        }
        let mut client = client.ok_or_else(|| OAuthError::Registration("no client".into()))?;
        if client.auth_method.is_none() {
            client.auth_method = Some(flow::auth_method(
                &client,
                &meta.token_endpoint_auth_methods_supported,
            ));
        }
        let pkce = flow::pkce();
        let state = flow::random_token(24);
        let url = flow::authorize_url(
            endpoint,
            &client.client_id,
            &redirect,
            &pkce,
            &state,
            scope,
            resource,
        )?;
        let opened = self
            .cfg
            .opener
            .as_ref()
            .is_some_and(|open| open(url.as_str()));
        let host = self.url.host_str().unwrap_or("the server");
        if opened {
            say(&format!(
                "sign in to {host} in the browser window that opened (or open {url})"
            ));
        } else {
            say(&format!(
                "to sign in to {host}, open this URL in a browser: {url}"
            ));
        }
        let code = callback
            .wait(&state, &meta.issuer, self.cfg.login_timeout)
            .await?;
        let token = flow::token_request(
            &self.client,
            &meta.token_endpoint,
            &client,
            &meta.token_endpoint_auth_methods_supported,
            &[
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("redirect_uri", &redirect),
                ("code_verifier", &pkce.verifier),
                ("resource", resource),
            ],
        )
        .await?;
        say(&format!("signed in to {host}"));
        Ok((client, token))
    }
}

/// Deletes the stored sign-in for `server_url`; returns whether there was one.
pub fn logout(store_dir: &std::path::Path, server_url: &str) -> Result<bool, OAuthError> {
    let url = Url::parse(server_url)
        .map_err(|e| OAuthError::Config(format!("invalid server URL: {e}")))?;
    Store::new(store_dir).delete(&url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_union_keeps_order_without_duplicates() {
        assert_eq!(
            union_scopes(Some("a b"), Some("b c")).as_deref(),
            Some("a b c")
        );
        assert_eq!(union_scopes(None, None), None);
    }

    #[test]
    fn plain_http_to_a_remote_host_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let error =
            OAuth::new(OAuthConfig::new("http://mcp.example.com/mcp", dir.path())).unwrap_err();
        assert!(error.to_string().contains("https"), "{error}");
        assert!(OAuth::new(OAuthConfig::new("http://127.0.0.1:9/mcp", dir.path())).is_ok());
    }

    #[test]
    fn client_credentials_need_id_and_secret() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = OAuthConfig::new("https://mcp.example.com/mcp", dir.path());
        cfg.grant = Grant::ClientCredentials;
        assert!(OAuth::new(cfg.clone()).is_err());
        cfg.client_id = Some("m2m".into());
        cfg.client_secret = Some("s".into());
        assert!(OAuth::new(cfg).is_ok());
    }
}
