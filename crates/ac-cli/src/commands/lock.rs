//! `lock` (plan §9.2, §14): pin server catalogs in `mcp.lock.json`, check them in CI,
//! show the drift, and re-pin on purpose.
//!
//! - `lock`: writes (or merges into) the lockfile, from fresh fetches when a source is
//!   given (`-- COMMAND`, `--url`, `--from-config`), else from the latest definitions
//!   recorded in the trace database;
//! - `lock --check`: fetches fresh from each pinned server's recorded source (or the given
//!   one), prints the drift and exits 1 when there is any;
//! - `lock diff`: the same comparison, for people (exit 0);
//! - `lock --update S[/T]`: re-pins one server, or one tool of it.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use ac_engine::{
    catalog::ItemKind,
    lock::{
        DEFAULT_EXCLUDE, ItemLock, LOCKFILE_NAME, LockFile, ServerInfo, ServerLock, Source,
        canonical_hash, instructions_hash,
    },
};
use serde_json::Value;

use crate::{
    cli::{GlobalArgs, HostId, LockAction, LockArgs, LockSource},
    commands::runtime,
    exit::{ExitCode, Outcome},
    hosts::{self, HostEnv, entry},
    logging::say,
    oneshot::{FetchedCatalog, Target, fetch_catalog},
    output, paths,
};

/// `generatedBy`.
fn generated_by() -> String {
    format!("aircurtain {}", env!("CARGO_PKG_VERSION"))
}

/// A server to fetch: its name, the source to record and the fetch target.
pub(crate) type Fetch = (String, Source, Target);

/// The kind's name in messages.
fn kind_label(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::Tool => "tool",
        ItemKind::Prompt => "prompt",
        ItemKind::Resource => "resource",
        ItemKind::ResourceTemplate => "resource template",
    }
}

/// Pins a fetched catalog.
pub fn pin(source: Source, fetched: &FetchedCatalog) -> Result<ServerLock, String> {
    let mut server = ServerLock {
        source,
        server_info: fetched.server_info.as_ref().map(|info| ServerInfo {
            name: info
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            version: info
                .get("version")
                .and_then(Value::as_str)
                .map(str::to_owned),
        }),
        instructions: fetched.instructions.as_deref().map(instructions_hash),
        ..ServerLock::default()
    };
    for (kind, items) in &fetched.items {
        for item in items {
            let Some(key) = item.get(kind.key_field()).and_then(Value::as_str) else {
                continue;
            };
            let pin = canonical_hash(*kind, item, &DEFAULT_EXCLUDE).map_err(|e| e.to_string())?;
            server.items_mut(*kind).insert(key.to_owned(), pin);
        }
    }
    Ok(server)
}

/// The drift between a pinned and an observed server, one line per difference.
#[derive(Debug, Default)]
pub struct Drift {
    /// Human-readable lines (`~` changed, `+` new, `-` removed, `!` warning).
    pub lines: Vec<String>,
    /// Whether anything but a warning differs.
    pub drifted: bool,
}

/// Compares `observed` against `pinned`.
pub fn compare(pinned: &ServerLock, observed: &ServerLock) -> Drift {
    let mut drift = Drift::default();
    for kind in ItemKind::ALL {
        let (old, new) = (pinned.items(kind), observed.items(kind));
        let label = kind_label(kind);
        for (key, pin) in old {
            match new.get(key) {
                Some(seen) if seen.sha256 == pin.sha256 => {}
                Some(seen) => {
                    let mut fields = pin.changed_fields(seen);
                    if fields.is_empty() {
                        fields.push("(other fields)".into());
                    }
                    drift
                        .lines
                        .push(format!("~ {label} {key}: {} changed", fields.join(", ")));
                }
                None => drift
                    .lines
                    .push(format!("- {label} {key}: no longer listed")),
            }
        }
        for key in new.keys().filter(|k| !old.contains_key(*k)) {
            drift
                .lines
                .push(format!("+ {label} {key}: new, not pinned"));
        }
    }
    match (&pinned.instructions, &observed.instructions) {
        (a, b) if a == b => {}
        (None, Some(_)) => drift.lines.push("+ instructions: new, not pinned".into()),
        (Some(_), None) => drift.lines.push("- instructions: no longer sent".into()),
        _ => drift.lines.push("~ instructions changed".into()),
    }
    drift.drifted = !drift.lines.is_empty();
    let version = |s: &ServerLock| s.server_info.as_ref().and_then(|i| i.version.clone());
    if let (Some(old), Some(new)) = (version(pinned), version(observed))
        && old != new
    {
        drift.lines.push(format!(
            "! serverInfo.version {old} -> {new} (the server changed; review)"
        ));
    }
    drift
}

