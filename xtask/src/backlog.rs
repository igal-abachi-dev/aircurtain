use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs::{self, OpenOptions},
    io::{self, Write},
    path::Path,
};

use clap::Subcommand;
use serde::Deserialize;

#[derive(Subcommand)]
pub(crate) enum Action {
    /// Validate backlog metadata and dependencies.
    Check,
    /// Print the first available non-human sub-task.
    Next,
    /// Promote items whose prerequisites are complete.
    Promote,
    /// Print sub-task dependencies in Mermaid format.
    Graph {
        #[arg(long)]
        epic: Option<String>,
    },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    key: String,
    #[serde(rename = "type")]
    kind: String,
    parent: Option<String>,
    priority: String,
    status: String,
    sprint: Option<u32>,
    #[serde(default)]
    depends_on: Vec<String>,
    assignee: Option<String>,
    blocked_reason: Option<String>,
    #[serde(default, rename = "labels")]
    _labels: Vec<String>,
}

struct Entry<'a> {
    item: Item,
    heading: &'a str,
    line: usize,
    body_start: usize,
    body_end: usize,
}

pub(crate) fn run(action: Action, path: &Path) -> io::Result<u8> {
    let source = fs::read_to_string(path)?;
    let (entries, mut errors) = parse(&source);
    errors.extend(validate(&entries));
    for error in &errors {
        eprintln!("{error}");
    }
    if !errors.is_empty() {
        return Ok(1);
    }
    match action {
        Action::Check => {
            let active = entries
                .iter()
                .filter(|entry| entry.item.status == "In Progress")
                .count();
            if active > 1 {
                eprintln!("warning: {active} items are In Progress");
            }
            println!("{} backlog items checked", entries.len());
        }
        Action::Next => {
            if let Some(entry) = next(&entries) {
                println!(
                    "{}  {}  backlog.md:{}",
                    entry.item.key, entry.heading, entry.line
                );
            } else {
                println!("No non-human sub-task is Ready.");
            }
        }
        Action::Promote => {
            let (updated, promoted) = promote(&source, &entries);
            if !promoted.is_empty() {
                replace(path, updated.as_bytes())?;
            }
            for key in promoted {
                println!("{key}");
            }
        }
        Action::Graph { epic } => graph(&entries, epic.as_deref()),
    }
    Ok(0)
}

fn parse(source: &str) -> (Vec<Entry<'_>>, Vec<String>) {
    let mut entries = Vec::new();
    let mut errors = Vec::new();
    let mut fence = None;
    let mut previous_line = "";
    let mut offset = 0;

    for (index, raw_line) in source.split_inclusive('\n').enumerate() {
        let line = raw_line.trim_end_matches(['\r', '\n']);
        let trimmed = line.trim();
        let tick_count = trimmed.bytes().take_while(|&byte| byte == b'`').count();
        if let Some((opening_ticks, is_yaml, heading, heading_line, body_start)) = fence {
            if tick_count >= opening_ticks && trimmed.len() == tick_count {
                let body = &source[body_start..offset];
                if is_yaml && body.lines().any(|line| line.starts_with("key:")) {
                    match serde_saphyr::from_str::<Item>(body) {
                        Ok(item) => entries.push(Entry {
                            item,
                            heading,
                            line: heading_line,
                            body_start,
                            body_end: offset,
                        }),
                        Err(error) => errors.push(format!("backlog.md:{}: {error}", index + 1)),
                    }
                }
                fence = None;
            }
        } else if tick_count >= 3 {
            fence = Some((
                tick_count,
                trimmed == "```yaml",
                previous_line,
                index,
                offset + raw_line.len(),
            ));
        }
        previous_line = line.trim_start_matches('#').trim_start();
        offset += raw_line.len();
    }
    if let Some((_, true, _, line, start)) = fence
        && source[start..].lines().any(|line| line.starts_with("key:"))
    {
        errors.push(format!("backlog.md:{line}: unclosed metadata block"));
    }
    (entries, errors)
}

