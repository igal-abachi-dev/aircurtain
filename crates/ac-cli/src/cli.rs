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
    /// Sign in to remote MCP servers that use OAuth.
    Auth {
        /// The auth action.
        #[command(subcommand)]
        action: AuthAction,
    },
}

/// OAuth for an HTTP server (`wrap --url`, `proxy --upstream-url`).
#[derive(Debug, Args, Clone, Default)]
pub struct OAuthArgs {
    /// Sign in with OAuth when the server asks for it: a browser sign-in the first time
    /// (or `aircurtain auth login URL` beforehand), then refreshed automatically.
    #[arg(long)]
    pub oauth: bool,
    /// A pre-registered OAuth client id, for servers without dynamic client
    /// registration (GitHub, for one).
    #[arg(long = "oauth-client-id", value_name = "ID", requires = "oauth")]
    pub oauth_client_id: Option<String>,
    /// The environment variable that holds the OAuth client secret.
    #[arg(
        long = "oauth-client-secret-env",
        value_name = "VAR",
        requires = "oauth"
    )]
    pub oauth_client_secret_env: Option<String>,
    /// The OAuth scopes to ask for (default: what the server asks for).
    #[arg(long = "oauth-scope", value_name = "SCOPES", requires = "oauth")]
    pub oauth_scope: Option<String>,
    /// Use the client credentials grant: a machine client with its own secret, no
    /// browser.
    #[arg(long = "oauth-client-credentials", requires = "oauth")]
    pub oauth_client_credentials: bool,
    /// The loopback port of the sign-in redirect (when the client was registered with a
    /// fixed one).
    #[arg(long = "oauth-callback-port", value_name = "PORT", requires = "oauth")]
    pub oauth_callback_port: Option<u16>,
}

/// `auth login`.
#[derive(Debug, Args, Clone)]
pub struct AuthLoginArgs {
    /// The MCP server URL.
    #[arg(value_name = "URL")]
    pub url: String,
    /// Print the sign-in URL instead of opening the browser.
    #[arg(long)]
    pub no_browser: bool,
    /// A pre-registered OAuth client id.
    #[arg(long = "client-id", value_name = "ID")]
    pub client_id: Option<String>,
    /// The environment variable that holds the client secret.
    #[arg(long = "client-secret-env", value_name = "VAR")]
    pub client_secret_env: Option<String>,
    /// The scopes to ask for.
    #[arg(long, value_name = "SCOPES")]
    pub scope: Option<String>,
    /// Use the client credentials grant (no browser).
    #[arg(long)]
    pub client_credentials: bool,
    /// The loopback port of the sign-in redirect.
    #[arg(long = "callback-port", value_name = "PORT")]
    pub callback_port: Option<u16>,
}

