//! Maintenance commands for the aircurtain workspace.
#![forbid(unsafe_code)]

mod backlog;

use std::{
    env, io,
    path::{Path, PathBuf},
    process::{Command, ExitCode, ExitStatus},
};

use clap::{CommandFactory, Parser, Subcommand};

#[derive(Parser)]
#[command(name = "cargo xtask")]
struct Cli {
    #[command(subcommand)]
    command: Option<Task>,
}

#[derive(Subcommand)]
enum Task {
    /// Run the workspace quality gates in order.
    Ci,
    /// Build the UI from its lockfile.
    BuildUi,
    /// Generate UI types.
    GenTs,
    /// Generate third-party license notices.
    Notices,
    /// Validate, schedule or visualize backlog work.
    Backlog {
        #[command(subcommand)]
        command: backlog::Action,
    },
}

fn main() -> ExitCode {
    let Some(task) = Cli::parse().command else {
        eprintln!("usage: cargo xtask <command>");
        eprintln!("{}", Cli::command().render_help());
        return ExitCode::SUCCESS;
    };
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    match run(task, &root) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("xtask: {error}");
            ExitCode::FAILURE
        }
    }
}

// Maintenance commands run build tools, never upstream servers.
#[allow(clippy::disallowed_methods)]
fn run(task: Task, root: &Path) -> io::Result<u8> {
    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    match task {
        Task::Ci => {
            for args in [
                &["fmt", "--all", "--", "--check"][..],
                &[
                    "clippy",
                    "--workspace",
                    "--all-targets",
                    "--",
                    "-D",
                    "warnings",
                ],
                &["nextest", "run", "--workspace"],
                &["deny", "check"],
            ] {
                let code = status_code(Command::new(&cargo).current_dir(root).args(args).status()?);
                if code != 0 {
                    return Ok(code);
                }
            }
            Ok(0)
        }
        Task::BuildUi => {
            if !root.join("ui").join("package.json").try_exists()? {
                eprintln!("ui/ not present yet");
                return Ok(0);
            }
            let pnpm = if cfg!(windows) { "pnpm.cmd" } else { "pnpm" };
            let mut command = Command::new(pnpm);
            command.current_dir(root).args(["-C", "ui"]);
            let install = status_code(command.args(["install", "--frozen-lockfile"]).status()?);
            if install != 0 {
                return Ok(install);
            }
            Command::new(pnpm)
                .current_dir(root)
                .args(["-C", "ui", "build"])
                .status()
                .map(status_code)
        }
        Task::GenTs => {
            eprintln!("not implemented yet (E06-EN02-T01)");
            Ok(0)
        }
        Task::Notices => {
            let available = Command::new(&cargo)
                .current_dir(root)
                .args(["about", "--version"])
                .output()?
                .status
                .success();
            if !available {
                eprintln!(
                    "Install cargo-about with `cargo install cargo-about --locked --features cli`."
                );
                return Ok(1);
            }
            Command::new(cargo)
                .current_dir(root)
                .args([
                    "about",
                    "generate",
                    "about.hbs",
                    "-o",
                    "THIRD-PARTY-NOTICES.txt",
                ])
                .status()
                .map(status_code)
        }
        Task::Backlog { command } => backlog::run(command, &root.join("backlog.md")),
    }
}

fn status_code(status: ExitStatus) -> u8 {
    status
        .code()
        .and_then(|code| u8::try_from(code).ok())
        .unwrap_or(1)
}
