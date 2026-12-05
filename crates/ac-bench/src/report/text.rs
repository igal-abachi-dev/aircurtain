//! Human text: one line per case, lint findings grouped by server.

use std::io::{self, Write};

use super::{Reporter, RunReport, millis, ratio};
use crate::lint::{LintReport, Severity};

/// Writes a short human summary.
#[derive(Clone, Copy, Debug, Default)]
pub struct TextReporter {
    /// ANSI colours (a terminal only).
    pub color: bool,
}

impl TextReporter {
    fn paint(&self, code: &str, text: &str) -> String {
        if self.color {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_owned()
        }
    }

    /// Lint findings grouped by server, then the token totals and counts.
    pub fn write_lint(&self, report: &LintReport, out: &mut dyn Write) -> io::Result<()> {
        let mut servers: Vec<&str> = report
            .findings
            .iter()
            .map(|f| LintReport::server_of(&f.location))
            .collect();
        servers.sort_unstable();
        servers.dedup();
        for server in servers {
            writeln!(out, "{server}")?;
            for finding in report
                .findings
                .iter()
                .filter(|f| LintReport::server_of(&f.location) == server)
            {
                let level = match finding.severity {
                    Severity::Error => self.paint("31", "error"),
                    Severity::Warn => self.paint("33", "warn"),
                    Severity::Info => self.paint("36", "info"),
                };
                writeln!(
                    out,
                    "  {level}[{}] {}: {}",
                    finding.rule, finding.location, finding.message
                )?;
            }
        }
        for (server, tokens) in &report.tool_tokens {
            writeln!(out, "{server}: tools/list is about {tokens} tokens")?;
        }
        writeln!(
            out,
            "{} errors, {} warnings, {} notes",
            report.count(Severity::Error),
            report.count(Severity::Warn),
            report.count(Severity::Info)
        )
    }
}

impl Reporter for TextReporter {
    fn write(&self, report: &RunReport, out: &mut dyn Write) -> io::Result<()> {
        writeln!(
            out,
            "bench {} · {} · server {} · seed {} · n={} k={}",
            report.kind.as_str(),
            report.suite,
            report.server,
            report.seed,
            report.n,
            report.k
        )?;
        for case in &report.cases {
            let mark = if case.passed() {
                self.paint("32", "PASS")
            } else {
                self.paint("31", "FAIL")
            };
            writeln!(
                out,
                "  {mark} {:<24} {}/{}  pass@{k}={}  pass^{k}={}  p95={}",
                case.id,
                case.score.c,
                case.score.n,
                ratio(case.pass_at_k()),
                ratio(case.pass_hat_k()),
                millis(case.score.latency.p95),
                k = case.k,
            )?;
            for trial in case.trials.iter().filter(|t| !t.passed).take(3) {
                let faults = if trial.faults.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", trial.faults.join(", "))
                };
                writeln!(
                    out,
                    "       attempt {}: {}{faults}",
                    trial.attempt,
                    trial.reasons.join("; ")
                )?;
            }
        }
        writeln!(
            out,
            "suite: pass@1={}  pass^{k}={}  p95={}",
            ratio(report.summary.pass_at_1),
            ratio(report.pass_hat_k(report.k)),
            millis(report.summary.latency.p95),
            k = report.k
        )?;
        for delta in report.baseline.iter().filter(|d| d.regressed) {
            writeln!(out, "  regression: {}", delta.describe())?;
        }
        if let Some(lint) = &report.lint {
            self.write_lint(lint, out)?;
        }
        if let Some(gates) = &report.gates {
            if gates.passed {
                writeln!(out, "gates: {}", self.paint("32", "passed"))?;
            } else {
                for violation in &gates.violations {
                    writeln!(out, "gate failed: {}", violation.message)?;
                }
            }
        }
        Ok(())
    }
}
