//! `cargo xtask threat-check` (E13-EN01-T03, plan §10): every row of the
//! `docs/threat-model.md` checklist that isn't out of scope names at least one test, and
//! every name exists.
//!
//! In the `Test(s)` column, a backticked identifier is a test function (`fn <name>`
//! somewhere under `crates/**/src` or `crates/**/tests`), `prefix_*` matches one or more
//! functions, and `fuzz:<target>` is `fuzz/fuzz_targets/<target>.rs`. Other backticked
//! text (paths, codes) is ignored. A row that still says `TBD` fails.

use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
};

/// One checklist row.
#[derive(Debug, PartialEq, Eq)]
pub struct Row {
    /// The `#` column.
    pub number: String,
    /// The attack.
    pub attack: String,
    /// `Out of scope` in the layer column.
    pub out_of_scope: bool,
    /// The `Test(s)` cell.
    pub tests: String,
}

/// A reference in a `Test(s)` cell.
#[derive(Debug, PartialEq, Eq)]
pub enum Reference {
    /// `fn <name>`.
    Test(String),
    /// Functions starting with this prefix.
    Prefix(String),
    /// A fuzz target.
    Fuzz(String),
}

/// Splits a Markdown table row on `|` outside backticks.
fn cells(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut code = false;
    for c in line
        .trim()
        .trim_start_matches('|')
        .trim_end_matches('|')
        .chars()
    {
        match c {
            '`' => {
                code = !code;
                current.push(c);
            }
            '|' if !code => out.push(std::mem::take(&mut current).trim().to_owned()),
            _ => current.push(c),
        }
    }
    out.push(current.trim().to_owned());
    out
}

/// The checklist rows: the table whose header has a `Test(s)` column.
pub fn rows(markdown: &str) -> Vec<Row> {
    let mut out = Vec::new();
    let mut columns: Option<(usize, usize, usize)> = None;
    for line in markdown.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('|') {
            columns = None;
            continue;
        }
        let cells = cells(trimmed);
        if cells
            .iter()
            .all(|c| c.chars().all(|ch| matches!(ch, '-' | ':')))
        {
            continue;
        }
        let Some((attack, layer, tests)) = columns else {
            let find = |name: &str| cells.iter().position(|c| c == name);
            if let (Some(tests), Some(attack), Some(layer)) =
                (find("Test(s)"), find("Attack"), find("Layer"))
            {
                columns = Some((attack, layer, tests));
            }
            continue;
        };
        let get = |i: usize| cells.get(i).cloned().unwrap_or_default();
        out.push(Row {
            number: get(0),
            attack: get(attack),
            out_of_scope: get(layer).eq_ignore_ascii_case("out of scope"),
            tests: get(tests),
        });
    }
    out
}

fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The references in a `Test(s)` cell.
pub fn references(cell: &str) -> Vec<Reference> {
    cell.split('`')
        .skip(1)
        .step_by(2)
        .filter_map(|token| {
            if let Some(target) = token.strip_prefix("fuzz:") {
                return is_ident(target).then(|| Reference::Fuzz(target.to_owned()));
            }
            if let Some(prefix) = token.strip_suffix('*') {
                return is_ident(prefix).then(|| Reference::Prefix(prefix.to_owned()));
            }
            is_ident(token).then(|| Reference::Test(token.to_owned()))
        })
        .collect()
}

/// Every `fn <name>` in Rust files under `dir`.
fn collect_fns(dir: &Path, names: &mut BTreeSet<String>) -> io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect_fns(&path, names)?;
        } else if path.extension().is_some_and(|e| e == "rs") {
            let text = std::fs::read_to_string(&path)?;
            for (at, _) in text.match_indices("fn ") {
                let before = text.get(..at).and_then(|t| t.chars().next_back());
                if before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
                    continue;
                }
                let rest = text.get(at + 3..).unwrap_or_default();
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    names.insert(name);
                }
            }
        }
    }
    Ok(())
}