fn index<'a>(entries: &'a [Entry<'_>]) -> HashMap<&'a str, &'a Item> {
    entries
        .iter()
        .map(|entry| (entry.item.key.as_str(), &entry.item))
        .collect()
}

fn validate(entries: &[Entry<'_>]) -> Vec<String> {
    let mut errors = Vec::new();
    let by_key = index(entries);
    let mut seen = HashSet::new();

    for Entry { item, .. } in entries {
        let key = &item.key;
        if !seen.insert(key) {
            errors.push(format!("duplicate key {key}"));
        }
        if !matches!(
            item.status.as_str(),
            "Backlog" | "Ready" | "In Progress" | "In Review" | "Blocked" | "Done"
        ) {
            errors.push(format!("{key}: unknown status {}", item.status));
        }
        if item.status == "Blocked"
            && item
                .blocked_reason
                .as_deref()
                .is_none_or(|reason| reason.trim().is_empty())
        {
            errors.push(format!("{key}: Blocked requires blockedReason"));
        }
        if let Some(parent) = &item.parent
            && !by_key.contains_key(parent.as_str())
        {
            errors.push(format!("{key}: unknown parent {parent}"));
        }
        if item.kind == "Sub-task" {
            if item.parent.as_deref().is_none_or(|parent| {
                key.strip_prefix(parent)
                    .is_none_or(|suffix| !suffix.starts_with("-T"))
            }) {
                errors.push(format!("{key}: expected a key starting with <parent>-T"));
            }
            if item.sprint.is_none() {
                errors.push(format!("{key}: sub-task requires a sprint"));
            }
            if priority(&item.priority).is_none() {
                errors.push(format!("{key}: unknown priority {}", item.priority));
            }
        }
        for dependency in &item.depends_on {
            let Some(prerequisite) = by_key.get(dependency.as_str()) else {
                errors.push(format!("{key}: unknown dependency {dependency}"));
                continue;
            };
            if item.kind == "Sub-task" {
                if matches!(item.status.as_str(), "Ready" | "In Progress")
                    && prerequisite.status != "Done"
                {
                    errors.push(format!("{key}: {dependency} must be Done"));
                }
                if let Some((scheduled, required)) = item.sprint.zip(prerequisite.sprint)
                    && scheduled < required
                {
                    errors.push(format!(
                        "{key}: {dependency} is scheduled in later sprint {required}"
                    ));
                }
            }
        }
    }

    // Roll-up dependencies are planning hints and may reference each other.
    let mut visited = HashSet::new();
    let mut path = Vec::new();
    for Entry { item, .. } in entries {
        visit(item, &by_key, &mut visited, &mut path, &mut errors);
    }
    errors
}

fn visit<'a>(
    item: &'a Item,
    by_key: &HashMap<&str, &'a Item>,
    visited: &mut HashSet<&'a str>,
    path: &mut Vec<&'a str>,
    errors: &mut Vec<String>,
) {
    if item.kind != "Sub-task" {
        return;
    }
    if let Some(start) = path.iter().position(|key| *key == item.key) {
        let cycle = path[start..]
            .iter()
            .copied()
            .chain([item.key.as_str()])
            .collect::<Vec<_>>();
        errors.push(format!("dependency cycle: {}", cycle.join(" -> ")));
        return;
    }
    if visited.insert(&item.key) {
        path.push(&item.key);
        for dependency in &item.depends_on {
            if let Some(prerequisite) = by_key.get(dependency.as_str()) {
                visit(prerequisite, by_key, visited, path, errors);
            }
        }
        path.pop();
    }
}

fn priority(value: &str) -> Option<u8> {
    match value {
        "Highest" => Some(0),
        "High" => Some(1),
        "Medium" => Some(2),
        "Low" => Some(3),
        _ => None,
    }
}

fn next<'a>(entries: &'a [Entry<'_>]) -> Option<&'a Entry<'a>> {
    entries
        .iter()
        .filter(|Entry { item, .. }| {
            item.kind == "Sub-task"
                && item.status == "Ready"
                && item.assignee.as_deref() != Some("human")
        })
        .min_by_key(|entry| {
            (
                entry.item.sprint,
                priority(&entry.item.priority),
                &entry.item.key,
            )
        })
}

