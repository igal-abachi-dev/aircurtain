//! `wrap` (plan §4.5, §14, §15.1): stdio proxy around a server, or a bridge to an HTTP
//! one. stdout is the MCP channel here: nothing in this module writes to it.

use std::{path::Path, sync::Arc};

use ac_engine::callouts::chaos::{
    ChaosCallout, ChaosErrorKind, ChaosProfile, ErrorRate, LatencyFault,
};
use ac_proxy::{
    SessionConfig, UpLink,
    control::ControlEndpoint,
    http::{HttpUp, HttpUpConfig, StaticHeaders, UpAuth, oauth::OAuth},
    process::CommandSpec,
    replay::SandboxSpec,
    stdio::ByteFaults,
    supervisor::{WrapOptions, shutdown_signal, spawn_over_stdio, start_stdio, supervise},
};

use crate::{
    cli::{GlobalArgs, WrapArgs},
    commands::runtime,
    exit::{ExitCode, Outcome},
    logging::say,
    paths,
    policy_locator::{self, LocateArgs, Opened},
    wiring::{
        Callouts, FloorFlags, Telemetry, announce_hub, floor_config, interactive, session_deps,
        start_hub, watch_policy,
    },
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

/// `Name: value` headers from the JSON object in environment variable `var`
/// (`--headers-from-env`).
pub fn headers_from_env(var: &str) -> Result<Vec<String>, String> {
    let text = std::env::var(var).map_err(|_| format!("environment variable {var} is not set"))?;
    let invalid = || format!("{var} must hold a JSON object of header strings");
    let object: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(&text).map_err(|_| invalid())?;
    object
        .into_iter()
        .map(|(name, value)| match value {
            serde_json::Value::String(value) => Ok(format!("{name}: {value}")),
            _ => Err(invalid()),
        })
        .collect()
}

/// The host-directed faults of profile `name` in `file`, seeded by `seed` (random and
/// printed when not given). Server-directed faults in the profile are `bench chaos`'s and
/// are ignored here, with a note.
pub fn chaos_faults(
    name: &str,
    file: &Path,
    seed: Option<u64>,
) -> Result<(ChaosCallout, ByteFaults), String> {
    let profiles = ac_bench::suite::load_profiles(file).map_err(|e| e.to_string())?;
    let Some(profile) = profiles.get(name) else {
        let known: Vec<&str> = profiles.keys().map(String::as_str).collect();
        return Err(format!(
            "{}: no chaos profile {name:?} (profiles: {})",
            file.display(),
            if known.is_empty() {
                "none".to_owned()
            } else {
                known.join(", ")
            }
        ));
    };
    let seed = seed.unwrap_or_else(|| {
        u64::try_from(ulid::Ulid::new().random() & u128::from(u64::MAX)).unwrap_or_default()
    });
    let server_side = [
        ("arg_fuzz", profile.arg_fuzz.is_some()),
        ("malformed_frame", profile.malformed_frame.is_some()),
        ("cancel_midflight", profile.cancel_midflight.is_some()),
        ("burst", profile.burst.is_some()),
        ("slow_reader", profile.slow_reader.is_some()),
        ("restart", profile.restart.is_some()),
        ("duplicate_request", profile.duplicate_request.is_some()),
    ];
    let ignored: Vec<&str> = server_side
        .iter()
        .filter(|(_, set)| *set)
        .map(|(fault, _)| *fault)
        .collect();
    if !ignored.is_empty() {
        say(format!(
            "chaos: {} only apply to bench chaos; ignored here",
            ignored.join(", ")
        ));
    }
    let kind = |kind: ac_bench::suite::ErrorKind| match kind {
        ac_bench::suite::ErrorKind::RpcError => ChaosErrorKind::RpcError,
        ac_bench::suite::ErrorKind::ToolError => ChaosErrorKind::ToolError,
        ac_bench::suite::ErrorKind::Http429 => ChaosErrorKind::Http429,
    };
    let messages = ChaosProfile {
        error_rate: profile.error_rate.as_ref().map(|e| ErrorRate {
            p: e.p,
            kind: kind(e.kind),
        }),
        latency: profile
            .latency
            .as_ref()
            .map(|l| LatencyFault { p: l.p, ms: l.ms }),
        timeout: profile.timeout.as_ref().map(|c| c.p),
        drop_notification: profile.drop_notification.as_ref().map(|c| c.p),
        reorder: profile.reorder.as_ref().map(|c| c.p),
    };
    let bytes = ByteFaults {
        seed,
        truncate: profile.truncate.as_ref().map(|c| c.p),
        malformed: profile.malformed.as_ref().map(|c| c.p),
        duplicate: profile.duplicate_response.as_ref().map(|c| c.p),
    };
    say(format!(
        "chaos: profile {name}, seed {seed} (repeat with --seed {seed})"
    ));
    Ok((ChaosCallout::new(messages, seed), bytes))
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
    let opened = policy_locator::locate(&locate, |k| std::env::var_os(k), &cwd)
        .and_then(|choice| policy_locator::open(&choice, &locate, &args.ctx, &cwd));
    let opened = match opened {
        Ok(opened) => opened,
        Err(error) => {
            say(error.to_string());
            return ExitCode::UsageOrConfig.into();
        }
    };
    if args.command.is_empty() && args.url.is_none() {
        say("wrap needs the server command after `--`, or --url URL");
        return ExitCode::UsageOrConfig.into();
    }
    // Locked mode always verifies against the lockfile.
    let lock =
        match crate::wiring::load_lock(args.lock || args.locked, args.workspace.as_deref(), &cwd) {
            Ok(lock) => lock,
            Err(error) => {
                say(error);
                return ExitCode::UsageOrConfig.into();
            }
        };
    let chaos = match args.chaos.as_deref() {
        None => None,
        Some(name) => match chaos_faults(name, &cwd.join(&args.chaos_file), args.seed) {
            Ok(faults) => Some(faults),
            Err(error) => {
                say(error);
                return ExitCode::UsageOrConfig.into();
            }
        },
    };
    let floor_flags = FloorFlags {
        allow_private_net: &args.allow_private_net,
        ssrf_resolve: args.ssrf_resolve,
        max_frame_bytes: args.max_frame_bytes,
        max_inflight: args.max_inflight,
        unsafe_ignore_lock: args.unsafe_ignore_lock,
    };
    let floor = match floor_config(floor_flags, opened.store.current().floor.as_ref()) {
        Ok(floor) => floor,
        Err(error) => {
            say(error);
            return ExitCode::UsageOrConfig.into();
        }
    };
    let mut raw_headers = args.headers.clone();
    if let Some(var) = &args.headers_from_env {
        match headers_from_env(var) {
            Ok(extra) => raw_headers.extend(extra),
            Err(error) => {
                say(error);
                return ExitCode::UsageOrConfig.into();
            }
        }
    }
    let headers = match StaticHeaders::from_env(&raw_headers) {
        Ok(headers) => headers,
        Err(error) => {
            say(error.to_string());
            return ExitCode::UsageOrConfig.into();
        }
    };
    let oauth = match super::auth::for_upstream(args.url.as_deref(), &args.oauth, &headers.names())
    {
        Ok(oauth) => oauth,
        Err(error) => {
            say(error);
            return ExitCode::UsageOrConfig.into();
        }
    };
    let source = opened.store.current().source.clone();
    say(policy_locator::startup_line(
        opened.mode(),
        source.as_ref().map(|s| s.path.as_path()),
    ));
    let rt = match runtime(false) {
        Ok(rt) => rt,
        Err(outcome) => return outcome,
    };
    let upstream = Upstream { headers, oauth };
    let outcome = rt.block_on(wrap(global, args, upstream, lock, floor, opened, chaos));
    // The stdin reader is a blocking read that only returns when the host closes our
    // stdin; when the session ends for another reason (the server crashed, a signal),
    // dropping the runtime would wait for it forever.
    rt.shutdown_background();
    outcome
}

/// How `wrap --url` authenticates.
struct Upstream {
    headers: StaticHeaders,
    oauth: Option<Arc<OAuth>>,
}

async fn wrap(
    global: &GlobalArgs,
    args: WrapArgs,
    upstream: Upstream,
    lock: Arc<ac_engine::lock::LockSnapshot>,
    floor: ac_engine::floor::FloorConfig,
    opened: Opened,
    chaos: Option<(ChaosCallout, ByteFaults)>,
) -> Outcome {
    let db = paths::db_path(global.db.as_deref());
    let Upstream { headers, oauth } = upstream;
    let telemetry = Telemetry::open(&db, headers.names());
    let mut cfg = SessionConfig::new(ulid::Ulid::new().to_string(), server_name(&args));
    cfg.mode = if args.url.is_some() { "bridge" } else { "wrap" }.into();
    cfg.policy_mode = opened.mode();
    cfg.restart = args.restart;
    cfg.upstream_timeout = args.upstream_timeout.map(std::time::Duration::from_secs);
    cfg.limits = floor.limits();
    cfg.unsafe_flags = floor.unsafe_flags_json();
    let policy_mode = cfg.policy_mode;
    let (_policy_watcher, reload_events) = watch_policy(
        &opened.store,
        Some(cfg.id.to_string()),
        telemetry.store_ctl.clone(),
    );
    let mut callouts = match Callouts::load(args.mocks.as_deref()) {
        Ok(callouts) => callouts,
        Err(error) => {
            say(error);
            return Outcome::Code(ExitCode::UsageOrConfig);
        }
    };
    if let Some((callout, bytes)) = chaos {
        callouts.chaos = Some(Arc::new(callout));
        cfg.byte_faults = Some(bytes);
    }
    let mut deps = session_deps(&telemetry, &floor, &callouts);
    deps.lock = lock;
    deps.policy = opened.store.clone();
    let pipeline = deps.pipeline.clone();
    let catalog = deps.catalog.clone();
    let sandbox_policy = deps.policy.clone();
    let sandbox_lock = deps.lock.clone();
    let store_ctl = telemetry.store_ctl.clone();
    let (limits, name, session_id) = (cfg.limits, cfg.name.clone(), cfg.id.clone());

    let (session, sandbox) = match &args.url {
        Some(url) => {
            let mut http = HttpUpConfig::new(url.clone());
            http.headers = headers.into_pairs();
            http.auth = oauth.map(UpAuth::OAuth);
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
                        session_id,
                        policy_mode,
                        policy: sandbox_policy,
                        lock: sandbox_lock,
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
            start_hub(
                args.ui_port,
                &db,
                crate::wiring::HubPolicy {
                    store: Some(opened.store.clone()),
                    lock_path: std::env::current_dir().ok().map(|cwd| {
                        args.workspace
                            .as_deref()
                            .map_or_else(|| cwd.clone(), |w| cwd.join(w))
                            .join(ac_engine::lock::LOCKFILE_NAME)
                    }),
                },
            )
            .await,
            args.open || interactive(),
        )
    };
    if let Some(hub) = &hub {
        reload_events.attach(&hub.ws);
    }

    let code = supervise(session, shutdown_signal(), store_ctl).await;
    drop(control);
    if let Some(hub) = hub {
        hub.stop();
    }
    telemetry.close();
    Outcome::Raw(code)
}
