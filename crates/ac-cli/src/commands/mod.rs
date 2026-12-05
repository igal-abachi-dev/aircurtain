//! Command dispatch.

pub mod approve;
pub mod audit;
pub mod auth;
pub mod bench;
pub mod doctor;
pub mod export;
pub mod init;
pub mod inspect;
pub mod install;
pub mod licenses;
pub mod lint;
pub mod lock;
pub mod policy;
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
            PolicyAction::Check { file, ci, format } => policy::check(&global, &file, ci, format),
            PolicyAction::Explain {
                file,
                server,
                tool,
                args,
                catalog,
                json,
            } => policy::explain(
                &global,
                &file,
                &server,
                &tool,
                args.as_deref(),
                catalog.as_deref(),
                json,
            ),
            PolicyAction::Scaffold {
                file,
                server,
                catalog,
                print,
                yes,
            } => policy::scaffold(&global, &file, &server, catalog.as_deref(), print, yes),
        },
        Command::Lint(args) => lint::run(&global, &args),
        Command::Bench { action } => match action {
            BenchAction::Chaos(args) => bench::chaos(&global, &args),
            BenchAction::Llm(args) => bench::llm(&global, &args),
            BenchAction::Compare(args) => bench::compare_runs(&global, &args),
        },
        Command::Audit(args) => audit::run(&args),
        Command::Replay(args) => replay::run(&global, &args),
        Command::Approve(args) => approve::run(&global, &args, true),
        Command::Deny(args) => approve::run(&global, &args, false),
        Command::Export(args) => export::run(&global, &args),
        Command::Init => init::run(&global),
        Command::Doctor => doctor::run(&global),
        Command::Licenses => licenses::run(),
        Command::Auth { action } => auth::run(&action),
    }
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
