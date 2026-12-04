//! `record-golden`: records a golden trace from a real MCP server.
//!
//! ```text
//! record-golden [--era legacy|modern] [--out DIR] <name> -- <cmd> [args...]
//! ```
//!
//! Runs the handshake (`initialize` or `server/discover`), every list method the server
//! advertises (following pagination), and one call of each read-only tool in the
//! per-server script. Writes `<DIR>/<name>.jsonl` (default `crates/ac-testkit/golden`),
//! one object per frame: `{"dir":"c2s"|"s2c","t_ms":<offset>,"frame":<json>}`.
//!
//! A `<TMP>` argument is replaced by a fresh temporary folder containing `hello.txt`.
//! Usernames, the home folder and that temporary folder are scrubbed from the output.
//! On Windows, name npm shims explicitly (`npx.cmd`).

use std::{
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

use ac_testkit::{LineDir, ScriptedHost};
use serde_json::{Value, json};

/// Time allowed for the first reply (npx may download the package first).
const STARTUP_TIMEOUT: Duration = Duration::from_secs(180);
/// Time allowed for every later reply.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// How long to collect trailing notifications before closing.
const SETTLE: Duration = Duration::from_millis(500);

struct Options {
    era_modern: bool,
    out: PathBuf,
    name: String,
    command: Vec<String>,
}

fn parse_args() -> Result<Options, String> {
    let mut args = std::env::args().skip(1);
    let mut era_modern = false;
    let mut out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("golden");
    let mut name = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--era" => match args.next().as_deref() {
                Some("legacy") => era_modern = false,
                Some("modern") => era_modern = true,
                other => return Err(format!("--era needs legacy or modern, got {other:?}")),
            },
            "--out" => out = args.next().ok_or("--out needs a folder")?.into(),
            "--" => break,
            _ if name.is_none() => name = Some(arg),
            _ => return Err(format!("unexpected argument {arg:?}")),
        }
    }
    let name = name.ok_or("missing <name>")?;
    let command: Vec<String> = args.collect();
    if command.is_empty() {
        return Err("missing `-- <cmd> [args...]`".into());
    }
    Ok(Options {
        era_modern,
        out,
        name,
        command,
    })
}

