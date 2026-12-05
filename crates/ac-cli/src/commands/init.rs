//! `init` (plan §11.6, §9.3.0): scaffolds the three files a project needs for CI.
//!
//! - `mcp-policy.yaml`: every server recorded in the trace database, with each of its
//!   tools listed explicitly (the `policy scaffold` block); a commented template when
//!   nothing has been recorded;
//! - `bench.yaml`: one smoke case per read-only tool of the most recently seen server
//!   (`readOnlyHint`, else a read verb at the start of the name) and a commented `llm`
//!   block;
//! - `.github/workflows/aircurtain.yml`: the GitHub Action.
//!
//! Existing files are never overwritten: they are skipped, and the run says so.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use serde_json::Value;

use crate::{
    cli::GlobalArgs,
    exit::{ExitCode, Outcome},
    logging::say,
    paths,
};

/// The files `init` writes, relative to the project directory.
pub const FILES: [&str; 3] = [
    "mcp-policy.yaml",
    "bench.yaml",
    ".github/workflows/aircurtain.yml",
];

/// Verbs that start the name of a tool that only reads.
const READ_VERBS: [&str; 10] = [
    "get", "list", "read", "search", "find", "fetch", "describe", "show", "lookup", "view",
];

/// What the trace database knows: tools per server, and how each server was started.
#[derive(Debug, Default)]
pub struct Observed {
    /// Server → its latest tool definitions.
    pub tools: BTreeMap<String, Vec<Value>>,
    /// Servers, most recently started first, with their launch: a command line or a URL.
    pub launches: Vec<(String, Launch)>,
}

/// How a server was reached.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Launch {
    /// A stdio command (as recorded: space-joined, secrets redacted).
    Command(String),
    /// A Streamable HTTP URL.
    Url(String),
}

impl Observed {
    /// Reads the trace database at `db` (nothing when there is none).
    pub fn load(db: &Path) -> Result<Self, String> {
        let mut observed = Self::default();
        if !db.is_file() {
            return Ok(observed);
        }
        let store = ac_store::Store::open(db).map_err(|e| format!("{}: {e}", db.display()))?;
        for row in store.latest_snapshots(None).map_err(|e| e.to_string())? {
            if row.kind != "tool" {
                continue;
            }
            if let Ok(tool) = serde_json::from_str::<Value>(&row.canonical) {
                observed.tools.entry(row.server).or_default().push(tool);
            }
        }
        let query = ac_store::SessionQuery {
            limit: Some(1000),
            ..ac_store::SessionQuery::default()
        };
        let mut sessions = store.sessions(&query).map_err(|e| e.to_string())?;
        sessions.sort_by_key(|s| std::cmp::Reverse(s.started_at));
        for session in sessions {
            let (Some(name), Some(upstream)) = (session.name, session.upstream) else {
                continue;
            };
            if observed.launches.iter().any(|(n, _)| *n == name) {
                continue;
            }
            let launch = if session.up_transport.as_deref() == Some("http") {
                Launch::Url(upstream)
            } else {
                Launch::Command(upstream)
            };
            observed.launches.push((name, launch));
        }
        Ok(observed)
    }

    /// The server `bench.yaml` is written for: the most recently started one with
    /// recorded tools, else the first with tools.
    fn bench_server(&self) -> Option<&str> {
        self.launches
            .iter()
            .map(|(name, _)| name.as_str())
            .find(|name| self.tools.contains_key(*name))
            .or_else(|| self.tools.keys().next().map(String::as_str))
    }
}

/// Whether `tool` only reads: its `readOnlyHint`, else (unless it is marked
/// destructive) a read verb as the first word of its name.
pub fn is_read_only(tool: &Value) -> bool {
    let hint = |key: &str| {
        tool.get("annotations")
            .and_then(|a| a.get(key))
            .and_then(Value::as_bool)
    };
    if let Some(read_only) = hint("readOnlyHint") {
        return read_only;
    }
    if hint("destructiveHint") == Some(true) {
        return false;
    }
    let name = tool.get("name").and_then(Value::as_str).unwrap_or_default();
    let first: String = name
        .split(['_', '-', '.', '/', ' '])
        .next()
        .unwrap_or_default()
        .chars()
        .take_while(|c| !c.is_uppercase())
        .collect::<String>()
        .to_lowercase();
    READ_VERBS.contains(&first.as_str())
}

