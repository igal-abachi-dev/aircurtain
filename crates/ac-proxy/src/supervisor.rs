//! `Supervisor` (plan §8.5, §7.7, §8.7): shutdown triggers, shutdown order, exit codes.
//!
//! Order on shutdown:
//! 1. stop reading the host (the session stops polling its inbox);
//! 2. `ProcessTree::shutdown(grace)` (close the child's stdin, wait, kill the tree);
//! 3. stop the session;
//! 4. flush telemetry (wait up to 1 s);
//! 5. return the exit code.
//!
//! Steps 1–3 happen inside the session's exit path; this module triggers it and does 4–5.

use std::{ffi::OsString, future::Future, sync::Arc, time::Duration};

use ac_engine::StoreControl;
use tokio::sync::mpsc;

use crate::{
    DownLink, ExitReason, Session, SessionConfig, SessionDeps, SessionExit, SessionHandle, UpLink,
    process::{CommandSpec, resolve},
    stdio::{CHANNEL_CAPACITY, StdioUp, StdoutWriter, spawn_down_reader},
};

/// Exit codes (plan §7.7).
pub mod code {
    /// Clean shutdown we initiated (host EOF, signal, control).
    pub const OK: u8 = 0;
    /// The upstream could not be started.
    pub const UPSTREAM: u8 = 3;
    /// Something broke inside aircurtain.
    pub const INTERNAL: u8 = 4;
}

/// How long telemetry gets to flush on exit.
pub const FLUSH_TIMEOUT: Duration = Duration::from_secs(1);

/// The process exit code for a finished session: the child's code when it exited by
/// itself, 0 when we initiated the shutdown, 4 on an internal error.
pub fn exit_code(exit: &SessionExit) -> u8 {
    match &exit.reason {
        ExitReason::HostEof | ExitReason::StdoutClosed | ExitReason::Shutdown => code::OK,
        ExitReason::ChildExited => exit
            .child
            .and_then(|c| c.code)
            .and_then(|c| u8::try_from(c).ok())
            .unwrap_or(code::UPSTREAM),
        ExitReason::Internal(_) => code::INTERNAL,
    }
}

/// Resolves on Ctrl+C, and on Windows also Ctrl+Break, console close and system
/// shutdown; on Unix also SIGTERM. Never resolves when no handler can be installed.
pub async fn shutdown_signal() {
    let ctrl_c = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(windows)]
    {
        use tokio::signal::windows::{ctrl_break, ctrl_close, ctrl_shutdown};
        let brk = async {
            match ctrl_break() {
                Ok(mut signal) => {
                    signal.recv().await;
                }
                Err(_) => std::future::pending::<()>().await,
            }
        };
        let close = async {
            match ctrl_close() {
                Ok(mut signal) => {
                    signal.recv().await;
                }
                Err(_) => std::future::pending::<()>().await,
            }
        };
        let system = async {
            match ctrl_shutdown() {
                Ok(mut signal) => {
                    signal.recv().await;
                }
                Err(_) => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            () = ctrl_c => {}
            () = brk => {}
            () = close => {}
            () = system => {}
        }
    }
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let term = async {
            match signal(SignalKind::terminate()) {
                Ok(mut term) => {
                    term.recv().await;
                }
                Err(_) => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            () = ctrl_c => {}
            () = term => {}
        }
    }
    #[cfg(not(any(windows, unix)))]
    ctrl_c.await;
}

/// Runs a session to the end: either it ends by itself (host EOF, stdout closed, child
/// exit, a control `Shutdown`) or `shutdown` resolves first and it is told to stop.
/// Then telemetry is flushed and the exit code returned.
pub async fn supervise(
    session: SessionHandle,
    shutdown: impl Future<Output = ()>,
    store: Arc<dyn StoreControl>,
) -> u8 {
    let ctl = session.control();
    let join = session.join();
    tokio::pin!(join);
    let exit = tokio::select! {
        exit = &mut join => exit,
        () = shutdown => {
            let _ = ctl.send(crate::ControlCmd::Shutdown).await;
            join.await
        }
    };
    let flushed = tokio::task::spawn_blocking(move || store.flush(FLUSH_TIMEOUT)).await;
    if !matches!(flushed, Ok(true)) {
        warn("telemetry did not flush in time; recent frames may be missing from the trace");
    }
    exit_code(&exit)
}

