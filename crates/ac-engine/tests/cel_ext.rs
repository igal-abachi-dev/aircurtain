//! E10-EN02-T02: the CEL extension functions, at least three cases each including bad input.

use ac_engine::policy::cel::{Activation, CelError, CelProgram, DEFAULT_DEADLINE};
use serde_json::json;

#[derive(Debug)]
enum Want {
    Is(bool),
    Error,
}

#[test]
fn cel_ext_table() {
    let root = if cfg!(windows) { "C:/work" } else { "/work" };
    let inside = format!("{root}/src/main.rs");
    let outside = format!("{root}/../etc/passwd");
    let act = Activation::from_vars([
        ("root".to_owned(), json!(root)),
        ("inside".to_owned(), json!(inside)),
        ("outside".to_owned(), json!(outside)),
        ("big".to_owned(), json!({"rows": vec![0; 100]})),
    ]);
    let cases: &[(&str, Want)] = &[
        // glob
        (r#"glob("query", "q*")"#, Want::Is(true)),
        (r#"glob("drop_table", "drop_*")"#, Want::Is(true)),
        (r#"glob("select", "drop_*")"#, Want::Is(false)),
        (r#"glob("x", "[")"#, Want::Error),
        (r#"glob(1, "x")"#, Want::Error),
        // path_within
        ("path_within(inside, [root])", Want::Is(true)),
        ("path_within(outside, [root])", Want::Is(false)),
        (
            r#"path_within("relative/../../x", [root])"#,
            Want::Is(false),
        ),
        ("path_within(inside, [1])", Want::Error),
        ("path_within(inside, root)", Want::Error),
        // url_host
        (
            r#"url_host("https://Example.COM:8443/a?b") == "example.com""#,
            Want::Is(true),
        ),
        (r#"url_host("http://[::1]/") == "[::1]""#, Want::Is(true)),
        (r#"url_host("not a url") == """#, Want::Is(true)),
        ("url_host(42)", Want::Error),
        // is_public_host
        (r#"is_public_host("example.com")"#, Want::Is(true)),
        (r#"is_public_host("169.254.169.254")"#, Want::Is(false)),
        (r#"is_public_host("localhost")"#, Want::Is(false)),
        (
            r#"is_public_host(url_host("http://10.0.0.1/"))"#,
            Want::Is(false),
        ),
        ("is_public_host(1)", Want::Error),
        // json_size
        (r#"json_size({"a": 1}) == 7"#, Want::Is(true)),
        ("json_size(big) > 200", Want::Is(true)),
        (r#"json_size("") == 2"#, Want::Is(true)),
        ("json_size(big) < 10", Want::Is(false)),
        // sql_read_only
        (r#"sql_read_only("SELECT 1", "postgres")"#, Want::Is(true)),
        (
            r#"sql_read_only("DELETE FROM t", "postgres")"#,
            Want::Is(false),
        ),
        (r#"sql_read_only("SELECT 1", "oracle")"#, Want::Error),
    ];
    for (expr, want) in cases {
        let program = CelProgram::compile("ext", expr).unwrap_or_else(|e| panic!("{expr}: {e}"));
        let got = program.evaluate(&act, DEFAULT_DEADLINE);
        match want {
            Want::Is(value) => assert_eq!(got, Ok(*value), "{expr}"),
            Want::Error => assert!(
                matches!(got, Err(CelError::Eval(_))),
                "{expr}: expected an error, got {got:?}"
            ),
        }
    }
}
