//! `ac-fixture`: an independent MCP test server.
//!
//! The fixture is a test oracle. It deliberately uses `serde_json` directly rather than
//! `ac-proto`, so a bug in our protocol code can't hide behind the same bug in the server.
//! Everything except protocol frames goes to stderr.

/// Writes a diagnostic line to stderr, ignoring errors (a closed stderr must never
/// crash the server).
macro_rules! log {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), $($arg)*);
    }};
}

mod auth;
mod behaviour;
mod http;
mod io;
mod server;

use std::{process::ExitCode, sync::Arc, time::Duration};

use clap::{Parser, ValueEnum};
use tokio::{io::AsyncBufReadExt, sync::mpsc, task::JoinSet};

pub(crate) use behaviour::Behaviours;
use server::{Dispatch, Server};

/// Protocol era spoken by the fixture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum Era {
    /// `initialize`-based protocol (2025-06-18, 2025-11-25).
    Legacy,
    /// Stateless 2026-07-28 protocol.
    Modern,
}

/// Transport served by the fixture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum Transport {
    /// Newline-delimited JSON over stdin/stdout.
    Stdio,
    /// Streamable HTTP on `127.0.0.1:<port>/mcp` (runs until stdin closes).
    Http,
}

/// Command-line arguments.
#[derive(Debug, Parser)]
#[command(name = "ac-fixture", about = "MCP fixture server for aircurtain tests")]
pub(crate) struct Args {
    /// Protocol era.
    #[arg(long, value_enum, default_value = "legacy")]
    era: Era,
    /// Transport.
    #[arg(long, value_enum, default_value = "stdio")]
    transport: Transport,
    /// HTTP port (0 = random); the bound port is logged as `LISTENING=<port>`.
    #[arg(long, default_value_t = 0)]
    port: u16,
    /// Items per `tools/list` page; 0 disables pagination.
    #[arg(long, default_value_t = 0)]
    page_size: usize,
    /// A behaviour switch, `NAME` or `NAME=VALUE`; repeatable.
    #[arg(long = "behaviour", value_name = "NAME[=VALUE]")]
    behaviours: Vec<String>,
    /// Sleep without serving (used by the `spawn-grandchild` behaviour).
    #[arg(long, hide = true)]
    idle: bool,
}

/// Extra behaviours from the environment (see [`run`]).
const BEHAVIOUR_ENV: &str = "AC_FIXTURE_BEHAVIOUR";

/// How long an `--idle` process lives before exiting on its own, so a leaked
/// grandchild never outlives a test run for long.
const IDLE_LIFETIME: Duration = Duration::from_secs(600);

/// Runs the fixture and returns its exit code.
pub(crate) fn main() -> ExitCode {
    let args = Args::parse();
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            log!("ac-fixture: cannot start the runtime: {error}");
            return ExitCode::FAILURE;
        }
    };
    runtime.block_on(run(args))
}

async fn run(args: Args) -> ExitCode {
    if args.idle {
        tokio::time::sleep(IDLE_LIFETIME).await;
        return ExitCode::SUCCESS;
    }
    // `AC_FIXTURE_BEHAVIOUR` (comma-separated, after the flags, so it wins) changes a
    // server without changing the command line a host config holds: a server update
    // between two host restarts.
    let mut raw = args.behaviours.clone();
    if let Ok(extra) = std::env::var(BEHAVIOUR_ENV) {
        raw.extend(
            extra
                .split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_owned),
        );
    }
    let behaviours = match Behaviours::parse(&raw) {
        Ok(behaviours) => behaviours,
        Err(error) => {
            log!("ac-fixture: {error}");
            return ExitCode::from(2);
        }
    };
    if behaviours.spawn_grandchild {
        behaviour::spawn_grandchild();
    }
    if args.transport == Transport::Http {
        return http::serve(args.era, args.page_size, behaviours, args.port).await;
    }

    let (tx, rx) = mpsc::channel::<io::Out>(256);
    let writer = tokio::spawn(io::write_loop(rx, behaviours.clone()));
    let server = Arc::new(Server::new(
        args.era,
        args.page_size,
        behaviours.clone(),
        tx,
        false,
    ));
    let mut tasks = JoinSet::new();

    let mut stdin = tokio::io::BufReader::new(tokio::io::stdin());
    let mut line = Vec::new();
    loop {
        line.clear();
        match stdin.read_until(b'\n', &mut line).await {
            Ok(0) => break,
            Ok(_) => {}
            Err(error) => {
                log!("ac-fixture: stdin error: {error}");
                break;
            }
        }
        match server.dispatch(&line) {
            Dispatch::Done => {}
            Dispatch::Spawn(future) => {
                tasks.spawn(future);
            }
        }
    }
    log!("ac-fixture: stdin closed");

    while tasks.join_next().await.is_some() {}
    if behaviours.ignore_eof {
        log!("ac-fixture: ignoring EOF");
        std::future::pending::<()>().await;
    }
    drop(server);
    let _ = writer.await;
    ExitCode::SUCCESS
}