/// `auth` subcommands.
#[derive(Debug, Subcommand, Clone)]
pub enum AuthAction {
    /// Sign in to a server now (opens the browser).
    Login(AuthLoginArgs),
    /// Forget the stored sign-in for a server.
    Logout {
        /// The MCP server URL.
        #[arg(value_name = "URL")]
        url: String,
    },
    /// List the stored sign-ins (never prints a token).
    Status,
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
    /// Also send the headers in this environment variable, a JSON object (keeps tokens
    /// off the command line; `install --remote` uses AIRCURTAIN_HEADERS).
    #[arg(long = "headers-from-env", value_name = "VAR", requires = "url")]
    pub headers_from_env: Option<String>,
    /// The original host entry of a bridged remote server (kept for `uninstall`).
    #[arg(long = "remote-entry", value_name = "TEXT", hide = true)]
    pub remote_entry: Option<String>,
    /// OAuth for the `--url` server.
    #[command(flatten)]
    pub oauth: OAuthArgs,
    /// The policy file.
    #[arg(long, value_name = "PATH", conflicts_with = "no_policy")]
    pub policy: Option<PathBuf>,
    /// Run in dev mode even if a policy file is found.
    #[arg(long)]
    pub no_policy: bool,
    /// Where to look for mcp-policy.yaml and mcp.lock.json (default: the current dir).
    #[arg(long, value_name = "DIR")]
    pub workspace: Option<PathBuf>,
    /// Require mcp.lock.json (it is verified whenever it exists in the workspace; with
    /// this flag a missing file is an error).
    #[arg(long)]
    pub lock: bool,
    /// Locked mode: block anything not pinned.
    #[arg(long)]
    pub locked: bool,
    /// A policy context value, overriding the file's `context` (repeatable).
    #[arg(long = "ctx", value_name = "KEY=VALUE")]
    pub ctx: Vec<String>,
    /// Let tool-call URLs reach this private range (CIDR or address; repeatable).
    #[arg(long = "allow-private-net", value_name = "CIDR")]
    pub allow_private_net: Vec<String>,
    /// Resolve the host names in tool-call URLs and refuse ones that point inside
    /// (2 s limit; the server may still resolve differently later).
    #[arg(long = "ssrf-resolve")]
    pub ssrf_resolve: bool,
    /// Raise or lower the frame size cap (bytes, at most 64 MiB; default 16 MiB).
    #[arg(long = "max-frame-bytes", value_name = "BYTES")]
    pub max_frame_bytes: Option<usize>,
    /// Raise or lower the in-flight request cap (default 256).
    #[arg(long = "max-inflight", value_name = "N")]
    pub max_inflight: Option<usize>,
    /// UNSAFE: don't verify list items against mcp.lock.json (recorded on the session).
    #[arg(long = "unsafe-ignore-lock")]
    pub unsafe_ignore_lock: bool,
    /// Response mocks to load at startup (a YAML `mocks:` list; see the README).
    #[arg(long, value_name = "FILE")]
    pub mocks: Option<PathBuf>,
    /// Don't host or open the UI.
    #[arg(long)]
    pub headless: bool,
    /// Open the UI in a browser.
    #[arg(long, conflicts_with = "headless")]
    pub open: bool,
    /// The UI port (the next ten are tried when it is taken).
    #[arg(long, default_value_t = 6274, value_name = "PORT")]
    pub ui_port: u16,
    /// Inject host-directed faults from this chaos profile (errors, latency, timeouts,
    /// dropped notifications, reordering, duplicated, truncated or malformed answers).
    #[arg(long, value_name = "PROFILE")]
    pub chaos: Option<String>,
    /// The bench file whose `chaos.profiles` holds the profile.
    #[arg(
        long,
        value_name = "FILE",
        default_value = "bench.yaml",
        requires = "chaos"
    )]
    pub chaos_file: PathBuf,
    /// The chaos seed (random and printed when not given).
    #[arg(long, value_name = "N", requires = "chaos")]
    pub seed: Option<u64>,
    /// Restart the server when it crashes (modern era only).
    #[arg(long)]
    pub restart: bool,
    /// Seconds a forwarded request may wait for the server: then the host gets error
    /// -32013 and the server a cancel (time waiting for an approval doesn't count).
    #[arg(long, value_name = "SECS", value_parser = clap::value_parser!(u64).range(1..))]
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
    /// Pass each client's own Authorization header to the --upstream-url server (the
    /// client token moves to X-Aircurtain-Token).
    #[arg(long, requires = "upstream_url", conflicts_with = "oauth")]
    pub forward_auth: bool,
    /// This proxy's URL as clients reach it (behind TLS or a reverse proxy), for the
    /// OAuth metadata --forward-auth publishes; default http://<Host>/mcp.
    #[arg(long, value_name = "URL", requires = "forward_auth")]
    pub public_url: Option<String>,
    /// OAuth for the --upstream-url server (one shared sign-in).
    #[command(flatten)]
    pub oauth: OAuthArgs,
    /// Extra allowed Host header values (needed for non-loopback --listen).
    #[arg(long = "allowed-host", value_name = "HOST:PORT")]
    pub allowed_hosts: Vec<String>,
    /// Let tool-call URLs reach this private range (CIDR or address; repeatable).
    #[arg(long = "allow-private-net", value_name = "CIDR")]
    pub allow_private_net: Vec<String>,
    /// Resolve the host names in tool-call URLs and refuse ones that point inside
    /// (2 s limit; the server may still resolve differently later).
    #[arg(long = "ssrf-resolve")]
    pub ssrf_resolve: bool,
    /// Raise or lower the frame size cap (bytes, at most 64 MiB; default 16 MiB).
    #[arg(long = "max-frame-bytes", value_name = "BYTES")]
    pub max_frame_bytes: Option<usize>,
    /// Raise or lower the in-flight request cap (default 256).
    #[arg(long = "max-inflight", value_name = "N")]
    pub max_inflight: Option<usize>,
    /// UNSAFE: don't verify list items against mcp.lock.json (recorded on the session).
    #[arg(long = "unsafe-ignore-lock")]
    pub unsafe_ignore_lock: bool,
    /// Response mocks to load at startup (a YAML `mocks:` list; see the README).
    #[arg(long, value_name = "FILE")]
    pub mocks: Option<PathBuf>,
    /// The policy file.
    #[arg(long, value_name = "PATH")]
    pub policy: Option<PathBuf>,
    /// Where to look for mcp.lock.json (default: the current dir).
    #[arg(long, value_name = "DIR")]
    pub workspace: Option<PathBuf>,
    /// Require mcp.lock.json (every session's catalog is verified against it, under the
    /// server name, whenever it exists in the workspace; with this flag a missing file
    /// is an error).
    #[arg(long)]
    pub lock: bool,
    /// The server name sessions run under (default: the upstream program's file stem, or
    /// the upstream URL's host); it keys the lockfile entry.
    #[arg(long, value_name = "NAME")]
    pub name: Option<String>,
    /// Locked mode.
    #[arg(long)]
    pub locked: bool,
    /// A policy context value, overriding the file's `context` (repeatable).
    #[arg(long = "ctx", value_name = "KEY=VALUE")]
    pub ctx: Vec<String>,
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
    /// Also bridge remote (URL) entries through aircurtain: static headers move to the
    /// entry's env; entries without them sign in with OAuth.
    #[arg(long)]
    pub remote: bool,
    /// Print the diff; write nothing.
    #[arg(long)]
    pub dry_run: bool,
    /// The project directory (default: the current dir). Wrapped entries get it as
    /// `--workspace`, so their mcp-policy.yaml and mcp.lock.json are found wherever the
    /// host starts them.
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

