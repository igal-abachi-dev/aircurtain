use serde::Deserialize;
use serde_saphyr::Spanned;
use std::collections::BTreeMap;

const POLICY: &str = include_str!("../policy.yaml");

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct Policy {
    version: u16,
    mode: String,
    defaults: Defaults,
    context: BTreeMap<String, String>,
    env_allow: Vec<String>,
    servers: BTreeMap<String, Server>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct Defaults {
    deny_style: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct Server {
    tools: BTreeMap<String, Spanned<Tool>>,
    prompts: Option<Prompts>,
    resources: Option<Resources>,
    client_features: Option<ClientFeatures>,
    sanitizer: Option<Sanitizer>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct Tool {
    allow: Option<bool>,
    tags: Option<Vec<String>>,
    when: Option<Vec<Rule>>,
    params: Option<Spanned<BTreeMap<String, Param>>>,
    hold: Option<Hold>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct Rule {
    id: String,
    rule: String,
    message: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct Param {
    lock: Option<String>,
    hide: Option<bool>,
    on_override: Option<String>,
    allowed_paths: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct Hold {
    timeout: String,
    on_timeout: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct Prompts {
    allow: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct Resources {
    allow_uris: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct ClientFeatures {
    sampling: String,
    elicitation: Elicitation,
    roots: Roots,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct Elicitation {
    form: String,
    url: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct Roots {
    expose: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct Sanitizer {
    injection: Injection,
    exfil_links: String,
    pii: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct Injection {
    action: String,
    block_score: f64,
}

fn line_offset(text: &str, line: usize) -> usize {
    text.split_inclusive('\n')
        .take(line - 1)
        .map(str::len)
        .sum()
}

fn edit(text: &str) -> String {
    let policy: Policy = serde_saphyr::from_str(text).unwrap();
    let tools = &policy.servers["postgres"].tools;
    let params = tools["query"].value.params.as_ref().unwrap();
    let line = params.referenced.line() as usize;
    let params_start = line_offset(text, line);
    let tail = &text[params_start..];
    let first = tail.lines().next().unwrap();
    let indent = &first[..first.len() - first.trim_start().len()];
    let line_end = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let drop_tool_line = tools["drop_*"].referenced.line() as usize;
    let drop_tool_start = line_offset(text, drop_tool_line);
    let tool_line = text[drop_tool_start..].lines().next().unwrap();
    let tool_indent = &tool_line[..tool_line.len() - tool_line.trim_start().len()];

    let mut edited = text.to_owned();
    edited.insert_str(
        drop_tool_start,
        &format!("{tool_indent}count_rows:{line_end}{tool_indent}  allow: true{line_end}"),
    );
    edited.insert_str(
        params_start,
        &format!("{indent}tenant_id: {{ lock: \"x\", hide: true }}{line_end}"),
    );
    edited
}

fn main() {
    let original: Policy = serde_saphyr::from_str(POLICY).unwrap();
    let params = original.servers["postgres"].tools["query"]
        .value
        .params
        .as_ref()
        .unwrap();
    println!(
        "servers.postgres.tools.query.params at {}:{}",
        params.referenced.line(),
        params.referenced.column()
    );

    for (name, malformed) in [
        (
            "duplicate",
            POLICY.replacen("version: 1", "version: 1\nversion: 1", 1),
        ),
        (
            "wrong type",
            POLICY.replacen("version: 1", "version: [one]", 1),
        ),
        (
            "unknown field",
            POLICY.replacen("version: 1", "version: 1\nunknown: true", 1),
        ),
    ] {
        let error = serde_saphyr::from_str::<Policy>(&malformed).unwrap_err();
        let location = error.location().unwrap();
        println!(
            "{name} at {}:{}: {error}",
            location.line(),
            location.column()
        );
    }

    // Start the patch demo with an existing block and a comment to preserve.
    let before = POLICY
        .lines()
        .map(|line| {
            if line.trim_start().starts_with("tenant_id:") {
                "          region: { lock: \"west\", hide: false } # preserve the region setting"
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    let after = edit(&before);
    let policy: Policy = serde_saphyr::from_str(&after).unwrap();
    let tools = &policy.servers["postgres"].tools;
    let params = &tools["query"].value.params.as_ref().unwrap().value;
    assert_eq!(params["tenant_id"].lock.as_deref(), Some("x"));
    assert_eq!(params["tenant_id"].hide, Some(true));
    assert_eq!(tools["count_rows"].value.allow, Some(true));
    assert_eq!(
        after
            .lines()
            .filter(|line| line.contains('#'))
            .collect::<Vec<_>>(),
        before
            .lines()
            .filter(|line| line.contains('#'))
            .collect::<Vec<_>>()
    );
    let added: Vec<_> = after
        .lines()
        .filter(|line| !before.lines().any(|old| old == *line))
        .collect();
    println!("Added lines:\n{}", added.join("\n"));
}
