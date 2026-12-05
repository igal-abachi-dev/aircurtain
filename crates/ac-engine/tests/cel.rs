//! E10-EN02-T01: the CEL wrapper compiles, evaluates with a deadline and fails closed.

use std::time::{Duration, Instant};

use ac_engine::policy::cel::{Activation, ActivationInput, CelError, CelProgram, DEFAULT_DEADLINE};
use indexmap::IndexMap;
use serde_json::json;

fn activation(args: serde_json::Value) -> Activation {
    let ctx: IndexMap<String, String> = [("tenant".to_owned(), "acme".to_owned())].into();
    Activation::new(
        ActivationInput {
            server: "postgres",
            tool: json!({"name": "query"}),
            args,
            client: json!({"name": "claude-code"}),
            era: "legacy",
            env_allow: &[],
            ctx: &ctx,
        },
        &|_| None,
    )
}

#[test]
fn cel_compiles_and_evaluates_bool() {
    let act = activation(json!({"sql": "SELECT 1", "limit": 100}));
    for (expr, expected) in [
        (r#"tool.name == "query" && args.limit <= 1000"#, true),
        ("args.limit > 1000", false),
        (r#"server.name == "postgres" && era == "legacy""#, true),
        (r#"ctx.tenant == "acme""#, true),
        (r#"client.name.startsWith("claude")"#, true),
        ("has(args.missing)", false),
        (r#"args.sql.matches("(?i)^select")"#, true),
        (r#"glob(tool.name, "q*")"#, true),
    ] {
        let program = CelProgram::compile("r", expr).unwrap_or_else(|e| panic!("{expr}: {e}"));
        assert_eq!(program.id(), "r");
        assert_eq!(
            program.evaluate(&act, DEFAULT_DEADLINE),
            Ok(expected),
            "{expr}"
        );
    }
    // An evaluation error (missing key) is an error, not false.
    let program = CelProgram::compile("r", "args.missing <= 100").unwrap();
    assert!(matches!(
        program.evaluate(&act, DEFAULT_DEADLINE),
        Err(CelError::Eval(_))
    ));
    assert!(matches!(
        CelProgram::compile("r", "args.limit <="),
        Err(CelError::Parse(_))
    ));
}

#[test]
fn cel_malformed_expressions_never_panic() {
    let act = activation(json!({"limit": 5, "s": "x", "l": [1, 2, 3]}));
    let atoms = [
        "args",
        ".",
        "limit",
        "(",
        ")",
        "[",
        "]",
        "{",
        "}",
        "&&",
        "||",
        "!",
        "==",
        "<=",
        "+",
        "-",
        "*",
        "/",
        "%",
        "?",
        ":",
        "\"",
        "'",
        "1",
        "0",
        "-9223372036854775808",
        "1e999",
        "glob(",
        "path_within(",
        "url_host(",
        "json_size(",
        "sql_read_only(",
        "has(",
        ",",
        "size(",
        ".all(x,",
        ".map(x,",
        "\\",
        "\u{202e}",
        "\u{e0041}",
        "b\"",
        "r\"",
        "null",
        "true",
        "int(",
        "uint(",
        "double(",
        "string(",
        "matches(",
        "[[[[",
        "))))",
        "9999999999999999999999",
        "args.l[5]",
        "args.l[-1]",
        "1/0",
        "1%0",
        "dyn(",
        "type(",
    ];
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut compiled = 0;
    for case in 0..1_000 {
        let len = 1 + (next() % 12) as usize;
        let mut expr = String::new();
        for _ in 0..len {
            let pick = atoms[(next() % atoms.len() as u64) as usize];
            expr.push_str(pick);
            if next() % 2 == 0 {
                expr.push(' ');
            }
        }
        if case % 97 == 0 {
            expr = "(".repeat(500 + case) + "1" + &")".repeat(500 + case);
        }
        // Neither call may panic; any result is acceptable.
        if let Ok(program) = CelProgram::compile("fuzz", &expr) {
            compiled += 1;
            let _ = program.evaluate(&act, DEFAULT_DEADLINE);
        }
    }
    assert!(
        compiled > 0,
        "the corpus should contain some valid expressions"
    );
    // Oversized expressions are refused before parsing.
    let huge = "1 == 1 && ".repeat(5_000) + "true";
    assert!(matches!(
        CelProgram::compile("big", &huge),
        Err(CelError::Parse(_))
    ));
    // Deep nesting either fails to compile or evaluates within a 1 MiB stack (debug).
    let nested =
        |open: &str, mid: &str, close: &str, n: usize| open.repeat(n) + mid + &close.repeat(n);
    let mut shapes = Vec::new();
    for n in [4, 8, 15, 16, 17, 64, 400] {
        shapes.push(nested("(", "1 == 1", ")", n));
        shapes.push(nested("[", "1", "]", n) + " == []");
        shapes.push(nested("size(", "args", ")", n) + " > 0");
        shapes.push("1 + ".repeat(n) + "1 == 2");
        shapes.push("args".to_owned() + &".l".repeat(n) + " == 1");
        shapes.push(nested("[1].exists(x, ", "true", ")", n.min(6)));
        shapes.push(
            "[1].all(a, [1].map(b, [1].filter(c, [1].exists(d, ".to_owned()
                + &nested("size(", "args", ")", n)
                + " > 0)).size() > 0).size() > 0)",
        );
    }
    let five_deep = nested("[1].exists(x, ", "true", ")", 5);
    assert!(matches!(
        CelProgram::compile("deep", &five_deep),
        Err(CelError::Parse(_))
    ));
    let in_string = r#""[1].exists(x, [1].exists(y, [1].exists(z, [1].exists(w, [1].exists(v, true)))))" != """#;
    assert!(CelProgram::compile("quoted", in_string).is_ok());
    let handle = std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(move || {
            let act = Activation::from_vars([("args".to_owned(), json!({"l": 1}))]);
            for expr in shapes {
                if let Ok(program) = CelProgram::compile("shape", &expr) {
                    let _ = program.evaluate(&act, DEFAULT_DEADLINE);
                }
            }
        })
        .unwrap();
    handle.join().unwrap();
}

#[test]
fn cel_timeout_fails_closed() {
    let rows: Vec<i64> = vec![1; 200_000];
    let act = Activation::from_vars([("rows".to_owned(), json!(rows))]);
    let program =
        CelProgram::compile("slow", "rows.all(r, rows.exists(q, q == r + 1)) || true").unwrap();
    let start = Instant::now();
    let result = program.evaluate(&act, Duration::from_millis(2));
    assert!(matches!(result, Err(CelError::Timeout(_))), "{result:?}");
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
    // With a generous deadline the same small rule succeeds.
    let small = Activation::from_vars([("rows".to_owned(), json!([1, 2]))]);
    let quick = CelProgram::compile("ok", "rows.all(r, r > 0)").unwrap();
    assert_eq!(quick.evaluate(&small, Duration::from_millis(500)), Ok(true));
}

#[test]
fn cel_non_bool_result_is_error() {
    let act = activation(json!({"limit": 5}));
    for expr in ["args.limit", r#""yes""#, "[true]", "{}", "null", "1.5"] {
        let program = CelProgram::compile("r", expr).unwrap();
        assert!(
            matches!(
                program.evaluate(&act, DEFAULT_DEADLINE),
                Err(CelError::NotBool(_))
            ),
            "{expr}"
        );
    }
}

#[test]
fn env_only_exposes_allowlisted_vars() {
    let ctx = IndexMap::new();
    let allow = vec!["TENANT_ID".to_owned(), "UNSET".to_owned()];
    let act = Activation::new(
        ActivationInput {
            server: "s",
            tool: json!({"name": "t"}),
            args: json!({}),
            client: serde_json::Value::Null,
            era: "modern",
            env_allow: &allow,
            ctx: &ctx,
        },
        &|name| match name {
            "TENANT_ID" => Some("acme".to_owned()),
            "SECRET_TOKEN" => Some("hunter2".to_owned()),
            _ => None,
        },
    );
    let eval = |expr: &str| {
        CelProgram::compile("r", expr)
            .unwrap()
            .evaluate(&act, DEFAULT_DEADLINE)
    };
    assert_eq!(eval(r#"env.TENANT_ID == "acme""#), Ok(true));
    assert_eq!(eval("has(env.SECRET_TOKEN)"), Ok(false));
    assert_eq!(eval("has(env.UNSET)"), Ok(false));
    assert!(eval(r#"env.SECRET_TOKEN == "hunter2""#).is_err());
    assert_eq!(eval("size(env) == 1"), Ok(true));
    assert_eq!(act.get("env"), Some(&json!({"TENANT_ID": "acme"})));
}