/// Safe arguments for read-only tools, per tool name; only tools the server lists run.
fn script(tmp: &Path) -> Vec<(&'static str, Value)> {
    let tmp = tmp.to_string_lossy().into_owned();
    let hello = Path::new(&tmp)
        .join("hello.txt")
        .to_string_lossy()
        .into_owned();
    vec![
        // @modelcontextprotocol/server-everything (old and new tool names)
        ("echo", json!({"message": "hello golden"})),
        ("add", json!({"a": 1, "b": 2})),
        ("get-sum", json!({"a": 1, "b": 2})),
        ("getTinyImage", json!({})),
        ("get-tiny-image", json!({})),
        ("annotatedMessage", json!({"messageType": "success"})),
        ("get-annotated-message", json!({"messageType": "success"})),
        // @modelcontextprotocol/server-filesystem
        ("list_allowed_directories", json!({})),
        ("list_directory", json!({"path": tmp})),
        ("directory_tree", json!({"path": tmp})),
        ("read_text_file", json!({"path": hello})),
        ("read_file", json!({"path": hello})),
        ("get_file_info", json!({"path": hello})),
        ("search_files", json!({"path": tmp, "pattern": "hello"})),
    ]
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let options = match parse_args() {
        Ok(options) => options,
        Err(error) => {
            eprintln!("record-golden: {error}");
            eprintln!(
                "usage: record-golden [--era legacy|modern] [--out DIR] <name> -- <cmd> [args...]"
            );
            return ExitCode::from(2);
        }
    };
    let tmp = std::env::temp_dir().join(format!("ac-golden-{}", std::process::id()));
    let result = record(&options, &tmp).await;
    let _ = std::fs::remove_dir_all(&tmp);
    match result {
        Ok(path) => {
            eprintln!("record-golden: wrote {}", path.display());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("record-golden: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn record(options: &Options, tmp: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(tmp).map_err(|e| format!("cannot create {}: {e}", tmp.display()))?;
    std::fs::write(tmp.join("hello.txt"), "hello from a golden trace\n")
        .map_err(|e| format!("cannot write the sample file: {e}"))?;
    let tmp = dunce_like(tmp);
    let tmp_text = tmp.to_string_lossy().into_owned();
    let command: Vec<String> = options
        .command
        .iter()
        .map(|arg| arg.replace("<TMP>", &tmp_text))
        .collect();
    let (program, args) = command.split_first().ok_or("empty command")?;
    let mut host = ScriptedHost::spawn(program, args).map_err(|e| e.to_string())?;

    host.set_timeout(STARTUP_TIMEOUT);
    let hello = if options.era_modern {
        host.discover_modern().await
    } else {
        host.initialize_legacy().await
    }
    .map_err(|e| format!("handshake failed: {e}"))?;
    host.set_timeout(CALL_TIMEOUT);

    let capabilities = hello.get("capabilities").cloned().unwrap_or(Value::Null);
    let mut tools = Vec::new();
    if capabilities.get("tools").is_some() {
        tools = list_all(&mut host, "tools/list", "tools").await;
    }
    if capabilities.get("prompts").is_some() {
        list_all(&mut host, "prompts/list", "prompts").await;
    }
    if capabilities.get("resources").is_some() {
        list_all(&mut host, "resources/list", "resources").await;
        list_all(&mut host, "resources/templates/list", "resourceTemplates").await;
    }
    for (name, arguments) in script(&tmp) {
        if tools
            .iter()
            .any(|tool| tool.get("name") == Some(&json!(name)))
        {
            let call = host
                .request("tools/call", json!({"name": name, "arguments": arguments}))
                .await;
            if let Err(error) = call {
                eprintln!("record-golden: {name}: {error}");
            }
        }
    }
    tokio::time::sleep(SETTLE).await;
    let transcript = host.transcript();
    host.close_stdin();
    if host.wait().await.is_err() {
        let _ = host.kill().await;
    }

    let scrub = Scrubber::new(&tmp);
    let mut out = String::new();
    for line in transcript {
        let Ok(mut frame) = serde_json::from_str::<Value>(line.line.trim_end()) else {
            eprintln!("record-golden: skipping a non-JSON stdout line");
            continue;
        };
        scrub.value(&mut frame);
        let dir = match line.dir {
            LineDir::ClientToServer => "c2s",
            LineDir::ServerToClient => "s2c",
        };
        let t_ms = u64::try_from(line.at.as_millis()).unwrap_or(u64::MAX);
        let entry = json!({"dir": dir, "t_ms": t_ms, "frame": frame});
        out.push_str(&serde_json::to_string(&entry).map_err(|e| e.to_string())?);
        out.push('\n');
    }
    std::fs::create_dir_all(&options.out)
        .map_err(|e| format!("cannot create {}: {e}", options.out.display()))?;
    let path = options.out.join(format!("{}.jsonl", options.name));
    std::fs::write(&path, out).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(path)
}

/// Requests every page of a list method; returns the accumulated items.
async fn list_all(host: &mut ScriptedHost, method: &str, field: &str) -> Vec<Value> {
    let mut items = Vec::new();
    let mut cursor: Option<Value> = None;
    for _ in 0..100 {
        let params = match &cursor {
            Some(cursor) => json!({"cursor": cursor}),
            None => json!({}),
        };
        match host.request(method, params).await {
            Ok(result) => {
                if let Some(page) = result.get(field).and_then(Value::as_array) {
                    items.extend(page.iter().cloned());
                }
                match result.get("nextCursor") {
                    Some(next) if !next.is_null() => cursor = Some(next.clone()),
                    _ => break,
                }
            }
            Err(error) => {
                eprintln!("record-golden: {method}: {error}");
                break;
            }
        }
    }
    items
}

/// Canonicalizes without the Windows `\\?\` prefix (dunce isn't a testkit dependency).
fn dunce_like(path: &Path) -> PathBuf {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = canonical.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(stripped) if !stripped.starts_with("UNC") => PathBuf::from(stripped),
        _ => canonical,
    }
}

/// Replaces machine-specific strings with placeholders.
struct Scrubber {
    /// `(needle, placeholder)`, longest needles first.
    pairs: Vec<(String, &'static str)>,
}

impl Scrubber {
    fn new(tmp: &Path) -> Self {
        let mut pairs = Vec::new();
        let mut add = |path: String, placeholder: &'static str| {
            if path.len() > 3 {
                pairs.push((path.replace('\\', "/"), placeholder));
                pairs.push((path.replace('/', "\\"), placeholder));
                pairs.push((path, placeholder));
            }
        };
        add(tmp.to_string_lossy().into_owned(), "<TMP>");
        add(
            std::env::temp_dir()
                .to_string_lossy()
                .trim_end_matches(['\\', '/'])
                .to_owned(),
            "<TMP>",
        );
        for var in ["USERPROFILE", "HOME"] {
            if let Ok(home) = std::env::var(var) {
                add(home, "<HOME>");
            }
        }
        for var in ["USERNAME", "USER"] {
            if let Ok(user) = std::env::var(var)
                && user.len() > 2
            {
                pairs.push((user, "<USER>"));
            }
        }
        pairs.sort_by_key(|(needle, _)| std::cmp::Reverse(needle.len()));
        pairs.dedup();
        Self { pairs }
    }

    fn text(&self, text: &str) -> String {
        let mut out = text.to_owned();
        for (needle, placeholder) in &self.pairs {
            if out.contains(needle.as_str()) {
                out = out.replace(needle.as_str(), placeholder);
            }
        }
        out
    }

    fn value(&self, value: &mut Value) {
        match value {
            Value::String(text) => *text = self.text(text),
            Value::Array(items) => items.iter_mut().for_each(|item| self.value(item)),
            Value::Object(map) => {
                let entries: Vec<(String, Value)> = std::mem::take(map).into_iter().collect();
                for (key, mut item) in entries {
                    self.value(&mut item);
                    map.insert(self.text(&key), item);
                }
            }
            _ => {}
        }
    }
}
