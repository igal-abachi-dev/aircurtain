//! `wrap` (plan §4.5, §14, §15.1): stdio proxy around a server, or a bridge to an HTTP
//! one. stdout is the MCP channel here: nothing in this module writes to it.

use std::{path::Path, sync::Arc};

use ac_engine::PolicyMode;
use ac_proxy::{
    SessionConfig, UpLink,
    control::ControlEndpoint,
    http::{HttpUp, HttpUpConfig, StaticHeaders},
    process::CommandSpec,
    replay::SandboxSpec,
    supervisor::{WrapOptions, shutdown_signal, spawn_over_stdio, start_stdio, supervise},
};

use crate::{
    cli::{GlobalArgs, WrapArgs},
    commands::{not_implemented, runtime},
    exit::{ExitCode, Outcome},
    logging::say,
    paths,
    policy_locator::{self, DEV_BANNER, LocateArgs},
    wiring::{Telemetry, announce_hub, interactive, session_deps, start_hub},
};

/// The server's display name: `--name`, else the command's file stem, else the URL host.
pub fn server_name(args: &WrapArgs) -> String {
    if let Some(name) = &args.name {
        return name.clone();
    }
    if let Some(program) = args.command.first() {
        return Path::new(program)
            .file_stem()
            .map_or_else(|| program.clone(), |s| s.to_string_lossy().into_owned());
    }
    args.url
        .as_deref()
        .and_then(|u| u.split("://").nth(1))
        .and_then(|rest| rest.split(['/', ':']).next())
        .unwrap_or("server")
        .to_owned()
}

/// Runs `wrap`.
pub fn run(global: &GlobalArgs, args: WrapArgs) -> Outcome {
    let cwd = std::env::current_dir().unwrap_or_else(|_| ".".into());
    let locate = LocateArgs {
        policy: args.policy.as_deref(),
        no_policy: args.no_policy,
        workspace: args.workspace.as_deref(),
        locked: args.locked,
    };
    let choice = policy_locator::locate(&locate, |k| std::env::var_os(k), &cwd)
        .and_then(|choice| policy_locator::phase1(&choice).map(|()| choice));
    if let Err(error) = choice {
        say(error.to_string());
        return ExitCode::UsageOrConfig.into();
    }
    if args.command.is_empty() && args.url.is_none() {
        say("wrap needs the server command after `--`, or --url URL");
        return ExitCode::UsageOrConfig.into();
    }
    let lock = if args.lock {
        let dir = args.workspace.clone().unwrap_or_else(|| cwd.clone());
        let path = dir.join(ac_engine::lock::LOCKFILE_NAME);
        match ac_engine::lock::LockFile::read(&path) {
            Ok(file) => Arc::new(file.snapshot()),
            Err(error) => {
                say(format!(
                    "--lock: {error} (create it with `aircurtain lock`)"
                ));
                return ExitCode::UsageOrConfig.into();
            }
        }
    } else {
        Arc::default()
    };
    if args.chaos.is_some() {
        return not_implemented("wrap --chaos", "E12-EN03-T05");
    }
    if args.upstream_timeout.is_some() {
        tracing::warn!("--upstream-timeout is not applied yet; requests use the default limits");
    }
    let headers = match StaticHeaders::from_env(&args.headers) {
        Ok(headers) => headers,
        Err(error) => {
            say(error.to_string());
            return ExitCode::UsageOrConfig.into();
        }
    };
    say(DEV_BANNER);
    let rt = match runtime(false) {
        Ok(rt) => rt,
        Err(outcome) => return outcome,
    };
    let outcome = rt.block_on(wrap(global, args, headers, lock));
    // The stdin reader is a blocking read that only returns when the host closes our
    // stdin; when the session ends for another reason (the server crashed, a signal),
    // dropping the runtime would wait for it forever.
    rt.shutdown_background();
    outcome
}

async fn wrap(
    global: &GlobalArgs,
    args: WrapArgs,
    headers: StaticHeaders,
    lock: Arc<ac_engine::lock::LockSnapshot>,
) -> Outcome {
    let db = paths::db_path(global.db.as_deref());
    let telemetry = Telemetry::open(&db, headers.names());
    let mut cfg = SessionConfig::new(ulid::Ulid::new().to_string(), server_name(&args));
    cfg.mode = if args.url.is_some() { "bridge" } else { "wrap" }.into();
    cfg.policy_mode = PolicyMode::Dev;
    cfg.restart = args.restart;
    let mut deps = session_deps(&telemetry);
    deps.lock = lock;
    let pipeline = deps.pipeline.clone();
    let catalog = deps.catalog.clone();
    let store_ctl = telemetry.store_ctl.clone();
    let (limits, name) = (cfg.limits, cfg.name.clone());

    let (session, sandbox) = match &args.url {
        Some(url) => {
            let mut http = HttpUpConfig::new(url.clone());
            http.headers = headers.into_pairs();
            http.limits = cfg.limits;
            http.seq = cfg.seq.clone();
            let up = match HttpUp::new(http, catalog.clone()) {
                Ok(up) => up,
                Err(error) => {
                    say(format!("cannot reach the MCP server: {error}"));
                    telemetry.close();
                    return ExitCode::Upstream.into();
                }
            };
            (spawn_over_stdio(cfg, UpLink::Http(up), deps), None)
        }
        None => {
            let (program, rest) = match args.command.split_first() {
                Some(split) => split,
                None => return ExitCode::UsageOrConfig.into(),
            };
            let options = WrapOptions {
                spec: CommandSpec {
                    program: program.clone(),
                    args: rest.to_vec(),
                    env: Vec::new(),
                    cwd: None,
                },
                path_env: std::env::var_os("PATH").unwrap_or_default(),
                cfg,
                deps,
            };
            match start_stdio(options) {
                Ok(started) => {
                    let sandbox = SandboxSpec {
                        command: started.command,
                        pipeline,
                        catalog,
                        limits,
                        name: Arc::clone(&name),
                        policy_mode: PolicyMode::Dev,
                    };
                    (started.session, Some(sandbox))
                }
                Err(code) => {
                    telemetry.close();
                    return Outcome::Raw(code);
                }
            }
        }
    };

    let control = match ControlEndpoint::serve(session.control(), session.shared(), sandbox).await {
        Ok(control) => Some(control),
        Err(error) => {
            tracing::warn!("no control endpoint (replay from the UI is unavailable): {error}");
            None
        }
    };
    let hub = if args.headless {
        None
    } else {
        announce_hub(
            start_hub(args.ui_port, &db).await,
            args.open || interactive(),
        )
    };

    let code = supervise(session, shutdown_signal(), store_ctl).await;
    drop(control);
    if let Some(hub) = hub {
        hub.stop();
    }
    telemetry.close();
    Outcome::Raw(code)
}
