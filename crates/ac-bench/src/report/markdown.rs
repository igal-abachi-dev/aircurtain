//! A Markdown summary (`$GITHUB_STEP_SUMMARY`): the pass@k / pass^k table, regressions
//! against the baseline, gates, and the top failures.

use std::io::{self, Write};

use super::{Reporter, RunReport, TrialReport, millis, ratio};

/// Writes Markdown.
#[derive(Clone, Copy, Debug, Default)]
pub struct MarkdownReporter;

/// Escapes table-breaking characters.
fn cell(text: &str) -> String {
    text.replace('|', "\\|").replace('\n', " ")
}

impl Reporter for MarkdownReporter {
    fn write(&self, report: &RunReport, out: &mut dyn Write) -> io::Result<()> {
        let k = report.k;
        writeln!(
            out,
            "## aircurtain bench {}: `{}`\n",
            report.kind.as_str(),
            cell(&report.suite)
        )?;
        let verdict = match &report.gates {
            Some(g) if g.passed => "✅ gates passed",
            Some(_) => "❌ gates failed",
            None => "no gates",
        };
        writeln!(
            out,
            "Server `{}` · seed {} · n={} · k={k} · suite pass^{k} **{}** · {verdict}\n",
            cell(&report.server),
            report.seed,
            report.n,
            ratio(report.pass_hat_k(k))
        )?;
        writeln!(
            out,
            "| case | passed | pass@1 | pass@k | pass^k | p50 | p95 | p99 |"
        )?;
        writeln!(out, "|---|---:|---:|---:|---:|---:|---:|---:|")?;
        for case in &report.cases {
            let latency = &case.score.latency;
            writeln!(
                out,
                "| {} | {}/{} | {} | {} | {} | {} | {} | {} |",
                cell(&case.id),
                case.score.c,
                case.score.n,
                ratio(case.score.pass_at_1),
                ratio(case.pass_at_k()),
                ratio(case.pass_hat_k()),
                millis(latency.p50),
                millis(latency.p95),
                millis(latency.p99),
            )?;
        }
        if !report.baseline.is_empty() {
            writeln!(out, "\n### Against the baseline\n")?;
            writeln!(out, "| case | pass^k | p95 | |")?;
            writeln!(out, "|---|---|---|---|")?;
            for delta in &report.baseline {
                writeln!(
                    out,
                    "| {} | {} → {} | {} → {} | {} |",
                    cell(&delta.case),
                    delta.base_pass_hat_k.map_or_else(|| "-".to_owned(), ratio),
                    delta.new_pass_hat_k.map_or_else(|| "-".to_owned(), ratio),
                    millis(delta.base_p95_ms),
                    millis(delta.new_p95_ms),
                    if delta.regressed {
                        "⚠️ regression"
                    } else {
                        ""
                    }
                )?;
            }
        }
        if let Some(gates) = &report.gates
            && !gates.violations.is_empty()
        {
            writeln!(out, "\n### Gate failures\n")?;
            for violation in &gates.violations {
                writeln!(out, "- {}", cell(&violation.message))?;
            }
        }
        let failures: Vec<(&str, &TrialReport)> = report
            .cases
            .iter()
            .flat_map(|c| {
                c.trials
                    .iter()
                    .filter(|t| !t.passed)
                    .map(move |t| (c.id.as_str(), t))
            })
            .take(10)
            .collect();
        if !failures.is_empty() {
            writeln!(out, "\n### Top failures\n")?;
            for (case, trial) in failures {
                let faults = if trial.faults.is_empty() {
                    String::new()
                } else {
                    format!(" _(faults: {})_", cell(&trial.faults.join(", ")))
                };
                writeln!(
                    out,
                    "- `{}` attempt {}: {}{faults}",
                    cell(case),
                    trial.attempt,
                    cell(&trial.reasons.join("; "))
                )?;
            }
        }
        Ok(())
    }
}
