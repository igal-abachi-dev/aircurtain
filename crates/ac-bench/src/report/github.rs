//! GitHub Actions workflow commands: `::error file=bench.yaml,line=N::<msg>` per failing
//! case, regression and gate violation. The CLI writes them only under GitHub Actions.

use std::io::{self, Write};

use super::{Reporter, RunReport, ratio};

/// Writes `::error` lines.
#[derive(Clone, Debug, Default)]
pub struct GithubReporter {
    /// The suite file the annotations point at.
    pub file: String,
}

/// Escapes a workflow-command message (`%`, CR, LF).
pub fn escape_data(text: &str) -> String {
    text.replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

/// Escapes a workflow-command property (`:` and `,` too).
pub fn escape_property(text: &str) -> String {
    escape_data(text).replace(':', "%3A").replace(',', "%2C")
}

impl GithubReporter {
    fn line(&self, out: &mut dyn Write, line: Option<u64>, message: &str) -> io::Result<()> {
        let file = escape_property(&self.file.replace('\\', "/"));
        match line {
            Some(line) => writeln!(
                out,
                "::error file={file},line={line}::{}",
                escape_data(message)
            ),
            None => writeln!(out, "::error file={file}::{}", escape_data(message)),
        }
    }
}

impl Reporter for GithubReporter {
    fn write(&self, report: &RunReport, out: &mut dyn Write) -> io::Result<()> {
        for case in report.cases.iter().filter(|c| !c.passed()) {
            let reason = case
                .trials
                .iter()
                .find(|t| !t.passed)
                .map(|t| t.reasons.join("; "))
                .unwrap_or_default();
            self.line(
                out,
                case.line,
                &format!(
                    "case {}: {}/{} trials passed, pass^{k}={}. {reason}",
                    case.id,
                    case.score.c,
                    case.score.n,
                    ratio(case.pass_hat_k()),
                    k = case.k
                ),
            )?;
        }
        for delta in report.baseline.iter().filter(|d| d.regressed) {
            let line = report
                .cases
                .iter()
                .find(|c| c.id == delta.case)
                .and_then(|c| c.line);
            self.line(out, line, &format!("regression: {}", delta.describe()))?;
        }
        if let Some(gates) = &report.gates {
            for violation in &gates.violations {
                self.line(out, None, &format!("gate failed: {}", violation.message))?;
            }
        }
        Ok(())
    }
}