/// What's wrong with each failing row (empty when all pass).
pub fn problems(rows: &[Row], fns: &BTreeSet<String>, fuzz_dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for row in rows.iter().filter(|r| !r.out_of_scope) {
        let label = format!("row {} ({})", row.number, row.attack);
        let refs = references(&row.tests);
        let mut missing = Vec::new();
        for reference in &refs {
            let found = match reference {
                Reference::Test(name) => fns.contains(name),
                Reference::Prefix(prefix) => fns.iter().any(|f| f.starts_with(prefix.as_str())),
                Reference::Fuzz(target) => fuzz_dir.join(format!("{target}.rs")).is_file(),
            };
            if !found {
                missing.push(match reference {
                    Reference::Test(name) => format!("no fn {name}"),
                    Reference::Prefix(prefix) => format!("no fn {prefix}*"),
                    Reference::Fuzz(target) => format!("no fuzz target {target}"),
                });
            }
        }
        if refs.is_empty() {
            out.push(format!("{label}: no test named"));
        }
        if !missing.is_empty() {
            out.push(format!("{label}: {}", missing.join(", ")));
        }
        if row.tests.contains("TBD") {
            out.push(format!("{label}: still has a TBD"));
        }
    }
    out
}

/// Runs the check from the repository root; exit 1 lists the failing rows.
pub fn run(root: &Path) -> io::Result<u8> {
    let doc = root.join("docs").join("threat-model.md");
    let rows = rows(&std::fs::read_to_string(&doc)?);
    if rows.is_empty() {
        eprintln!("threat-check: no checklist table in {}", doc.display());
        return Ok(1);
    }
    let mut fns = BTreeSet::new();
    let crates: PathBuf = root.join("crates");
    collect_fns(&crates, &mut fns)?;
    let problems = problems(&rows, &fns, &root.join("fuzz").join("fuzz_targets"));
    let in_scope = rows.iter().filter(|r| !r.out_of_scope).count();
    if problems.is_empty() {
        eprintln!(
            "threat-check: {in_scope} in-scope rows covered ({} out of scope)",
            rows.len() - in_scope
        );
        return Ok(0);
    }
    for problem in &problems {
        eprintln!("threat-check: {problem}");
    }
    eprintln!(
        "threat-check: {} of {in_scope} in-scope rows fail",
        problems.len()
    );
    Ok(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = "\
| # | Attack | Layer | Mitigation | Test(s) |
|---|---|---|---|---|
| 1 | Rug-pull | Floor | pin `a|b` | `lock_ok`, `fuzz:strict_json` (`crates/x.rs`) |
| 2 | Shadow | Lint | x | `redacts_*`; `-32700` |
| 3 | Missing | Floor | x | `nope`; more TBD (E1) |
| 4 | Machine | Out of scope | x | — |
| 5 | Empty | Floor | x | — |

Not a table.
";

    #[test]
    fn parses_rows_and_references() {
        let rows = rows(DOC);
        assert_eq!(rows.len(), 5);
        assert!(rows[3].out_of_scope);
        assert_eq!(
            references(&rows[0].tests),
            [
                Reference::Test("lock_ok".into()),
                Reference::Fuzz("strict_json".into())
            ]
        );
        assert_eq!(
            references(&rows[1].tests),
            [Reference::Prefix("redacts_".into())]
        );
    }

    #[test]
    fn reports_missing_tbd_and_empty_rows() {
        let fns: BTreeSet<String> = ["lock_ok", "redacts_secret"]
            .into_iter()
            .map(String::from)
            .collect();
        let problems = problems(&rows(DOC), &fns, Path::new("no-such-dir"));
        assert_eq!(
            problems,
            [
                "row 1 (Rug-pull): no fuzz target strict_json",
                "row 3 (Missing): no fn nope",
                "row 3 (Missing): still has a TBD",
                "row 5 (Empty): no test named",
            ]
        );
    }
}