fn warn(message: &str) {
    use std::io::Write as _;
    let _ = writeln!(std::io::stderr(), "aircurtain: {message}");
}

/// Everything `ac wrap` needs to run one stdio upstream.
#[derive(Debug)]
pub struct WrapOptions {
    /// The server command from the host config.
    pub spec: CommandSpec,
    /// `PATH`, for resolving it.
    pub path_env: OsString,
    /// Session settings (`command` is filled in here).
    pub cfg: SessionConfig,
    /// Pipeline, sinks and catalog.
    pub deps: SessionDeps,
}

/// A stdio `wrap` session that has started.
#[derive(Debug)]
pub struct StartedStdio {
    /// The session.
    pub session: SessionHandle,
    /// The resolved upstream command (for sandbox replay).
    pub command: crate::process::ResolvedCommand,
}

/// `ac wrap` over our real stdin/stdout: resolves and spawns the upstream (exit 3 when
/// that fails), runs the session, and maps the exit code.
pub async fn run_stdio(options: WrapOptions) -> u8 {
    let store = options.deps.store_ctl.clone();
    match start_stdio(options) {
        Ok(started) => supervise(started.session, shutdown_signal(), store).await,
        Err(code) => code,
    }
}

/// The first half of [`run_stdio`]: resolves and spawns the upstream, wires our stdin
/// and stdout, and spawns the session. `Err` carries the exit code (3) after a warning.
pub fn start_stdio(options: WrapOptions) -> Result<StartedStdio, u8> {
    let WrapOptions {
        spec,
        path_env,
        mut cfg,
        deps,
    } = options;
    let cmd = match resolve(&spec, &path_env) {
        Ok(cmd) => cmd,
        Err(error) => {
            warn(&format!("cannot start the MCP server: {error}"));
            return Err(code::UPSTREAM);
        }
    };
    let (logs_tx, logs_rx) = mpsc::channel(crate::process::stderr::LOG_CAPACITY);
    let up = match StdioUp::spawn(
        &cmd,
        &cfg.limits,
        cfg.seq.clone(),
        cfg.id.clone(),
        Some(logs_tx.clone()),
    ) {
        Ok(up) => up,
        Err(error) => {
            warn(&format!("cannot start the MCP server: {error}"));
            return Err(code::UPSTREAM);
        }
    };
    cfg.command = Some(cmd.clone());
    cfg.logs = Some(logs_tx);
    crate::session::spawn_log_drain(logs_rx, deps.store_ctl.clone());
    let session = spawn_over_stdio(cfg, UpLink::Stdio(up), deps);
    Ok(StartedStdio {
        session,
        command: cmd,
    })
}

/// Wires our stdin and stdout as the downstream and spawns the session over `up` (the
/// stdio upstream of `wrap`, or the HTTP upstream of `wrap --url`).
pub fn spawn_over_stdio(cfg: SessionConfig, up: UpLink, deps: SessionDeps) -> SessionHandle {
    let (inbox_tx, inbox) = mpsc::channel(CHANNEL_CAPACITY);
    let (out, out_rx) = mpsc::channel(CHANNEL_CAPACITY);
    spawn_down_reader(tokio::io::stdin(), cfg.limits, cfg.seq.clone(), inbox_tx);
    let faults = cfg.byte_faults.clone();
    tokio::spawn(async move {
        if let Err(error) = StdoutWriter::run_with(out_rx, faults).await {
            warn(&error.to_string());
        }
    });
    Session::spawn(cfg, DownLink::Stdio { inbox, out }, up, deps)
}
