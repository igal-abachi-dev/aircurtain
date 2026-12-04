//! The aircurtain command-line interface (plan §14).
//!
//! stdout belongs to MCP while `wrap` runs, so nothing here prints to it except through
//! [`output::out`], which report commands use and `wrap`/`proxy` never do. Diagnostics go
//! to stderr (and the log file) through `tracing`.
#![forbid(unsafe_code)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unreachable
)]
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing,
        clippy::unreachable
    )
)]

pub mod cli;
pub mod commands;
pub mod exit;
pub mod hosts;
pub mod logging;
pub mod oneshot;
pub mod output;
pub mod paths;
pub mod policy_locator;
pub mod wiring;

use clap::Parser as _;

pub use exit::ExitCode;

/// Parses the arguments, sets up logging and runs the command.
pub fn main() -> std::process::ExitCode {
    let cli = match cli::Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            // --help and --version are reports: clap prints them to stdout itself.
            let code = if error.use_stderr() {
                ExitCode::UsageOrConfig
            } else {
                ExitCode::Ok
            };
            let _ = error.print();
            return code.into();
        }
    };
    let _guard = logging::init(&cli.global);
    logging::install_panic_hook();
    commands::run(cli).into()
}
