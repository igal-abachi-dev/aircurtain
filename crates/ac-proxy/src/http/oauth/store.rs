//! Stored sign-ins: one JSON file per server URL in `<data dir>/oauth/`.
//!
//! The files hold tokens and client secrets, so they are written atomically and stay
//! private to the user: on Unix the folder is `0700` and the file `0600` (the temp file
//! is created that way); on Windows the per-user data folder's ACL already keeps other
//! users out. `Debug` never prints a secret.

use std::{
    fmt,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use reqwest::Url;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::OAuthError;

/// The file format version.
pub const RECORD_VERSION: u32 = 1;

/// A client registration.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClientReg {
    /// The client id.
    pub client_id: String,
    /// The client secret, for confidential clients.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    /// The redirect URI it was registered with (dynamic registration).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redirect_uri: Option<String>,
    /// Whether aircurtain registered it (RFC 7591) rather than the user.
    #[serde(default)]
    pub registered: bool,
    /// The token endpoint authentication method.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_method: Option<String>,
}

impl fmt::Debug for ClientReg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientReg")
            .field("client_id", &self.client_id)
            .field("has_secret", &self.client_secret.is_some())
            .field("redirect_uri", &self.redirect_uri)
            .field("registered", &self.registered)
            .finish()
    }
}

/// A token set.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Token {
    /// The access token.
    pub access_token: String,
    /// The token type (`Bearer`).
    #[serde(default = "bearer")]
    pub token_type: String,
    /// The refresh token, when the server issued one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    /// When the access token expires (Unix seconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    /// The granted scopes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

fn bearer() -> String {
    "Bearer".into()
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Token")
            .field("token_type", &self.token_type)
            .field("has_refresh_token", &self.refresh_token.is_some())
            .field("expires_at", &self.expires_at)
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

impl Token {
    /// Seconds until expiry (negative once expired); `None` when the server gave no
    /// lifetime.
    pub fn expires_in(&self, now: u64) -> Option<i64> {
        self.expires_at
            .map(|at| i64::try_from(at).unwrap_or(i64::MAX) - i64::try_from(now).unwrap_or(0))
    }
}

/// Everything stored for one server.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Record {
    /// [`RECORD_VERSION`].
    pub version: u32,
    /// The MCP server URL.
    pub server_url: String,
    /// The resource tokens are requested for (RFC 8707).
    pub resource: String,
    /// The authorization server.
    pub issuer: String,
    /// Its token endpoint (refreshes need no discovery).
    pub token_endpoint: String,
    /// The client registration.
    pub client: ClientReg,
    /// The current tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<Token>,
}

/// The current Unix time in seconds.
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The key a server URL is stored under (the fragment never matters).
pub fn normalize(server: &Url) -> String {
    let mut url = server.clone();
    url.set_fragment(None);
    url.to_string()
}

/// The folder of stored sign-ins.
#[derive(Clone, Debug)]
pub struct Store {
    dir: PathBuf,
}

impl Store {
    /// A store in `dir` (created on the first save).
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// The folder.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The file for `server`.
    pub fn path(&self, server: &Url) -> PathBuf {
        let digest = Sha256::digest(normalize(server).as_bytes());
        let key = hex::encode(digest.get(..12).unwrap_or_default());
        self.dir.join(format!("{key}.json"))
    }

    /// The record for `server`, if one is stored.
    pub fn load(&self, server: &Url) -> Result<Option<Record>, OAuthError> {
        let path = self.path(server);
        let text = match std::fs::read(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(OAuthError::Store(format!("{}: {error}", path.display()))),
        };
        let record: Record = serde_json::from_slice(&text)
            .map_err(|e| OAuthError::Store(format!("{}: {e}", path.display())))?;
        Ok((record.server_url == normalize(server)).then_some(record))
    }

    /// Writes `record`.
    pub fn save(&self, record: &Record) -> Result<(), OAuthError> {
        let server = Url::parse(&record.server_url)
            .map_err(|e| OAuthError::Store(format!("bad server URL: {e}")))?;
        create_private_dir(&self.dir)?;
        let bytes =
            serde_json::to_vec_pretty(record).map_err(|e| OAuthError::Store(e.to_string()))?;
        let path = self.path(&server);
        ac_engine::fsutil::atomic_write(&path, &bytes).map_err(|e| OAuthError::Store(e.to_string()))
    }

    /// Deletes the record for `server`; returns whether there was one.
    pub fn delete(&self, server: &Url) -> Result<bool, OAuthError> {
        let path = self.path(server);
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(OAuthError::Store(format!("{}: {error}", path.display()))),
        }
    }

    /// Every stored record, sorted by server URL (unreadable files are skipped).
    pub fn list(&self) -> Vec<Record> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut out: Vec<Record> = entries
            .filter_map(Result::ok)
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| std::fs::read(e.path()).ok())
            .filter_map(|bytes| serde_json::from_slice(&bytes).ok())
            .collect();
        out.sort_by(|a, b| a.server_url.cmp(&b.server_url));
        out
    }
}

fn create_private_dir(dir: &Path) -> Result<(), OAuthError> {
    std::fs::create_dir_all(dir)
        .map_err(|e| OAuthError::Store(format!("{}: {e}", dir.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(url: &str) -> Record {
        Record {
            version: RECORD_VERSION,
            server_url: url.into(),
            resource: url.into(),
            issuer: "https://auth.example.com".into(),
            token_endpoint: "https://auth.example.com/token".into(),
            client: ClientReg {
                client_id: "c1".into(),
                client_secret: Some("client-secret-value".into()),
                redirect_uri: None,
                registered: true,
                auth_method: None,
            },
            token: Some(Token {
                access_token: "access-token-value".into(),
                token_type: "Bearer".into(),
                refresh_token: Some("refresh-token-value".into()),
                expires_at: Some(10),
                scope: None,
            }),
        }
    }

    #[test]
    fn round_trips_and_lists() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("oauth"));
        let url = Url::parse("https://mcp.example.com/mcp").unwrap();
        assert_eq!(store.load(&url).unwrap(), None);
        let rec = record(url.as_str());
        store.save(&rec).unwrap();
        assert_eq!(store.load(&url).unwrap(), Some(rec.clone()));
        assert_eq!(store.list(), vec![rec]);
        assert!(store.delete(&url).unwrap());
        assert!(!store.delete(&url).unwrap());
        assert!(store.list().is_empty());
    }

    #[test]
    fn debug_never_prints_secrets() {
        let text = format!("{:?}", record("https://mcp.example.com/mcp"));
        for secret in [
            "client-secret-value",
            "access-token-value",
            "refresh-token-value",
        ] {
            assert!(!text.contains(secret), "{text}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn files_are_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("oauth"));
        let url = Url::parse("https://mcp.example.com/mcp").unwrap();
        store.save(&record(url.as_str())).unwrap();
        let mode = std::fs::metadata(store.path(&url))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0, "{mode:o}");
    }
}