/// Placeholder arguments for `tool`: each required property gets its `default`, first
/// `examples` or `enum` value, or an empty value of its type.
pub fn smoke_args(tool: &Value) -> Value {
    let schema = tool.get("inputSchema");
    let properties = schema.and_then(|s| s.get("properties"));
    let mut args = serde_json::Map::new();
    let required = schema
        .and_then(|s| s.get("required"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str);
    for name in required {
        let property = properties.and_then(|p| p.get(name));
        let pick = |key: &str| -> Option<Value> {
            let value = property?.get(key)?;
            match key {
                "default" => Some(value.clone()),
                _ => value.as_array()?.first().cloned(),
            }
        };
        let value = pick("default")
            .or_else(|| pick("examples"))
            .or_else(|| pick("enum"))
            .unwrap_or_else(|| {
                let kind = property
                    .and_then(|p| p.get("type"))
                    .and_then(|t| t.as_str().or_else(|| t.as_array()?.first()?.as_str()));
                match kind {
                    Some("integer" | "number") => Value::from(0),
                    Some("boolean") => Value::Bool(false),
                    Some("array") => Value::Array(Vec::new()),
                    Some("object") => Value::Object(serde_json::Map::new()),
                    Some("null") => Value::Null,
                    _ => Value::String(String::new()),
                }
            });
        args.insert(name.to_owned(), value);
    }
    Value::Object(args)
}

/// A YAML scalar for `text`: bare when it is a plain identifier, else JSON-quoted (JSON
/// strings are valid YAML).
fn scalar(text: &str) -> String {
    let plain = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        && text.chars().next().is_some_and(|c| c.is_ascii_alphabetic());
    if plain
        && !matches!(
            text,
            "true" | "false" | "null" | "yes" | "no" | "on" | "off"
        )
    {
        text.to_owned()
    } else {
        Value::String(text.to_owned()).to_string()
    }
}

/// `mcp-policy.yaml`.
pub fn policy_text(observed: &Observed) -> String {
    let mut out = String::from(
        "# aircurtain policy (written by `aircurtain init`).\n\
         # Every tool is listed explicitly: a tool the server adds later is not allowed\n\
         # until you add it here. Tighten rules with `deny`, `args`, `hold` or `cel`;\n\
         # see `aircurtain policy explain` and `aircurtain policy check`.\n\
         version: 1\n",
    );
    if observed.tools.is_empty() {
        out.push_str(
            "# Nothing has been recorded yet: run your servers through `aircurtain wrap`\n\
             # (or `aircurtain install`), then `aircurtain policy scaffold --server NAME`.\n\
             servers: {}\n\
             # servers:\n\
             #   my-server:\n\
             #     tools:\n\
             #       read_file: { allow: true }\n\
             #       write_file: { allow: false }\n",
        );
        return out;
    }
    out.push_str("servers:\n");
    for (server, tools) in &observed.tools {
        out.push_str(&format!("  {}:\n", scalar(server)));
        for line in super::policy::scaffold_block(tools).lines() {
            out.push_str(&format!("    {line}\n"));
        }
    }
    out
}

/// `bench.yaml`.
pub fn bench_text(observed: &Observed) -> String {
    let mut out = String::from(
        "# aircurtain bench suite (written by `aircurtain init`).\n\
         # Run it: aircurtain bench chaos -f bench.yaml\n\
         version: 1\n",
    );
    let server = observed.bench_server();
    let launch = server.and_then(|name| {
        observed
            .launches
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, launch)| launch.clone())
    });
    let name = server.unwrap_or("my-server");
    match launch {
        Some(Launch::Url(url)) => out.push_str(&format!(
            "server: {{ name: {}, url: {} }}\n",
            scalar(name),
            Value::String(url)
        )),
        Some(Launch::Command(line)) => {
            let parts: Vec<Value> = line.split_whitespace().map(Value::from).collect();
            out.push_str("# The command as recorded; check quoting and any redacted values.\n");
            out.push_str(&format!(
                "server: {{ name: {}, command: {} }}\n",
                scalar(name),
                Value::Array(parts)
            ));
        }
        None => out.push_str(&format!(
            "# Set the command that starts your MCP server.\n\
             server: {{ name: {}, command: [\"my-mcp-server\"] }}\n",
            scalar(name)
        )),
    }
    let others: Vec<&str> = observed
        .tools
        .keys()
        .map(String::as_str)
        .filter(|s| Some(*s) != server)
        .collect();
    if !others.is_empty() {
        out.push_str(&format!(
            "# Also recorded: {}. Copy this file for each server you want to bench.\n",
            others.join(", ")
        ));
    }
    out.push_str(
        "defaults: { n: 5, k: 5, timeout: 10s, seed: 42 }\n\
         gates:\n  pass_hat_k: { k: 5, min: 1.0 }\n  lint: { max_errors: 0 }\n\
         chaos:\n  profiles:\n    \
         hostile: { malformed_frame: { p: 0.2 }, slow_reader: { p: 0.1, ms: 50 } }\n    \
         load: { burst: { p: 0.2, size: 4 }, duplicate_request: { p: 0.1 } }\n",
    );
    let mut read_only: Vec<&Value> = server
        .and_then(|s| observed.tools.get(s))
        .into_iter()
        .flatten()
        .filter(|t| is_read_only(t))
        .collect();
    read_only.sort_by_key(|t| t.get("name").and_then(Value::as_str).unwrap_or_default());
    if read_only.is_empty() {
        out.push_str(
            "# No read-only tools recorded; add a smoke case per tool that is safe to call:\n\
             cases: []\n\
             #  - id: list-items\n\
             #    call: { tool: list_items, args: {} }\n\
             #    chaos: [hostile, load]\n\
             #    expect: { no_error: true, healthy_after: true }\n",
        );
    } else {
        out.push_str(
            "# One smoke case per read-only tool; replace placeholder arguments with real ones.\ncases:\n",
        );
        for tool in &read_only {
            let name = tool.get("name").and_then(Value::as_str).unwrap_or_default();
            out.push_str(&format!(
                "  - id: {}\n    call: {{ tool: {}, args: {} }}\n    chaos: [hostile, load]\n    expect: {{ no_error: true, healthy_after: true }}\n",
                scalar(name),
                Value::String(name.to_owned()),
                smoke_args(tool),
            ));
        }
    }
    let example = read_only
        .first()
        .and_then(|t| t.get("name").and_then(Value::as_str))
        .unwrap_or("list_items");
    out.push_str(&format!(
        "\n# Model routing: does the model pick the right tool? Needs ANTHROPIC_API_KEY\n\
         # (or a local OpenAI-compatible provider); estimate first with --dry-run.\n\
         # Run it: aircurtain bench llm -f bench.yaml\n\
         # llm:\n\
         #   provider: anthropic\n\
         #   # Set this to the model your production agent uses.\n\
         #   model: claude-opus-5-5\n\
         #   cases:\n\
         #     - id: pick-{id}\n\
         #       prompt: \"A user request that should use {tool}\"\n\
         #       expect: {{ tool: {tool}, args_schema_valid: true }}\n",
        id = example.replace(|c: char| !c.is_ascii_alphanumeric(), "-"),
        tool = scalar(example),
    ));
    out
}