fn target_of(source: &Source) -> Option<Target> {
    match (&source.command, &source.url) {
        (Some(argv), _) if !argv.is_empty() => Some(Target::Command {
            argv: argv.clone(),
            env: Vec::new(),
        }),
        (_, Some(url)) => Some(Target::Url(url.clone())),
        _ => None,
    }
}

pub(crate) fn program_stem(program: &str) -> String {
    Path::new(program)
        .file_stem()
        .map_or_else(|| program.to_owned(), |s| s.to_string_lossy().into_owned())
}

pub(crate) fn url_host(url: &str) -> String {
    url.split("://")
        .nth(1)
        .and_then(|rest| rest.split(['/', ':']).next())
        .unwrap_or("server")
        .to_owned()
}

/// The stdio servers of a host config (unwrapped when aircurtain already wraps them).
pub(crate) fn from_config(path: &Path) -> Result<Vec<Fetch>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let is_toml = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("toml"));
    let host = if is_toml {
        HostId::Codex
    } else if text.contains("\"servers\"") && !text.contains("\"mcpServers\"") {
        HostId::Vscode
    } else {
        HostId::Cursor
    };
    let adapter = hosts::adapter(host);
    let env = HostEnv::from_env(None);
    let file = adapter.custom(path, &env);
    let entries = adapter
        .read_entries(&file, &text)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = Vec::new();
    for located in entries {
        let server = entry::unwrap(&located.entry).unwrap_or(located.entry);
        if let entry::EntryKind::Stdio {
            command, args, env, ..
        } = server.kind
        {
            let mut argv = vec![command];
            argv.extend(args);
            let env: Vec<(String, String)> = env
                .unwrap_or_default()
                .into_iter()
                .filter_map(|(k, v)| v.as_str().map(|v| (k, v.to_owned())))
                .collect();
            out.push((
                server.name,
                Source {
                    command: Some(argv.clone()),
                    url: None,
                },
                Target::Command { argv, env },
            ));
        }
    }
    Ok(out)
}

/// The fresh fetches a source names; `None` when it names none (use the default).
fn explicit(source: &LockSource) -> Result<Option<Vec<Fetch>>, String> {
    if let Some(program) = source.command.first() {
        let name = source
            .server
            .clone()
            .unwrap_or_else(|| program_stem(program));
        let recorded = Source {
            command: Some(source.command.clone()),
            url: None,
        };
        let target = Target::Command {
            argv: source.command.clone(),
            env: Vec::new(),
        };
        return Ok(Some(vec![(name, recorded, target)]));
    }
    if let Some(url) = &source.url {
        let name = source.server.clone().unwrap_or_else(|| url_host(url));
        let recorded = Source {
            command: None,
            url: Some(url.clone()),
        };
        return Ok(Some(vec![(name, recorded, Target::Url(url.clone()))]));
    }
    if let Some(path) = &source.from_config {
        let mut fetches = from_config(path)?;
        if let Some(only) = &source.server {
            fetches.retain(|(name, ..)| name == only);
        }
        return Ok(Some(fetches));
    }
    Ok(None)
}

/// Fresh fetches from the lockfile's recorded sources.
fn pinned_sources(lock: &LockFile, only: Option<&str>) -> Result<Vec<Fetch>, String> {
    let mut out = Vec::new();
    for (name, server) in &lock.servers {
        if only.is_some_and(|o| o != name) {
            continue;
        }
        let target = target_of(&server.source).ok_or_else(|| {
            format!("{name} has no pinned source; pass `--server {name} -- COMMAND` or `--url`")
        })?;
        out.push((name.clone(), server.source.clone(), target));
    }
    if let Some(only) = only
        && out.is_empty()
    {
        return Err(format!("{only} is not in the lockfile"));
    }
    Ok(out)
}

/// Fetches and pins every server in `fetches`.
fn fetch_all(fetches: Vec<Fetch>) -> Result<BTreeMap<String, ServerLock>, String> {
    let rt = runtime(false).map_err(|_| "cannot start the async runtime".to_owned())?;
    let result = rt.block_on(async {
        let mut out = BTreeMap::new();
        for (name, source, target) in fetches {
            say(format!("fetching {name}…"));
            let fetched = fetch_catalog(&name, &target)
                .await
                .map_err(|e| format!("{name}: {e}"))?;
            out.insert(name, pin(source, &fetched)?);
        }
        Ok(out)
    });
    rt.shutdown_background();
    result
}