/// Where `policy` subcommands find the policy.
#[derive(Debug, Args, Clone, Default)]
pub struct PolicyFile {
    /// The policy file (default: $AIRCURTAIN_POLICY, else <workspace>/mcp-policy.yaml).
    #[arg(long, value_name = "PATH")]
    pub policy: Option<PathBuf>,
    /// Where to look for mcp-policy.yaml (default: the current dir).
    #[arg(long, value_name = "DIR")]
    pub workspace: Option<PathBuf>,
    /// A policy context value, overriding the file's `context` (repeatable).
    #[arg(long = "ctx", value_name = "KEY=VALUE")]
    pub ctx: Vec<String>,
}

/// `policy check` output.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum CheckFormat {
    /// `file:line:col: level[rule]: message`.
    #[default]
    Text,
    /// One JSON document.
    Json,
}

/// `policy` subcommands.
#[derive(Debug, Subcommand, Clone)]
pub enum PolicyAction {
    /// Validate the policy.
    Check {
        /// The policy.
        #[command(flatten)]
        file: PolicyFile,
        /// Make AC-P003 (`mode: monitor`) fatal.
        #[arg(long)]
        ci: bool,
        /// Output format.
        #[arg(long, value_enum, default_value_t = CheckFormat::Text)]
        format: CheckFormat,
    },
    /// Dry-run evaluation trace for one call.
    Explain {
        /// The policy.
        #[command(flatten)]
        file: PolicyFile,
        /// The server.
        #[arg(long)]
        server: String,
        /// The tool.
        #[arg(long)]
        tool: String,
        /// The arguments, as JSON.
        #[arg(long, value_name = "JSON")]
        args: Option<String>,
        /// A catalog file (a `tools/list` result, or a JSON array of tools) instead of
        /// the latest snapshot in the trace database.
        #[arg(long, value_name = "FILE")]
        catalog: Option<PathBuf>,
        /// Print the trace as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Generate an explicit allowlist from a server's current catalog.
    Scaffold {
        /// The policy.
        #[command(flatten)]
        file: PolicyFile,
        /// The server.
        #[arg(long)]
        server: String,
        /// A catalog file instead of the latest snapshot in the trace database.
        #[arg(long, value_name = "FILE")]
        catalog: Option<PathBuf>,
        /// Print the block instead of writing it into the policy.
        #[arg(long)]
        print: bool,
        /// Write without asking (the diff is still shown).
        #[arg(long)]
        yes: bool,
    },
}

/// `lint`.
#[derive(Debug, Args, Clone)]
pub struct LintArgs {
    /// The server's name (with `-- COMMAND`, `--url` or `--catalog`), or the one server
    /// to lint from `--from-config` or the trace database.
    #[arg(long)]
    pub server: Option<String>,
    /// Lint this Streamable HTTP server.
    #[arg(long, value_name = "URL", conflicts_with_all = ["command", "from_config", "catalog"])]
    pub url: Option<String>,
    /// Lint a catalog file (`{"tools": [], "prompts": [], "resources": []}`).
    #[arg(long, value_name = "FILE", conflicts_with_all = ["command", "from_config"])]
    pub catalog: Option<PathBuf>,
    /// Lint every stdio server of this host config.
    #[arg(long, value_name = "PATH", conflicts_with = "command")]
    pub from_config: Option<PathBuf>,
    /// The policy to check (AC-P rules; default: ./mcp-policy.yaml when present).
    #[arg(long, value_name = "PATH")]
    pub policy: Option<PathBuf>,
    /// Output format.
    #[arg(long, value_enum, default_value_t = LintFormat::Text)]
    pub format: LintFormat,
    /// Write the report here instead of stdout.
    #[arg(long, value_name = "FILE")]
    pub out: Option<PathBuf>,
    /// Token counting: an offline estimate, or Anthropic's count_tokens endpoint
    /// (needs ANTHROPIC_API_KEY).
    #[arg(long, value_enum, default_value_t = TokenMode::Heuristic)]
    pub tokens: TokenMode,
    /// The model count_tokens counts for (with --tokens anthropic).
    #[arg(
        long = "tokens-model",
        value_name = "MODEL",
        default_value = "claude-opus-5-5"
    )]
    pub tokens_model: String,
    /// CI mode: `mode: monitor` (AC-P003) is an error.
    #[arg(long)]
    pub ci: bool,
    /// Lint this stdio server command (after `--`).
    #[arg(last = true, value_name = "COMMAND")]
    pub command: Vec<String>,
}

