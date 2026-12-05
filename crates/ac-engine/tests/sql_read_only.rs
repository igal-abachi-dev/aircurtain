//! E10-EN02-T03: `sql_read_only` against `testdata/sql_read_only.yaml`.

use ac_engine::policy::sql::sql_read_only;
use serde::Deserialize;

#[derive(Deserialize)]
struct Case {
    sql: String,
    dialect: String,
    expected: bool,
}

#[test]
fn sql_read_only_table() {
    let cases: Vec<Case> =
        serde_saphyr::from_str(include_str!("../testdata/sql_read_only.yaml")).unwrap();
    assert!(cases.len() >= 30, "{} cases", cases.len());
    let mut failures = Vec::new();
    for case in &cases {
        let got = sql_read_only(&case.sql, &case.dialect).unwrap();
        if got != case.expected {
            failures.push(format!("{} [{}]: got {got}", case.sql, case.dialect));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
    assert!(sql_read_only("SELECT 1", "oracle").is_err());
}