/// Pins from the latest definitions in the trace database.
fn from_db(db: &Path, only: Option<&str>) -> Result<BTreeMap<String, ServerLock>, String> {
    if !db.is_file() {
        return Err(format!("no trace database at {}", db.display()));
    }
    let store = ac_store::Store::open(db).map_err(|e| e.to_string())?;
    let rows = store.latest_snapshots(only).map_err(|e| e.to_string())?;
    let mut out: BTreeMap<String, ServerLock> = BTreeMap::new();
    for row in rows {
        let kind = match row.kind.as_str() {
            "tool" => ItemKind::Tool,
            "prompt" => ItemKind::Prompt,
            "resource" => ItemKind::Resource,
            "resource_template" => ItemKind::ResourceTemplate,
            _ => continue,
        };
        let Ok(item) = serde_json::from_str::<Value>(&row.canonical) else {
            continue;
        };
        let pin = canonical_hash(kind, &item, &DEFAULT_EXCLUDE).map_err(|e| e.to_string())?;
        out.entry(row.server)
            .or_default()
            .items_mut(kind)
            .insert(row.item, pin);
    }
    Ok(out)
}

fn read_lock(path: &Path) -> Result<Option<LockFile>, String> {
    if !path.is_file() {
        return Ok(None);
    }
    LockFile::read(path).map(Some).map_err(|e| e.to_string())
}

fn write_lock(path: &Path, lock: &LockFile) -> Result<(), String> {
    lock.write(path).map_err(|e| e.to_string())
}

fn count(server: &ServerLock) -> String {
    let parts: Vec<String> = ItemKind::ALL
        .into_iter()
        .filter(|k| !server.items(*k).is_empty())
        .map(|k| format!("{} {}s", server.items(k).len(), kind_label(k)))
        .collect();
    if parts.is_empty() {
        "nothing listed".into()
    } else {
        parts.join(", ")
    }
}

fn usage(message: impl Into<String>) -> Outcome {
    say(message.into());
    ExitCode::UsageOrConfig.into()
}

/// `lock` (generate or merge).
fn generate(global: &GlobalArgs, source: &LockSource, path: &Path) -> Outcome {
    let existing = match read_lock(path) {
        Ok(existing) => existing,
        Err(error) => return usage(error),
    };
    let pinned = match explicit(source) {
        Ok(Some(fetches)) if fetches.is_empty() => {
            return usage("no stdio servers to lock in that config");
        }
        Ok(Some(fetches)) => fetch_all(fetches),
        Ok(None) => from_db(
            &paths::db_path(global.db.as_deref()),
            source.server.as_deref(),
        ),
        Err(error) => return usage(error),
    };
    let pinned = match pinned {
        Ok(pinned) if pinned.is_empty() => {
            return usage(
                "nothing to lock: no server catalog was recorded yet; run the server through aircurtain, or pass `--server NAME -- COMMAND`",
            );
        }
        Ok(pinned) => pinned,
        Err(error) => {
            say(error);
            return ExitCode::Upstream.into();
        }
    };
    let mut lock = existing.unwrap_or_else(|| LockFile::new(generated_by()));
    lock.generated_by = generated_by();
    for (name, mut server) in pinned {
        // A database source knows only the items: keep what the lockfile already knew.
        if let Some(old) = lock.servers.get(&name)
            && server.source == Source::default()
        {
            server.source = old.source.clone();
            server.server_info = server.server_info.or_else(|| old.server_info.clone());
            server.instructions = server.instructions.or_else(|| old.instructions.clone());
        }
        output::line(format!("{name}: {}", count(&server)));
        lock.servers.insert(name, server);
    }
    match write_lock(path, &lock) {
        Ok(()) => {
            say(format!("wrote {}", path.display()));
            ExitCode::Ok.into()
        }
        Err(error) => usage(error),
    }
}

