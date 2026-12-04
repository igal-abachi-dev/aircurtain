//! The command tree (plan §14). Every command parses, even those a later epic implements.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

/// A local firewall, inspector and test harness for MCP servers.
#[derive(Debug, Parser)]
#[command(name = "aircurtain", version, about, long_about = None, max_term_width = 100)]
pub struct Cli {
    /// Flags for every command.
    #[command(flatten)]
    pub global: GlobalArgs,
    /// What to do.
    #[command(subcommand)]
    pub command: Command,
}

/// Flags for every command.
#[derive(Debug, Args, Clone, Default)]
pub struct GlobalArgs {
    /// More log output on stderr (-v debug, -vv trace).
    #[arg(short, long, action = clap::ArgAction::Count, global = true)]
    pub verbose: u8,
    /// Also log to this file.
    #[arg(long, global = true, value_name = "PATH")]
    pub log_file: Option<PathBuf>,
    /// The trace database (default: <data dir>/traces.db).
    #[arg(long, global = true, value_name = "PATH", env = "AIRCURTAIN_DB")]
    pub db: Option<PathBuf>,
}

/// Every command.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// stdio proxy around an MCP server (or a bridge to an HTTP one).
    Wrap(WrapArgs),
    /// Streamable HTTP firewall in front of a server (sidecar).
    Proxy(ProxyArgs),
    /// Standalone UI hub over the trace database and live sessions.
    Inspect(InspectArgs),
    /// Wrap the servers in a host's MCP config.
    Install(InstallArgs),
    /// Restore a host's MCP config entries exactly.
    Uninstall(UninstallArgs),
    /// Generate, verify, diff and re-pin mcp.lock.json.
    Lock(LockArgs),
    /// Validate, explain and scaffold policies.
    Policy {
        /// The policy action.
        #[command(subcommand)]
        action: PolicyAction,
    },
    /// Schema, bloat and security lint.
    Lint(LintArgs),
    /// Chaos and model benchmarks.
    Bench {
        /// The bench action.
        #[command(subcommand)]
        action: BenchAction,
    },
    /// Lint and chaos smoke over many servers into a report.
    Audit(AuditArgs),
    /// Replay a recorded request.
    Replay(ReplayArgs),
    /// Approve a held call.
    Approve(HoldArgs),
    /// Deny a held call.
    Deny(HoldArgs),
    /// Export a session's trace.
    Export(ExportArgs),
    /// Scaffold the policy, bench suite and CI workflow.
    Init,
    /// Check the environment and host configs.
    Doctor,
    /// Print the license and third-party notices.
    Licenses,
}

/// `wrap`.
#[derive(Debug, Args, Clone, Default)]
pub struct WrapArgs {
    /// The server's name (default: the command's file name).
    #[arg(long)]
    pub name: Option<String>,
    /// Bridge to a Streamable HTTP server instead of spawning one.
    #[arg(long, value_name = "URL", conflicts_with = "command")]
    pub url: Option<String>,
    /// A static header for --url (repeatable). Values may use ${env:NAME}.
    #[arg(long = "header", value_name = "K:V", requires = "url")]
    pub headers: Vec<String>,
    /// The policy file.
    #[arg(long, value_name = "PATH", conflicts_with = "no_policy")]
    pub policy: Option<PathBuf>,
    /// Run in dev mode even if a policy file is found.
    #[arg(long)]
    pub no_policy: bool,
    /// Where to look for mcp-policy.yaml and mcp.lock.json (default: the current dir).
    #[arg(long, value_name = "DIR")]
    pub workspace: Option<PathBuf>,
    /// Verify the catalog against mcp.lock.json.
    #[arg(long)]
    pub lock: bool,
    /// Locked mode: block anything not pinned.
    #[arg(long)]
    pub locked: bool,
    /// Don't host or open the UI.
    #[arg(long)]
    pub headless: bool,
    /// Open the UI in a browser.
    #[arg(long, conflicts_with = "headless")]
    pub open: bool,
    /// The UI port (the next ten are tried when it is taken).
    #[arg(long, default_value_t = 6274, value_name = "PORT")]
    pub ui_port: u16,
    /// Inject faults from a chaos profile.
    #[arg(long, value_name = "PROFILE")]
    pub chaos: Option<String>,
    /// Restart the server when it crashes (modern era only).
    #[arg(long)]
    pub restart: bool,
    /// Seconds an upstream request may take.
    #[arg(long, value_name = "SECS")]
    pub upstream_timeout: Option<u64>,
    /// The server command and its arguments.
    #[arg(last = true, value_name = "CMD")]
    pub command: Vec<String>,
}

