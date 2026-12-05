//! `proxy` (plan §4.5, §9.6, §14): a Streamable HTTP firewall in front of a server.
//! Always headless; uses the multi-thread runtime.

use std::{path::Path, sync::Arc, time::Duration};

use ac_engine::{catalog::CatalogHandle, policy::PolicyStore};
use ac_proxy::{
    Session, SessionConfig, UpLink,
    http::{
        ClientToken, HttpDownConfig, HttpUp, HttpUpConfig, SessionFactory, UpAuth,
        down::{self, ForwardAuth},
    },
    process::{CommandSpec, resolve},
    stdio::StdioUp,
};

use crate::{
    cli::{GlobalArgs, ProxyArgs},
    commands::runtime,
    exit::{ExitCode, Outcome},
    logging::say,
    paths,
    policy_locator::{self, LocateArgs},
    wiring::{
        Callouts, FloorFlags, Telemetry, floor_config, load_lock, phase1_pipeline, watch_policy,
    },
};

/// Why the flags can't run.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProxyConfigError {
    /// Neither upstream given.
    #[error("proxy needs --upstream-url URL or --upstream -- <cmd…>")]
    NoUpstream,
    /// A non-loopback bind without a token.
    #[error("listening on {0} (not loopback) needs --client-token or --client-token-file")]
    TokenRequired(std::net::SocketAddr),
    /// The token file is unreadable or empty.
    #[error("cannot read the client token from {0}")]
    TokenFile(String),
}

/// The client token from the flags (a file's contents are trimmed).
pub fn client_token(args: &ProxyArgs) -> Result<Option<String>, ProxyConfigError> {
    if let Some(token) = args.client_token.as_ref().filter(|t| !t.is_empty()) {
        return Ok(Some(token.clone()));
    }
    match &args.client_token_file {
        Some(path) => std::fs::read_to_string(path)
            .ok()
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty())
            .map(Some)
            .ok_or_else(|| ProxyConfigError::TokenFile(path.display().to_string())),
        None => Ok(None),
    }
}

/// Checks the flags: an upstream is named, and a non-loopback bind has a token.
pub fn validate(args: &ProxyArgs, token: Option<&str>) -> Result<(), ProxyConfigError> {
    if args.upstream_url.is_none() && !(args.upstream && !args.command.is_empty()) {
        return Err(ProxyConfigError::NoUpstream);
    }
    if !args.listen.ip().is_loopback() && token.is_none() {
        return Err(ProxyConfigError::TokenRequired(args.listen));
    }
    Ok(())
}

/// Runs `proxy` until Ctrl+C.
pub fn run(global: &GlobalArgs, args: ProxyArgs) -> Outcome {
    let token = match client_token(&args).and_then(|t| validate(&args, t.as_deref()).map(|()| t)) {
        Ok(token) => token,
        Err(error) => {
            say(error.to_string());
            return ExitCode::UsageOrConfig.into();
        }
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| ".".into());
    let locate = LocateArgs {
        policy: args.policy.as_deref(),
        no_policy: false,
        workspace: args.workspace.as_deref(),
        locked: args.locked,
    };
    let opened = match policy_locator::locate(&locate, |k| std::env::var_os(k), &cwd)
        .and_then(|choice| policy_locator::open(&choice, &locate, &args.ctx, &cwd))
    {
        Ok(opened) => opened,
        Err(error) => {
            say(error.to_string());
            return ExitCode::UsageOrConfig.into();
        }
    };
    if !args.listen.ip().is_loopback() {
        say(format!(
            "warning: listening on {} beyond this machine; every request must carry the client token",
            args.listen
        ));
    }
    let source = opened.store.current().source.clone();
    say(policy_locator::startup_line(
        opened.mode(),
        source.as_ref().map(|s| s.path.as_path()),
    ));
    let rt = match runtime(true) {
        Ok(rt) => rt,
        Err(outcome) => return outcome,
    };
    rt.block_on(serve(global, args, token, opened.store))
}