/// `lock --check` and `lock diff`.
fn check(source: &LockSource, path: &Path, gate: bool) -> Outcome {
    let lock = match read_lock(path) {
        Ok(Some(lock)) => lock,
        Ok(None) => {
            return usage(format!(
                "no lockfile at {}; run `aircurtain lock` first",
                path.display()
            ));
        }
        Err(error) => return usage(error),
    };
    let fetches = match explicit(source) {
        Ok(Some(fetches)) => Ok(fetches),
        Ok(None) => pinned_sources(&lock, source.server.as_deref()),
        Err(error) => Err(error),
    };
    let fetches = match fetches {
        Ok(fetches) => fetches,
        Err(error) => return usage(error),
    };
    let observed = match fetch_all(fetches) {
        Ok(observed) => observed,
        Err(error) => {
            say(error);
            return ExitCode::Upstream.into();
        }
    };
    let mut drifted = false;
    for (name, seen) in &observed {
        let Some(pinned) = lock.servers.get(name) else {
            output::line(format!("{name}\n  + server: not in the lockfile"));
            drifted = true;
            continue;
        };
        let drift = compare(pinned, seen);
        if drift.lines.is_empty() {
            output::line(format!("{name}: matches the lock"));
            continue;
        }
        output::line(name);
        for line in &drift.lines {
            output::line(format!("  {line}"));
        }
        drifted |= drift.drifted;
    }
    if !gate {
        return ExitCode::Ok.into();
    }
    if drifted {
        say(
            "the servers no longer match mcp.lock.json; review the drift, then `aircurtain lock --update SERVER` to re-pin",
        );
        ExitCode::GateOrLockFailure.into()
    } else {
        ExitCode::Ok.into()
    }
}

/// `lock --update S[/T]`.
fn update(source: &LockSource, path: &Path, spec: &str) -> Outcome {
    let (server, tool) = match spec.split_once('/') {
        Some((server, tool)) => (server.to_owned(), Some(tool.to_owned())),
        None => (spec.to_owned(), None),
    };
    let mut lock = match read_lock(path) {
        Ok(Some(lock)) => lock,
        Ok(None) => {
            return usage(format!(
                "no lockfile at {}; run `aircurtain lock` first",
                path.display()
            ));
        }
        Err(error) => return usage(error),
    };
    let mut named = source.clone();
    named.server = Some(server.clone());
    let fetches = match explicit(&named) {
        Ok(Some(fetches)) => Ok(fetches),
        Ok(None) => pinned_sources(&lock, Some(&server)),
        Err(error) => Err(error),
    };
    let fetches = match fetches {
        Ok(fetches) => fetches,
        Err(error) => return usage(error),
    };
    let mut observed = match fetch_all(fetches) {
        Ok(observed) => observed,
        Err(error) => {
            say(error);
            return ExitCode::Upstream.into();
        }
    };
    let Some(fresh) = observed.remove(&server) else {
        return usage(format!("{server} was not fetched"));
    };
    lock.generated_by = generated_by();
    match tool {
        Some(tool) => {
            let Some(entry) = lock.servers.get_mut(&server) else {
                return usage(format!("{server} is not in the lockfile"));
            };
            match fresh.tools.get(&tool) {
                Some(pin) => {
                    entry.tools.insert(tool.clone(), pin.clone());
                    output::line(format!("{server}/{tool}: re-pinned"));
                }
                None => {
                    entry.tools.remove(&tool);
                    output::line(format!("{server}/{tool}: no longer listed; unpinned"));
                }
            }
        }
        None => {
            output::line(format!("{server}: re-pinned ({})", count(&fresh)));
            lock.servers.insert(server, fresh);
        }
    }
    match write_lock(path, &lock) {
        Ok(()) => {
            say(format!("wrote {}", path.display()));
            ExitCode::Ok.into()
        }
        Err(error) => usage(error),
    }
}

fn lock_path(source: &LockSource) -> PathBuf {
    let dir = source
        .workspace
        .clone()
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    dir.join(LOCKFILE_NAME)
}

/// Runs `lock`.
pub fn run(global: &GlobalArgs, args: &LockArgs) -> Outcome {
    match &args.action {
        Some(LockAction::Diff(source)) => check(source, &lock_path(source), false),
        None if args.check => check(&args.source, &lock_path(&args.source), true),
        None => match &args.update {
            Some(spec) => update(&args.source, &lock_path(&args.source), spec),
            None => generate(global, &args.source, &lock_path(&args.source)),
        },
    }
}

/// An item pin, for tests.
pub fn item_hash(kind: ItemKind, item: &Value) -> Option<ItemLock> {
    canonical_hash(kind, item, &DEFAULT_EXCLUDE).ok()
}