/// `lint --format`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum LintFormat {
    /// Findings grouped by server.
    #[default]
    Text,
    /// The lint report as JSON.
    Json,
    /// SARIF 2.1.0 for code scanning.
    Sarif,
}

/// `--tokens`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum TokenMode {
    /// ceil(canonical JSON bytes / 3.5): offline and deterministic.
    #[default]
    Heuristic,
    /// Anthropic's count_tokens endpoint.
    Anthropic,
}

/// Shared `bench chaos` / `bench llm` flags.
#[derive(Debug, Args, Clone)]
pub struct BenchRunArgs {
    /// The suite.
    #[arg(short = 'f', long = "file", value_name = "bench.yaml")]
    pub file: PathBuf,
    /// Trials per case (overrides the suite).
    #[arg(short = 'n')]
    pub n: Option<u32>,
    /// The k of pass^k and pass@k (overrides the suite).
    #[arg(short = 'k')]
    pub k: Option<u32>,
    /// Random seed (overrides the suite).
    #[arg(long)]
    pub seed: Option<u64>,
    /// Output format: text, json, junit, sarif, markdown or github.
    #[arg(long)]
    pub format: Option<String>,
    /// Write the report here.
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// Compare with this JSON report or stored run id; a regression fails the gate.
    #[arg(long)]
    pub baseline: Option<PathBuf>,
    /// Leave timings and run ids out of the report, so a fixed seed gives the same bytes.
    #[arg(long)]
    pub redact_timing: bool,
    /// chaos: print the fault plan without starting anything; llm: estimate the input
    /// tokens without calling the model.
    #[arg(long)]
    pub dry_run: bool,
    /// llm: stop the run before input tokens (cache reads included) exceed this.
    #[arg(long, value_name = "TOKENS")]
    pub max_input_tokens: Option<u64>,
    /// llm: stop the run once output tokens exceed this.
    #[arg(long, value_name = "TOKENS")]
    pub max_output_tokens: Option<u64>,
    /// llm --dry-run: how to count tokens (`anthropic` calls the count-tokens endpoint).
    #[arg(long, value_enum, default_value = "heuristic")]
    pub tokens: TokenMode,
}

/// `bench` subcommands.
#[derive(Debug, Subcommand, Clone)]
pub enum BenchAction {
    /// Fault injection against the servers.
    Chaos(BenchRunArgs),
    /// Model trials through the servers.
    Llm(BenchRunArgs),
    /// Compare two runs (run ids or JSON report files): per-case pass^k and p95 deltas;
    /// exit 1 when B regresses against A.
    Compare(BenchCompareArgs),
}

/// `bench compare`.
#[derive(Debug, Args, Clone)]
pub struct BenchCompareArgs {
    /// The baseline: a run id or a JSON report file.
    pub a: String,
    /// The candidate: a run id or a JSON report file.
    pub b: String,
    /// text (a table, default) or json.
    #[arg(long)]
    pub format: Option<String>,
}

/// `audit`.
#[derive(Debug, Args, Clone)]
pub struct AuditArgs {
    /// The server catalog.
    #[arg(long, value_name = "servers.yaml")]
    pub catalog: PathBuf,
    /// The report format.
    #[arg(long, value_enum, default_value_t)]
    pub format: AuditFormat,
    /// Write the report here instead of stdout.
    #[arg(long, value_name = "FILE")]
    pub out: Option<PathBuf>,
}

/// `audit --format`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum AuditFormat {
    /// A Markdown document.
    #[default]
    Markdown,
    /// A standalone HTML page.
    Html,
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
    /// The hold (the approvals list or the `hold` finding shows it).
    pub hold_id: String,
    /// Approve with these arguments instead (a JSON object); the edited call goes
    /// through every floor and policy check again.
    #[arg(long, value_name = "JSON")]
    pub args: Option<String>,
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
