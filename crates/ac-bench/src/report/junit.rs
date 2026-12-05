//! JUnit XML: `<testsuites>` → one `<testsuite>` per run → one `<testcase>` per case.
//! A case with a failing trial gets a `<failure>` carrying pass^k and the failed attempts.

use std::io::{self, Write};

use quick_xml::{
    Writer,
    events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event},
};

use super::{Reporter, RunReport, ratio};

/// Writes JUnit XML.
#[derive(Clone, Copy, Debug, Default)]
pub struct JunitReporter;

impl Reporter for JunitReporter {
    fn write(&self, report: &RunReport, out: &mut dyn Write) -> io::Result<()> {
        let mut writer = Writer::new_with_indent(Vec::new(), b' ', 2);
        writer.write_event(Event::Decl(BytesDecl::new("1.0", Some("UTF-8"), None)))?;
        let tests = report.cases.len().to_string();
        let failures = report
            .cases
            .iter()
            .filter(|c| !c.passed())
            .count()
            .to_string();
        let mut root = BytesStart::new("testsuites");
        root.push_attribute(("name", "aircurtain"));
        root.push_attribute(("tests", tests.as_str()));
        root.push_attribute(("failures", failures.as_str()));
        writer.write_event(Event::Start(root))?;
        let name = format!("bench {}: {}", report.kind.as_str(), report.suite);
        let mut suite = BytesStart::new("testsuite");
        suite.push_attribute(("name", name.as_str()));
        suite.push_attribute(("tests", tests.as_str()));
        suite.push_attribute(("failures", failures.as_str()));
        suite.push_attribute(("errors", "0"));
        writer.write_event(Event::Start(suite))?;
        let classname = format!("{}.{}", report.server, report.kind.as_str());
        for case in &report.cases {
            let mut element = BytesStart::new("testcase");
            element.push_attribute(("classname", classname.as_str()));
            element.push_attribute(("name", case.id.as_str()));
            let time = case
                .score
                .latency
                .p50
                .map(|ms| format!("{:.3}", ms / 1000.0));
            if let Some(time) = &time {
                element.push_attribute(("time", time.as_str()));
            }
            if case.passed() {
                writer.write_event(Event::Empty(element))?;
                continue;
            }
            writer.write_event(Event::Start(element))?;
            let message = format!(
                "pass^{k}={} pass@{k}={} ({}/{} trials passed)",
                ratio(case.pass_hat_k()),
                ratio(case.pass_at_k()),
                case.score.c,
                case.score.n,
                k = case.k
            );
            let mut failure = BytesStart::new("failure");
            failure.push_attribute(("message", message.as_str()));
            failure.push_attribute(("type", "pass_hat_k"));
            writer.write_event(Event::Start(failure))?;
            let body: Vec<String> = case
                .trials
                .iter()
                .filter(|t| !t.passed)
                .map(|t| {
                    let faults = if t.faults.is_empty() {
                        String::new()
                    } else {
                        format!(" [faults: {}]", t.faults.join(", "))
                    };
                    format!(
                        "attempt {} ({}): {}{faults}",
                        t.attempt,
                        t.outcome,
                        t.reasons.join("; ")
                    )
                })
                .collect();
            writer.write_event(Event::Text(BytesText::new(&body.join("\n"))))?;
            writer.write_event(Event::End(BytesEnd::new("failure")))?;
            writer.write_event(Event::End(BytesEnd::new("testcase")))?;
        }
        writer.write_event(Event::End(BytesEnd::new("testsuite")))?;
        writer.write_event(Event::End(BytesEnd::new("testsuites")))?;
        out.write_all(&writer.into_inner())?;
        out.write_all(b"\n")
    }
}
