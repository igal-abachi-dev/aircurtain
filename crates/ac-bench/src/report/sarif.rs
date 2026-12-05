//! SARIF 2.1.0 for code scanning: lint findings (rules metadata, logical `mcp://`
//! locations, levels from severity) and, for a bench run, one result per failing case.

use std::io::{self, Write};

use serde_json::{Value, json};

use super::{Reporter, RunReport, ratio};
use crate::lint::{LintReport, Severity};

/// The rule id of a failing bench case.
pub const BENCH_RULE: &str = "AC-B001";

/// Writes SARIF.
#[derive(Clone, Debug, Default)]
pub struct SarifReporter {
    /// The file results point at (code scanning needs a physical location).
    pub artifact: Option<String>,
}

/// One result before it becomes JSON.
struct Finding {
    rule: String,
    level: &'static str,
    message: String,
    location: String,
}

/// `(id, description, default level)`.
type RuleMeta = (String, String, &'static str);

impl SarifReporter {
    fn location(&self, logical: &str) -> Value {
        let mut location = json!({
            "logicalLocations": [{"fullyQualifiedName": logical, "kind": "resource"}]
        });
        if let (Some(artifact), Some(object)) = (&self.artifact, location.as_object_mut()) {
            object.insert(
                "physicalLocation".into(),
                json!({
                    "artifactLocation": {"uri": artifact.replace('\\', "/")},
                    "region": {"startLine": 1}
                }),
            );
        }
        location
    }

    fn log(&self, rules: &[RuleMeta], results: &[Finding]) -> Value {
        let rules_json: Vec<Value> = rules
            .iter()
            .map(|(id, text, level)| {
                json!({
                    "id": id,
                    "shortDescription": {"text": text},
                    "defaultConfiguration": {"level": level},
                })
            })
            .collect();
        let results_json: Vec<Value> = results
            .iter()
            .map(|r| {
                let mut value = json!({
                    "ruleId": r.rule,
                    "level": r.level,
                    "message": {"text": r.message},
                    "locations": [self.location(&r.location)],
                });
                if let (Some(index), Some(object)) = (
                    rules.iter().position(|(id, _, _)| *id == r.rule),
                    value.as_object_mut(),
                ) {
                    object.insert("ruleIndex".into(), json!(index));
                }
                value
            })
            .collect();
        json!({
            "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
            "version": "2.1.0",
            "runs": [{
                "tool": {"driver": {
                    "name": "aircurtain",
                    "version": env!("CARGO_PKG_VERSION"),
                    "rules": rules_json,
                }},
                "results": results_json,
            }],
        })
    }

    fn lint_parts(lint: &LintReport) -> (Vec<RuleMeta>, Vec<Finding>) {
        let mut rules: Vec<RuleMeta> = lint
            .rules
            .iter()
            .map(|(id, text)| (id.clone(), text.clone(), "warning"))
            .collect();
        for finding in &lint.findings {
            if !rules.iter().any(|(id, _, _)| *id == finding.rule) {
                rules.push((finding.rule.clone(), finding.rule.clone(), "warning"));
            }
        }
        let results = lint
            .findings
            .iter()
            .map(|f| Finding {
                rule: f.rule.clone(),
                level: f.severity.sarif_level(),
                message: f.message.clone(),
                location: f.location.clone(),
            })
            .collect();
        (rules, results)
    }

    /// The SARIF log for a lint run.
    pub fn lint_log(&self, lint: &LintReport) -> Value {
        let (rules, results) = Self::lint_parts(lint);
        self.log(&rules, &results)
    }

    /// Writes a lint run.
    pub fn write_lint(&self, lint: &LintReport, out: &mut dyn Write) -> io::Result<()> {
        serde_json::to_writer_pretty(&mut *out, &self.lint_log(lint))?;
        out.write_all(b"\n")
    }

    /// The SARIF log for a bench run (its lint findings too).
    pub fn run_log(&self, report: &RunReport) -> Value {
        let (mut rules, mut results) = report
            .lint
            .as_ref()
            .map(Self::lint_parts)
            .unwrap_or_default();
        rules.push((
            BENCH_RULE.to_owned(),
            "A bench case failed some of its trials (pass^k below 1)".to_owned(),
            Severity::Error.sarif_level(),
        ));
        for case in report.cases.iter().filter(|c| !c.passed()) {
            let tool = case.tool.as_deref().unwrap_or(&case.id);
            results.push(Finding {
                rule: BENCH_RULE.to_owned(),
                level: Severity::Error.sarif_level(),
                message: format!(
                    "case {}: {}/{} trials passed, pass^{k}={}",
                    case.id,
                    case.score.c,
                    case.score.n,
                    ratio(case.pass_hat_k()),
                    k = case.k
                ),
                location: crate::lint::location(
                    &report.server,
                    ac_engine::catalog::ItemKind::Tool,
                    tool,
                    None,
                ),
            });
        }
        self.log(&rules, &results)
    }
}

impl Reporter for SarifReporter {
    fn write(&self, report: &RunReport, out: &mut dyn Write) -> io::Result<()> {
        serde_json::to_writer_pretty(&mut *out, &self.run_log(report))?;
        out.write_all(b"\n")
    }
}
