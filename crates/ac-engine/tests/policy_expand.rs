//! E10-EN01-T03: `${env:}`, `${ctx:}` and `${workspace}` expansion.

use std::path::Path;

use ac_engine::policy::{
    expand::{ExpandEnv, expand},
    load_str,
};
use indexmap::IndexMap;

const TEXT: &str = r#"version: 1
context:
  tenant: ${env:TENANT_ID}
  region: eu
servers:
  db:
    tools:
      query:
        params:
          tenant_id: { lock: "${ctx:tenant}", hide: true }
          where: { lock: "${ctx:region}-${env:SUFFIX}" }
      read:
        params:
          path: { allowed_paths: ["${workspace}/**", "${workspace}/../shared"] }
    client_features:
      roots: { expose: ["${workspace}"] }
"#;

fn env_of(vars: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
    move |name| {
        vars.iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| (*v).to_owned())
    }
}

#[test]
fn expands_env_ctx_workspace() {
    let mut doc = load_str(TEXT, "p.yaml").unwrap();
    let env = env_of(&[("TENANT_ID", "acme"), ("SUFFIX", "1")]);
    let workspace = std::env::temp_dir().join("ws");
    let overrides = IndexMap::new();
    let ctx = expand(
        &mut doc,
        "p.yaml",
        &ExpandEnv {
            workspace: &workspace,
            ctx_overrides: &overrides,
            env: &env,
        },
    )
    .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(ctx["tenant"], "acme");
    let query = &doc.servers["db"].tools["query"].value;
    assert_eq!(
        query.params["tenant_id"].lock.as_ref().unwrap().value,
        "acme"
    );
    assert_eq!(query.params["where"].lock.as_ref().unwrap().value, "eu-1");
    let ws = workspace.to_string_lossy().replace('\\', "/");
    assert!(!ws.contains('\\'));
    let read = &doc.servers["db"].tools["read"].value;
    let paths = read.params["path"].allowed_paths.as_ref().unwrap();
    assert_eq!(paths[0].value, format!("{ws}/**"));
    assert_eq!(paths[1].value, format!("{ws}/../shared"));
    let roots = &doc.servers["db"]
        .client_features
        .as_ref()
        .unwrap()
        .roots
        .as_ref()
        .unwrap();
    assert_eq!(roots.expose[0].value, ws);
    assert!(Path::new(&roots.expose[0].value).is_absolute());
}

#[test]
fn missing_lock_var_is_error() {
    let mut doc = load_str(TEXT, "p.yaml").unwrap();
    let env = env_of(&[("TENANT_ID", "acme")]);
    let overrides = IndexMap::new();
    let error = expand(
        &mut doc,
        "p.yaml",
        &ExpandEnv {
            workspace: Path::new("."),
            ctx_overrides: &overrides,
            env: &env,
        },
    )
    .unwrap_err();
    let shown = error.to_string();
    assert!(shown.starts_with("p.yaml:11:"), "{shown}");
    assert!(shown.contains("${env:SUFFIX} is not set"), "{shown}");
    assert!(
        shown.contains("servers.db.tools.query.params.where.lock"),
        "{shown}"
    );

    // A missing context variable too, and nothing becomes "".
    let mut doc = load_str(TEXT, "p.yaml").unwrap();
    let env = env_of(&[("SUFFIX", "1")]);
    let error = expand(
        &mut doc,
        "p.yaml",
        &ExpandEnv {
            workspace: Path::new("."),
            ctx_overrides: &overrides,
            env: &env,
        },
    )
    .unwrap_err();
    assert!(error.to_string().contains("context.tenant"), "{error}");
    assert!(error.to_string().contains("p.yaml:3:"), "{error}");
    // Unknown forms are errors.
    let mut doc = load_str(
        "version: 1\nservers:\n  s:\n    tools:\n      t:\n        params:\n          p: { lock: \"${home}\" }\n",
        "p.yaml",
    )
    .unwrap();
    let error = expand(
        &mut doc,
        "p.yaml",
        &ExpandEnv {
            workspace: Path::new("."),
            ctx_overrides: &overrides,
            env: &env,
        },
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("unknown variable `${home}`"),
        "{error}"
    );
}

#[test]
fn cli_ctx_overrides_file() {
    let mut doc = load_str(TEXT, "p.yaml").unwrap();
    // TENANT_ID is unset, but --ctx tenant=… replaces the file value, so it isn't needed.
    let env = env_of(&[("SUFFIX", "2")]);
    let mut overrides = IndexMap::new();
    overrides.insert("tenant".to_owned(), "from-cli".to_owned());
    overrides.insert("extra".to_owned(), "x".to_owned());
    let ctx = expand(
        &mut doc,
        "p.yaml",
        &ExpandEnv {
            workspace: Path::new("."),
            ctx_overrides: &overrides,
            env: &env,
        },
    )
    .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(ctx["tenant"], "from-cli");
    assert_eq!(ctx["extra"], "x");
    let query = &doc.servers["db"].tools["query"].value;
    assert_eq!(
        query.params["tenant_id"].lock.as_ref().unwrap().value,
        "from-cli"
    );
}