/// `proxy`.
#[derive(Debug, Args, Clone)]
pub struct ProxyArgs {
    /// The address to listen on, e.g. 127.0.0.1:8931.
    #[arg(long, value_name = "ADDR")]
    pub listen: std::net::SocketAddr,
    /// The upstream Streamable HTTP server.
    #[arg(long, value_name = "URL", conflicts_with = "command")]
    pub upstream_url: Option<String>,
    /// Spawn the upstream from the command after `--`.
    #[arg(long, requires = "command")]
    pub upstream: bool,
    /// Clients must send this bearer token.
    #[arg(
        long,
        value_name = "TOKEN",
        env = "AIRCURTAIN_CLIENT_TOKEN",
        hide_env_values = true
    )]
    pub client_token: Option<String>,
    /// Read the client token from a file.
    #[arg(long, value_name = "PATH", conflicts_with = "client_token")]
    pub client_token_file: Option<PathBuf>,
    /// Pass the client's Authorization header upstream (the token moves to X-Aircurtain-Token).
    #[arg(long)]
    pub forward_auth: bool,
    /// Extra allowed Host header values (needed for non-loopback --listen).
    #[arg(long = "allowed-host", value_name = "HOST:PORT")]
    pub allowed_hosts: Vec<String>,
    /// The policy file.
    #[arg(long, value_name = "PATH")]
    pub policy: Option<PathBuf>,
    /// Locked mode.
    #[arg(long)]
    pub locked: bool,
    /// Headless (always; accepted for symmetry with wrap).
    #[arg(long, default_value_t = true)]
    pub headless: bool,
    /// The upstream command and its arguments (with --upstream).
    #[arg(last = true, value_name = "CMD")]
    pub command: Vec<String>,
}

/// `inspect`.
#[derive(Debug, Args, Clone)]
pub struct InspectArgs {
    /// The UI port (the next ten are tried when it is taken).
    #[arg(long, default_value_t = 6274)]
    pub port: u16,
    /// Don't open a browser.
    #[arg(long)]
    pub no_open: bool,
}

/// The five supported hosts (plan §14.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, ValueEnum)]
pub enum HostId {
    /// Claude Desktop.
    ClaudeDesktop,
    /// Claude Code.
    ClaudeCode,
    /// Cursor.
    Cursor,
    /// VS Code.
    Vscode,
    /// OpenAI Codex.
    Codex,
}

/// Which config file of a host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Scope {
    /// The project's file.
    Project,
    /// The user's file.
    User,
    /// Claude Code only: this project's entry in the user file (`projects[<dir>]`).
    Local,
}

/// `install`.
#[derive(Debug, Args, Clone)]
pub struct InstallArgs {
    /// The host.
    #[arg(long, value_enum)]
    pub host: HostId,
    /// Project, user or local (Claude Code) config (default: project if it exists, else user).
    #[arg(long, value_enum)]
    pub scope: Option<Scope>,
    /// Edit this file instead of the host's default.
    #[arg(long, value_name = "PATH")]
    pub config: Option<PathBuf>,
    /// The policy every wrapped server uses.
    #[arg(long, value_name = "PATH")]
    pub policy: Option<PathBuf>,
    /// Only these entries (repeatable).
    #[arg(long, value_name = "NAME")]
    pub only: Vec<String>,
    /// Also bridge remote entries that have static headers.
    #[arg(long)]
    pub remote: bool,
    /// Print the diff; write nothing.
    #[arg(long)]
    pub dry_run: bool,
    /// The project directory (default: the current dir).
    #[arg(long, value_name = "DIR")]
    pub workspace: Option<PathBuf>,
}

/// `uninstall`.
#[derive(Debug, Args, Clone)]
pub struct UninstallArgs {
    /// The host.
    #[arg(long, value_enum)]
    pub host: HostId,
    /// Project or user config.
    #[arg(long, value_enum)]
    pub scope: Option<Scope>,
    /// Edit this file instead of the host's default.
    #[arg(long, value_name = "PATH")]
    pub config: Option<PathBuf>,
    /// Print the diff; write nothing.
    #[arg(long)]
    pub dry_run: bool,
    /// The project directory (default: the current dir).
    #[arg(long, value_name = "DIR")]
    pub workspace: Option<PathBuf>,
}

/// `lock`.
#[derive(Debug, Args, Clone, Default)]
pub struct LockArgs {
    /// `diff`: show what changed since the lock.
    #[command(subcommand)]
    pub action: Option<LockAction>,
    /// Where the catalogs come from.
    #[command(flatten)]
    pub source: LockSource,
    /// Verify instead of writing (exit 1 on drift).
    #[arg(long, conflicts_with = "update")]
    pub check: bool,
    /// Re-pin a server or one tool: SERVER or SERVER/TOOL.
    #[arg(long, value_name = "S[/T]")]
    pub update: Option<String>,
}

