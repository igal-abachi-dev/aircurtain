//! `export --session S --format jsonl|har` (plan §14): the stored (redacted) trace.

use std::io::Write;

use ac_store::{FrameQuery, Store, read::MAX_PAGE};
use serde_json::{Value, json};

use crate::{
    cli::{ExportArgs, ExportFormat, GlobalArgs},
    exit::{ExitCode, Outcome},
    logging::say,
    output, paths,
};

fn text(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(bytes).into_owned()))
}

/// Every frame of a session, oldest first, as JSONL objects.
pub fn jsonl(store: &Store, session: &str) -> Result<Vec<Value>, ac_store::StoreError> {
    let mut rows = Vec::new();
    let mut before = None;
    loop {
        let page = store.frames(&FrameQuery {
            session: Some(session.to_owned()),
            before_id: before,
            limit: Some(MAX_PAGE),
            ..FrameQuery::default()
        })?;
        rows.extend(page.items);
        match page.next_before {
            Some(next) => before = Some(next),
            None => break,
        }
    }
    rows.reverse();
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(detail) = store.frame(row.id)? else {
            continue;
        };
        let findings: Vec<Value> = detail
            .findings
            .iter()
            .map(|f| {
                json!({
                    "layer": f.layer, "rule": f.rule, "severity": f.severity,
                    "action": f.action, "message": f.message,
                    "detail": f.detail.as_deref().map(|d| text(d.as_bytes())),
                })
            })
            .collect();
        out.push(json!({
            "id": detail.row.id,
            "ts_us": detail.row.ts_us,
            "dir": detail.row.direction,
            "kind": detail.row.kind,
            "method": detail.row.method,
            "status": detail.row.status,
            "raw": text(&detail.raw),
            "final": detail.final_.as_deref().map(text),
            "findings": findings,
        }));
    }
    Ok(out)
}

/// Runs `export`.
pub fn run(global: &GlobalArgs, args: &ExportArgs) -> Outcome {
    let db = paths::db_path(global.db.as_deref());
    let store = match Store::open(&db) {
        Ok(store) => store,
        Err(error) => {
            say(format!(
                "cannot open the trace database {}: {error}",
                db.display()
            ));
            return ExitCode::UsageOrConfig.into();
        }
    };
    let session = match store.session(&args.session) {
        Ok(Some(session)) => session,
        Ok(None) => {
            say(format!("no session {}", args.session));
            return ExitCode::UsageOrConfig.into();
        }
        Err(error) => {
            say(format!("store query failed: {error}"));
            return ExitCode::Internal.into();
        }
    };
    if args.format == ExportFormat::Har {
        let http = session.down_transport.as_deref() == Some("http")
            || session.up_transport.as_deref() == Some("http");
        if !http {
            say("HAR needs an HTTP session");
            return ExitCode::UsageOrConfig.into();
        }
        // The store doesn't keep HTTP headers yet, so a faithful HAR can't be built.
        say(
            "HAR export needs recorded HTTP headers, which the trace store doesn't keep yet; use --format jsonl",
        );
        return ExitCode::UsageOrConfig.into();
    }
    let lines = match jsonl(&store, &args.session) {
        Ok(lines) => lines,
        Err(error) => {
            say(format!("store query failed: {error}"));
            return ExitCode::Internal.into();
        }
    };
    let mut sink: Box<dyn Write> = match &args.out {
        Some(path) => match std::fs::File::create(path) {
            Ok(file) => Box::new(std::io::BufWriter::new(file)),
            Err(error) => {
                say(format!("cannot write {}: {error}", path.display()));
                return ExitCode::UsageOrConfig.into();
            }
        },
        None => Box::new(output::out()),
    };
    for line in &lines {
        if writeln!(sink, "{line}").is_err() {
            return ExitCode::Ok.into();
        }
    }
    let _ = sink.flush();
    if args.out.is_some() {
        say(format!("exported {} frames", lines.len()));
    }
    ExitCode::Ok.into()
}