fn promote<'a>(source: &str, entries: &'a [Entry<'_>]) -> (String, Vec<&'a str>) {
    let by_key = index(entries);
    let mut changed = Vec::new();
    let mut result = String::with_capacity(source.len());
    let mut copied = 0;
    for entry in entries {
        let item = &entry.item;
        if item.status != "Backlog"
            || !item.depends_on.iter().all(|dependency| {
                by_key
                    .get(dependency.as_str())
                    .is_some_and(|dependency| dependency.status == "Done")
            })
        {
            continue;
        }
        let body = &source[entry.body_start..entry.body_end];
        let mut line_start = entry.body_start;
        for line in body.split_inclusive('\n') {
            if let Some(value) = line.strip_prefix("status:") {
                let leading = value.len() - value.trim_start().len();
                let value_start = line_start + "status:".len() + leading;
                if source[value_start..].starts_with("Backlog") {
                    result.push_str(&source[copied..value_start]);
                    result.push_str("Ready");
                    copied = value_start + "Backlog".len();
                    changed.push(item.key.as_str());
                }
                break;
            }
            line_start += line.len();
        }
    }
    result.push_str(&source[copied..]);
    (result, changed)
}

fn replace(path: &Path, contents: &[u8]) -> io::Result<()> {
    let temporary = path.with_extension(format!("md.{}.tmp", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let result = file.write_all(contents).and_then(|()| file.sync_all());
    drop(file);
    let result = result.and_then(|()| fs::rename(&temporary, path));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn graph(entries: &[Entry<'_>], epic: Option<&str>) {
    let prefix = epic.map(|key| format!("{key}-"));
    let sub_tasks: BTreeSet<_> = entries
        .iter()
        .filter(|entry| entry.item.kind == "Sub-task")
        .map(|entry| entry.item.key.as_str())
        .collect();
    println!("flowchart LR");
    for entry in entries {
        let item = &entry.item;
        if sub_tasks.contains(item.key.as_str())
            && prefix
                .as_ref()
                .is_none_or(|prefix| item.key.starts_with(prefix))
        {
            let id = item.key.replace('-', "_");
            println!("    {id}[\"{}\"]", item.key);
            for dependency in &item.depends_on {
                if sub_tasks.contains(dependency.as_str()) {
                    let upstream = dependency.replace('-', "_");
                    println!("    {upstream}[\"{dependency}\"] --> {id}");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"#### E00-EN01 · Parent
```yaml
key: E00-EN01
type: Enabler
priority: High
status: Backlog
```

##### E00-EN01-T01 · First
```yaml
key: E00-EN01-T01
type: Sub-task
parent: E00-EN01
sprint: 0
priority: Highest
status: Done
dependsOn: []
```

##### E00-EN01-T02 · Second
```yaml
key: E00-EN01-T02
type: Sub-task
parent: E00-EN01
sprint: 0
priority: High
status: Backlog # preserve this comment
dependsOn: [E00-EN01-T01]
```
"#;

    #[test]
    fn promotion_preserves_other_bytes_and_makes_task_selectable() {
        let source = SAMPLE.replace('\n', "\r\n");
        let (entries, errors) = parse(&source);
        assert!(errors.is_empty());
        assert!(validate(&entries).is_empty());
        let (updated, keys) = promote(&source, &entries);
        assert_eq!(keys, ["E00-EN01", "E00-EN01-T02"]);
        assert_eq!(updated, source.replace("status: Backlog", "status: Ready"));
        let (entries, _) = parse(&updated);
        assert_eq!(next(&entries).unwrap().item.key, "E00-EN01-T02");
    }

    #[test]
    fn validation_reports_dependency_cycle() {
        let source = SAMPLE.replace("dependsOn: []", "dependsOn: [E00-EN01-T02]");
        let (entries, _) = parse(&source);
        assert!(validate(&entries).iter().any(|error| {
            error.contains("dependency cycle: E00-EN01-T01 -> E00-EN01-T02 -> E00-EN01-T01")
        }));
    }
}