/// Where `lock` takes catalogs from. Default: `lock` uses the latest definitions seen in
/// the trace database; `--check`, `diff` and `--update` fetch fresh from each server's
/// pinned source.
#[derive(Debug, Args, Clone, Default)]
pub struct LockSource {
    /// The server's name (with `-- COMMAND` or `--url`), or the one server to use.
    #[arg(long)]
    pub server: Option<String>,
    /// Fetch from this Streamable HTTP server.
    #[arg(long, value_name = "URL", conflicts_with_all = ["command", "from_config"])]
    pub url: Option<String>,
    /// Fetch every stdio server of this host config.
    #[arg(long, value_name = "PATH", conflicts_with = "command")]
    pub from_config: Option<PathBuf>,
    /// Where mcp.lock.json lives (default: the current dir).
    #[arg(long, value_name = "DIR")]
    pub workspace: Option<PathBuf>,
    /// Fetch from this stdio server command (after `--`).
    #[arg(last = true, value_name = "COMMAND")]
    pub command: Vec<String>,
}

/// `lock` subcommands.
#[derive(Debug, Subcommand, Clone)]
pub enum LockAction {
    /// Show what changed since the lock.
    Diff(LockSource),
}

/// `policy` subcommands.
#[derive(Debug, Subcommand, Clone)]
pub enum PolicyAction {
    /// Validate the policy.
    Check {
        /// Make AC-P003 fatal.
        #[arg(long)]
        ci: bool,
    },
    /// Dry-run evaluation trace for one call.
    Explain {
        /// The server.
        #[arg(long)]
        server: String,
        /// The tool.
        #[arg(long)]
        tool: String,
        /// The arguments, as JSON.
        #[arg(long, value_name = "JSON")]
        args: Option<String>,
    },
    /// Generate an explicit allowlist from a server's current catalog.
    Scaffold {
        /// The server.
        #[arg(long)]
        server: String,
    },
}

/// `lint`.
#[derive(Debug, Args, Clone)]
pub struct LintArgs {
    /// Only this server.
    #[arg(long)]
    pub server: Option<String>,
    /// Output format.
    #[arg(long, default_value = "text")]
    pub format: String,
    /// Token counting.
    #[arg(long, default_value = "heuristic")]
    pub tokens: String,
}

/// Shared `bench chaos` / `bench llm` flags.
#[derive(Debug, Args, Clone)]
pub struct BenchRunArgs {
    /// The suite.
    #[arg(short = 'f', long = "file", value_name = "bench.yaml")]
    pub file: PathBuf,
    /// Cases to run.
    #[arg(short = 'n')]
    pub n: Option<u32>,
    /// Trials per case.
    #[arg(short = 'k')]
    pub k: Option<u32>,
    /// Random seed.
    #[arg(long)]
    pub seed: Option<u64>,
    /// Output format.
    #[arg(long)]
    pub format: Option<String>,
    /// Write the report here.
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// Compare with this run.
    #[arg(long)]
    pub baseline: Option<PathBuf>,
    /// Plan only.
    #[arg(long)]
    pub dry_run: bool,
}

/// `bench` subcommands.
#[derive(Debug, Subcommand, Clone)]
pub enum BenchAction {
    /// Fault injection against the servers.
    Chaos(BenchRunArgs),
    /// Model trials through the servers.
    Llm(BenchRunArgs),
    /// Compare two runs.
    Compare {
        /// The first run.
        a: String,
        /// The second run.
        b: String,
    },
}

/// `audit`.
#[derive(Debug, Args, Clone)]
pub struct AuditArgs {
    /// The server catalog.
    #[arg(long, value_name = "servers.yaml")]
    pub catalog: PathBuf,
}

/// `replay`.
#[derive(Debug, Args, Clone)]
pub struct ReplayArgs {
    /// The recorded request frame.
    pub frame_id: i64,
    /// Run it in a fresh sandboxed server instead of the live session.
    #[arg(long)]
    pub sandbox: bool,
}

/// `approve` / `deny`.
#[derive(Debug, Args, Clone)]
pub struct HoldArgs {
    /// The hold.
    pub hold_id: String,
}

/// Export formats.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum ExportFormat {
    /// One JSON object per frame.
    Jsonl,
    /// HTTP Archive (HTTP sessions only).
    Har,
}

/// `export`.
#[derive(Debug, Args, Clone)]
pub struct ExportArgs {
    /// The session.
    #[arg(long)]
    pub session: String,
    /// The format.
    #[arg(long, value_enum, default_value = "jsonl")]
    pub format: ExportFormat,
    /// Write here instead of stdout.
    #[arg(long, value_name = "FILE")]
    pub out: Option<PathBuf>,
}