/// `.github/workflows/aircurtain.yml`.
pub fn workflow_text() -> &'static str {
    "# aircurtain in CI (written by `aircurtain init`): lockfile drift, the linter and\n\
     # the bench suite on every pull request. If your servers need a runtime (Node,\n\
     # Python, …) or credentials, add setup steps or `env:` before the action.\n\
     name: aircurtain\n\
     on:\n\
     \x20 pull_request:\n\
     \x20 push:\n\
     \x20   branches: [main]\n\
     \n\
     permissions:\n\
     \x20 contents: read\n\
     \x20 checks: write\n\
     \x20 security-events: write\n\
     \n\
     jobs:\n\
     \x20 mcp:\n\
     \x20   runs-on: ubuntu-latest\n\
     \x20   steps:\n\
     \x20     - uses: actions/checkout@v6\n\
     \x20     - uses: aircurtain/action@v1\n\
     \x20       with:\n\
     \x20         suite: bench.yaml\n\
     \x20         policy: mcp-policy.yaml\n\
     \x20         lock: mcp.lock.json\n"
}

/// Writes the files under `dir` that don't exist yet; returns (created, skipped).
pub fn scaffold(dir: &Path, observed: &Observed) -> std::io::Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let texts = [
        policy_text(observed),
        bench_text(observed),
        workflow_text().to_owned(),
    ];
    let (mut created, mut skipped) = (Vec::new(), Vec::new());
    for (rel, text) in FILES.iter().zip(texts) {
        let path = dir.join(rel);
        if path.exists() {
            skipped.push(path);
            continue;
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // create_new: never replace a file that appeared in the meantime.
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                std::io::Write::write_all(&mut file, text.as_bytes())?;
                created.push(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => skipped.push(path),
            Err(e) => return Err(e),
        }
    }
    Ok((created, skipped))
}

/// Runs `init` in the current directory.
pub fn run(global: &GlobalArgs) -> Outcome {
    let dir = std::env::current_dir().unwrap_or_else(|_| ".".into());
    let observed = match Observed::load(&paths::db_path(global.db.as_deref())) {
        Ok(observed) => observed,
        Err(error) => {
            say(format!("init: cannot read the trace database: {error}"));
            Observed::default()
        }
    };
    let servers = observed.tools.len();
    match scaffold(&dir, &observed) {
        Ok((created, skipped)) => {
            for path in &created {
                say(format!("created {}", rel(&dir, path)));
            }
            for path in &skipped {
                say(format!("skipped {}: it already exists", rel(&dir, path)));
            }
            if servers == 0 {
                say(
                    "no servers recorded yet: the policy and suite are templates; run your servers through `aircurtain wrap` and re-run init on a fresh directory, or edit them",
                );
            } else {
                say(format!(
                    "scaffolded from {servers} recorded server(s); review the files before committing"
                ));
            }
            ExitCode::Ok.into()
        }
        Err(error) => {
            say(format!("init: {error}"));
            ExitCode::Internal.into()
        }
    }
}

fn rel(dir: &Path, path: &Path) -> String {
    path.strip_prefix(dir)
        .unwrap_or(path)
        .display()
        .to_string()
        .replace('\\', "/")
}
