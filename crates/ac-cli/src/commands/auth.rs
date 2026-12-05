//! `auth` (OAuth for remote servers): `login` signs in now, `logout` forgets a sign-in,
//! `status` lists them. `wrap --url … --oauth` and `proxy --upstream-url … --oauth` use
//! the same stored sign-ins, and sign in on their own when none is stored.

use std::{path::PathBuf, sync::Arc};

use ac_proxy::http::oauth::{
    self, Grant, LoginInfo, OAuth, OAuthConfig, OAuthError, Opener, Record, Store,
};

use crate::{
    cli::{AuthAction, AuthLoginArgs, OAuthArgs},
    exit::{ExitCode, Outcome},
    logging::say,
    output, paths,
};

/// Set to print sign-in URLs instead of opening a browser (SSH sessions, CI).
pub const NO_BROWSER_ENV: &str = "AIRCURTAIN_NO_BROWSER";

/// Where sign-ins are stored.
pub fn oauth_dir() -> PathBuf {
    paths::data_dir().join("oauth")
}

/// The OAuth options of one command, whatever their flag names.
#[derive(Debug, Default)]
pub struct Settings<'a> {
    /// A pre-registered client id.
    pub client_id: Option<&'a str>,
    /// The variable holding the client secret.
    pub client_secret_env: Option<&'a str>,
    /// The scopes to ask for.
    pub scope: Option<&'a str>,
    /// The client credentials grant.
    pub client_credentials: bool,
    /// The redirect port.
    pub callback_port: Option<u16>,
    /// Print the URL rather than open a browser.
    pub no_browser: bool,
}

impl<'a> From<&'a OAuthArgs> for Settings<'a> {
    fn from(args: &'a OAuthArgs) -> Self {
        Self {
            client_id: args.oauth_client_id.as_deref(),
            client_secret_env: args.oauth_client_secret_env.as_deref(),
            scope: args.oauth_scope.as_deref(),
            client_credentials: args.oauth_client_credentials,
            callback_port: args.oauth_callback_port,
            no_browser: false,
        }
    }
}

impl<'a> From<&'a AuthLoginArgs> for Settings<'a> {
    fn from(args: &'a AuthLoginArgs) -> Self {
        Self {
            client_id: args.client_id.as_deref(),
            client_secret_env: args.client_secret_env.as_deref(),
            scope: args.scope.as_deref(),
            client_credentials: args.client_credentials,
            callback_port: args.callback_port,
            no_browser: args.no_browser,
        }
    }
}

/// Opens URLs in the default browser, unless [`NO_BROWSER_ENV`] is set.
fn browser() -> Option<Opener> {
    if std::env::var_os(NO_BROWSER_ENV).is_some_and(|v| !v.is_empty()) {
        return None;
    }
    Some(Arc::new(|url: &str| opener::open_browser(url).is_ok()))
}

/// The OAuth settings for `url`.
pub fn config(url: &str, settings: &Settings<'_>) -> Result<OAuthConfig, String> {
    let mut cfg = OAuthConfig::new(url, oauth_dir());
    cfg.client_id = settings.client_id.map(str::to_owned);
    if let Some(var) = settings.client_secret_env {
        let secret = std::env::var(var)
            .ok()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("environment variable {var} is not set"))?;
        cfg.client_secret = Some(secret);
    }
    cfg.scope = settings.scope.map(str::to_owned);
    cfg.grant = if settings.client_credentials {
        Grant::ClientCredentials
    } else {
        Grant::AuthorizationCode
    };
    cfg.callback_port = settings.callback_port;
    cfg.opener = if settings.no_browser { None } else { browser() };
    Ok(cfg)
}

/// OAuth for an HTTP upstream, when `--oauth` is set. Refuses it without a URL, or with
/// a static `Authorization` header (one of them would be ignored).
pub fn for_upstream(
    url: Option<&str>,
    args: &OAuthArgs,
    static_header_names: &[String],
) -> Result<Option<Arc<OAuth>>, String> {
    if !args.oauth {
        return Ok(None);
    }
    let url = url.ok_or("--oauth needs the server URL (--url or --upstream-url)")?;
    if static_header_names
        .iter()
        .any(|n| n.eq_ignore_ascii_case("authorization"))
    {
        return Err("--oauth and --header Authorization can't be combined".into());
    }
    let cfg = config(url, &Settings::from(args))?;
    OAuth::new(cfg).map(Some).map_err(|e| e.to_string())
}

fn exit_for(error: &OAuthError) -> ExitCode {
    match error {
        OAuthError::Config(_) | OAuthError::NoRegistration { .. } => ExitCode::UsageOrConfig,
        _ => ExitCode::Upstream,
    }
}

/// `expires in 59 min`, `expired`, or nothing.
fn expiry(info: &LoginInfo) -> String {
    match info.expires_in {
        Some(secs) if secs <= 0 => "expired".into(),
        Some(secs) if secs < 120 => format!("expires in {secs} s"),
        Some(secs) => format!("expires in {} min", secs / 60),
        None if info.has_token => "no expiry given".into(),
        None => "no token".into(),
    }
}

fn describe(info: &LoginInfo) -> String {
    let client = if info.registered {
        format!("{} (registered by aircurtain)", info.client_id)
    } else {
        info.client_id.clone()
    };
    format!(
        "{}\n  authorization server: {}\n  client: {client}\n  scope: {}\n  token: {}{}",
        info.server_url,
        info.issuer,
        info.scope.as_deref().unwrap_or("(none given)"),
        expiry(info),
        if info.refreshable {
            ", refreshed automatically"
        } else {
            ""
        }
    )
}

/// Runs an `auth` subcommand.
pub fn run(action: &AuthAction) -> Outcome {
    match action {
        AuthAction::Login(args) => login(args),
        AuthAction::Logout { url } => match oauth::logout(&oauth_dir(), url) {
            Ok(true) => {
                output::line(format!("signed out of {url}"));
                ExitCode::Ok.into()
            }
            Ok(false) => {
                output::line(format!("no stored sign-in for {url}"));
                ExitCode::Ok.into()
            }
            Err(error) => {
                say(error.to_string());
                exit_for(&error).into()
            }
        },
        AuthAction::Status => {
            let records: Vec<Record> = Store::new(oauth_dir()).list();
            if records.is_empty() {
                output::line("no stored sign-ins");
            }
            for record in &records {
                output::line(describe(&LoginInfo::of(record)));
            }
            ExitCode::Ok.into()
        }
    }
}

fn login(args: &AuthLoginArgs) -> Outcome {
    let cfg = match config(&args.url, &Settings::from(args)) {
        Ok(cfg) => cfg,
        Err(error) => {
            say(error);
            return ExitCode::UsageOrConfig.into();
        }
    };
    let oauth = match OAuth::new(cfg) {
        Ok(oauth) => oauth,
        Err(error) => {
            say(error.to_string());
            return exit_for(&error).into();
        }
    };
    let rt = match crate::commands::runtime(false) {
        Ok(rt) => rt,
        Err(outcome) => return outcome,
    };
    match rt.block_on(oauth.login()) {
        Ok(info) => {
            output::line(format!("signed in to {}", describe(&info)));
            ExitCode::Ok.into()
        }
        Err(error) => {
            say(error.to_string());
            exit_for(&error).into()
        }
    }
}