fn factory(
    args: &ProxyArgs,
    telemetry: &Telemetry,
    policy: Arc<PolicyStore>,
) -> Result<SessionFactory, Outcome> {
    let sink = telemetry.sink.clone();
    let store_ctl = telemetry.store_ctl.clone();
    let floor_flags = FloorFlags {
        allow_private_net: &args.allow_private_net,
        ssrf_resolve: args.ssrf_resolve,
        max_frame_bytes: args.max_frame_bytes,
        max_inflight: args.max_inflight,
        unsafe_ignore_lock: args.unsafe_ignore_lock,
    };
    let floor = floor_config(floor_flags, policy.current().floor.as_ref()).map_err(|error| {
        say(error);
        Outcome::Code(ExitCode::UsageOrConfig)
    })?;
    let (limits, unsafe_flags) = (floor.limits(), floor.unsafe_flags_json());
    let cwd = std::env::current_dir().unwrap_or_else(|_| ".".into());
    let lock =
        load_lock(args.lock || args.locked, args.workspace.as_deref(), &cwd).map_err(|error| {
            say(error);
            Outcome::Code(ExitCode::UsageOrConfig)
        })?;
    let callouts = Callouts::load(args.mocks.as_deref())
        .map_err(|error| {
            say(error);
            Outcome::Code(ExitCode::UsageOrConfig)
        })?
        .with_holds(store_ctl.clone());
    let mode = policy.current().mode;
    let oauth = super::auth::for_upstream(args.upstream_url.as_deref(), &args.oauth, &[]).map_err(
        |error| {
            say(error);
            Outcome::Code(ExitCode::UsageOrConfig)
        },
    )?;
    let deps = move |catalog: CatalogHandle| ac_proxy::SessionDeps {
        pipeline: phase1_pipeline(sink.clone(), store_ctl.clone(), &floor, &callouts),
        sink: sink.clone(),
        store_ctl: store_ctl.clone(),
        catalog,
        holds: callouts.hold_broker(),
        lock: lock.clone(),
        policy: policy.clone(),
        mocks: callouts.mocks.clone(),
    };
    let config = move |seq| {
        let mut cfg = SessionConfig::new(ulid::Ulid::new().to_string(), "proxy");
        cfg.mode = "proxy".into();
        cfg.policy_mode = mode;
        cfg.limits = limits;
        cfg.unsafe_flags = unsafe_flags.clone();
        cfg.seq = seq;
        cfg
    };
    if let Some(url) = args.upstream_url.clone() {
        let name: Arc<str> = Arc::from(args.name.clone().unwrap_or_else(|| host_of(&url)));
        return Ok(Arc::new(move |down, seq, forwarded| {
            let mut cfg = config(seq.clone());
            cfg.name = name.clone();
            let catalog = CatalogHandle::default();
            let mut http = HttpUpConfig::new(url.clone());
            http.seq = seq;
            http.auth = forwarded
                .map(UpAuth::Forwarded)
                .or_else(|| oauth.clone().map(UpAuth::OAuth));
            http.limits = cfg.limits;
            let up = HttpUp::new(http, catalog.clone()).map_err(|e| e.to_string())?;
            Ok(Session::spawn(cfg, down, UpLink::Http(up), deps(catalog)))
        }));
    }
    let (program, rest) = args
        .command
        .split_first()
        .ok_or(Outcome::Code(ExitCode::UsageOrConfig))?;
    let spec = CommandSpec {
        program: program.clone(),
        args: rest.to_vec(),
        env: Vec::new(),
        cwd: None,
    };
    let cmd = resolve(&spec, &std::env::var_os("PATH").unwrap_or_default()).map_err(|error| {
        say(format!("cannot start the MCP server: {error}"));
        Outcome::Code(ExitCode::Upstream)
    })?;
    let name: Arc<str> = Arc::from(args.name.clone().unwrap_or_else(|| {
        Path::new(program)
            .file_stem()
            .map_or_else(|| program.clone(), |s| s.to_string_lossy().into_owned())
    }));
    Ok(Arc::new(move |down, seq, _forwarded| {
        let mut cfg = config(seq.clone());
        cfg.name = name.clone();
        cfg.command = Some(cmd.clone());
        let up = StdioUp::spawn(&cmd, &cfg.limits, seq, cfg.id.clone(), None)
            .map_err(|e| e.to_string())?;
        Ok(Session::spawn(
            cfg,
            down,
            UpLink::Stdio(up),
            deps(CatalogHandle::default()),
        ))
    }))
}

fn host_of(url: &str) -> String {
    url.split("://")
        .nth(1)
        .and_then(|rest| rest.split(['/', ':']).next())
        .filter(|h| !h.is_empty())
        .unwrap_or("upstream")
        .to_owned()
}

async fn serve(
    global: &GlobalArgs,
    args: ProxyArgs,
    token: Option<String>,
    policy: Arc<PolicyStore>,
) -> Outcome {
    let telemetry = Telemetry::open(&paths::db_path(global.db.as_deref()), Vec::new());
    // Sessions come and go; reload outcomes go to stderr only.
    let (_policy_watcher, _events) = watch_policy(&policy, None, telemetry.store_ctl.clone());
    let factory = match factory(&args, &telemetry, policy) {
        Ok(factory) => factory,
        Err(outcome) => {
            telemetry.close();
            return outcome;
        }
    };
    let listener = match tokio::net::TcpListener::bind(args.listen).await {
        Ok(listener) => listener,
        Err(error) => {
            say(format!("cannot listen on {}: {error}", args.listen));
            telemetry.close();
            return ExitCode::UsageOrConfig.into();
        }
    };
    let addr = listener.local_addr().unwrap_or(args.listen);
    let mut cfg =
        HttpDownConfig::for_listen(addr, &args.allowed_hosts, args.upstream_url.is_some());
    cfg.client_token = token.map(|token| ClientToken {
        token: Arc::from(token),
        forward_auth: args.forward_auth,
    });
    cfg.forward_auth = args
        .upstream_url
        .clone()
        .filter(|_| args.forward_auth)
        .map(|upstream| ForwardAuth {
            upstream,
            public_url: args.public_url.clone(),
        });
    let router = down::router(cfg, factory);
    say(format!("proxy listening on http://{addr}/mcp"));
    let served = axum::serve(listener, router)
        .with_graceful_shutdown(ac_proxy::supervisor::shutdown_signal())
        .await;
    // Let sessions see their streams close before the store goes away.
    tokio::time::sleep(Duration::from_millis(100)).await;
    telemetry.close();
    match served {
        Ok(()) => ExitCode::Ok.into(),
        Err(error) => {
            say(format!("proxy stopped: {error}"));
            ExitCode::Internal.into()
        }
    }
}
