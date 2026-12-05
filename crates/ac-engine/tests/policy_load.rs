//! E10-EN01-T02: the `mcp-policy.yaml` model and loader.

use ac_engine::policy::{
    doc::{AllowDeny, DenyStyleDoc, DocMode, OnOverride, SamplingRule, UrlRule},
    load_str,
};

const PLAN: &str = include_str!("../testdata/policy/plan_example.yaml");

#[test]
fn loads_plan_example_policy() {
    let doc = load_str(PLAN, "mcp-policy.yaml").unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(doc.version.value, 1);
    assert_eq!(doc.mode, Some(DocMode::Enforce));
    assert_eq!(doc.defaults.deny_style, DenyStyleDoc::ToolError);
    assert_eq!(doc.context["tenant"].value, "${env:TENANT_ID}");
    assert_eq!(doc.env_allow, ["TENANT_ID"]);
    let postgres = &doc.servers["postgres"];
    let query = &postgres.tools["query"].value;
    assert_eq!(query.allow, Some(true));
    assert_eq!(query.tags, ["untrusted_output"]);
    assert_eq!(query.when.len(), 2);
    assert_eq!(query.when[0].id, "read-only-sql");
    assert_eq!(
        query.when[0].rule.value,
        r#"sql_read_only(args.sql, "postgres")"#
    );
    assert!(query.when[0].rule.referenced.line() > 1);
    let tenant = &query.params["tenant_id"];
    assert_eq!(tenant.lock.as_ref().unwrap().value, "${ctx:tenant}");
    assert_eq!(tenant.hide, Some(true));
    assert_eq!(tenant.on_override, Some(OnOverride::Deny));
    assert_eq!(postgres.tools["drop_*"].value.allow, Some(false));
    assert_eq!(postgres.prompts.as_ref().unwrap().allow, ["*"]);
    assert_eq!(
        postgres.resources.as_ref().unwrap().allow_uris,
        ["postgres://*/schema/*"]
    );
    let features = postgres.client_features.as_ref().unwrap();
    assert_eq!(
        features.sampling,
        Some(SamplingRule::Simple(AllowDeny::Deny))
    );
    let elicitation = features.elicitation.as_ref().unwrap();
    assert_eq!(elicitation.form, Some(AllowDeny::Allow));
    assert_eq!(elicitation.url, Some(UrlRule::Simple(AllowDeny::Deny)));
    assert_eq!(
        features.roots.as_ref().unwrap().expose[0].value,
        "${workspace}"
    );
    let fs = &doc.servers["filesystem"];
    let paths = fs.tools["read_text_file"].value.params["path"]
        .allowed_paths
        .as_ref()
        .unwrap();
    assert_eq!(paths[0].value, "${workspace}/**");
    assert_eq!(
        fs.tools["write_file"].value.hold.as_ref().unwrap().timeout,
        "120s"
    );
    assert_eq!(fs.tools["*"].value.allow, Some(true));
    let playwright = &doc.servers["playwright"];
    let sanitizer = playwright.sanitizer.as_ref().unwrap();
    assert_eq!(sanitizer.injection.as_ref().unwrap().block_score, Some(0.9));
    // Spans are not part of the semantic value.
    let reparsed = load_str(&format!("# leading comment\n{PLAN}"), "x").unwrap();
    assert_eq!(reparsed.semantic(), doc.semantic());
    assert_ne!(reparsed, doc, "locations differ");
}

#[test]
fn rejects_unknown_tools_default_with_hint() {
    let text = "version: 1\ndefaults:\n  unknown_tools: allow\nservers: {}\n";
    let error = load_str(text, "p.yaml").unwrap_err();
    let shown = error.to_string();
    assert!(shown.starts_with("p.yaml:3:"), "{shown}");
    assert!(
        shown.contains("`defaults.unknown_tools` is not supported"),
        "{shown}"
    );
    assert!(
        shown.contains(r#"tools: { "*": { allow: true } }"#),
        "{shown}"
    );
}

#[test]
fn reports_line_col_on_type_error() {
    let text = "version: 1\nservers:\n  pg:\n    tools:\n      query:\n        allow: maybe\n";
    let error = load_str(text, "p.yaml").unwrap_err();
    let d = &error.0[0];
    assert_eq!((d.file.as_str(), d.line), ("p.yaml", 6), "{error}");
    assert!(d.column >= 9, "{error}");
    assert!(!d.message.is_empty());
    let shown = error.to_string();
    assert!(shown.starts_with("p.yaml:6:"), "{shown}");
    // A wrong version is located too.
    let error = load_str("version: 2\n", "p.yaml").unwrap_err();
    assert!(error.to_string().starts_with("p.yaml:1:"), "{error}");
    assert!(error.to_string().contains("version 2 is not supported"));
}

#[test]
fn rejects_duplicate_keys() {
    let text = "version: 1\nservers:\n  pg:\n    tools:\n      query: { allow: true }\n      query: { allow: false }\n";
    let error = load_str(text, "p.yaml").unwrap_err();
    assert_eq!(error.0[0].line, 6, "{error}");
    assert!(
        error.to_string().to_lowercase().contains("duplicate"),
        "{error}"
    );
}

#[test]
fn rejects_unknown_fields() {
    for (text, line) in [
        ("version: 1\nallow_everything: true\n", 2),
        ("version: 1\nservers:\n  pg:\n    tols: {}\n", 4),
        (
            "version: 1\nservers:\n  pg:\n    tools:\n      q:\n        params:\n          x: { lok: \"1\" }\n",
            7,
        ),
    ] {
        let error = load_str(text, "p.yaml").unwrap_err();
        assert_eq!(error.0[0].line, line, "{text}: {error}");
        assert!(
            error.to_string().to_lowercase().contains("unknown"),
            "{error}"
        );
    }
}
