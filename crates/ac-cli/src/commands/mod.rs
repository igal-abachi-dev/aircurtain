//! Command dispatch. Commands a later epic builds exit 2 and name their backlog key.

pub mod doctor;
pub mod export;
pub mod inspect;
pub mod install;
pub mod licenses;
pub mod lock;
pub mod proxy;
pub mod replay;
pub mod wrap;

use crate::{
    cli::{BenchAction, Cli, Command, PolicyAction},
    exit::{ExitCode, Outcome},
    logging::say,
};

/// Runs one parsed command.
pub fn run(cli: Cli) -> Outcome {
    let global = cli.global;
    match cli.command {
        Command::Wrap(args) => wrap::run(&global, args),
        Command::Proxy(args) => proxy::run(&global, args),
        Command::Inspect(args) => inspect::run(&global, &args),
        Command::Install(args) => install::install(&args),
        Command::Uninstall(args) => install::uninstall(&args),
        Command::Lock(args) => lock::run(&global, &args),
        Command::Policy { action } => match action {
            PolicyAction::Check { .. } => not_implemented("policy check", "E10-EN04-T01"),
            PolicyAction::Explain { .. } => not_implemented("policy explain", "E10-EN04-T02"),
            PolicyAction::Scaffold { .. } => not_implemented("policy scaffold", "E10-EN04-T03"),
        },
        Command::Lint(_) => not_implemented("lint", "E12-EN01-T05"),
        Command::Bench { action } => match action {
            BenchAction::Chaos(_) => not_implemented("bench chaos", "E12-EN03-T05"),
            BenchAction::Llm(_) => not_implemented("bench llm", "E12-EN04-T03"),
            BenchAction::Compare { .. } => not_implemented("bench compare", "E12-S01-T01"),
        },
        Command::Audit(_) => not_implemented("audit", "E13-EN03-T02"),
        Command::Replay(args) => replay::run(&global, &args),
        Command::Approve(_) => not_implemented("approve", "E11-EN03-T03"),
        Command::Deny(_) => not_implemented("deny", "E11-EN03-T03"),
        Command::Export(args) => export::run(&global, &args),
        Command::Init => not_implemented("init", "E12-S01-T03"),
        Command::Doctor => doctor::run(&global),
        Command::Licenses => licenses::run(),
    }
}

/// "not implemented yet (see backlog <KEY>)", exit 2.
pub fn not_implemented(command: &str, key: &str) -> Outcome {
    say(format!(
        "{command}: not implemented yet (see backlog {key})"
    ));
    ExitCode::UsageOrConfig.into()
}

/// A tokio runtime for a command, or exit 4.
pub(crate) fn runtime(multi_thread: bool) -> Result<tokio::runtime::Runtime, Outcome> {
    let mut builder = if multi_thread {
        tokio::runtime::Builder::new_multi_thread()
    } else {
        tokio::runtime::Builder::new_current_thread()
    };
    builder.enable_all().build().map_err(|error| {
        say(format!("cannot start the async runtime: {error}"));
        Outcome::Code(ExitCode::Internal)
    })
}
