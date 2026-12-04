//! `stress_writer <db> <n>`: emits `n` trace events through a `StoreWriter`, flushes, and
//! prints `WROTE=<n> DROPPED=<d>` (used by the multi-process WAL test).

use std::{io::Write as _, process::ExitCode, sync::Arc, time::Duration};

use ac_engine::{FrameStatus, Origin, TelemetrySink as _, TraceEvent};
use ac_proto::{Direction, Kind};
use ac_store::{StoreWriter, WriterConfig};
use bytes::Bytes;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let (Some(db), Some(n)) = (args.next(), args.next().and_then(|n| n.parse::<u64>().ok())) else {
        let _ = writeln!(std::io::stderr(), "usage: stress_writer <db> <n>");
        return ExitCode::from(2);
    };
    let handle = match StoreWriter::spawn_with(std::path::Path::new(&db), WriterConfig::default()) {
        Ok(handle) => handle,
        Err(error) => {
            let _ = writeln!(std::io::stderr(), "open failed: {error}");
            return ExitCode::from(1);
        }
    };
    let session: Arc<str> = Arc::from(format!("stress-{}", std::process::id()));
    for seq in 0..n {
        handle.emit(TraceEvent {
            session: session.clone(),
            seq,
            ts_us: ac_store::now_us(),
            dir: Direction::HostToServer,
            kind: Kind::Request,
            method: Some("tools/call".into()),
            rpc_id: Some(seq.to_string()),
            name: Some("stress".into()),
            raw: Bytes::from(format!(
                r#"{{"jsonrpc":"2.0","id":{seq},"method":"tools/call"}}"#
            )),
            final_: None,
            status: FrameStatus::Allowed,
            origin: Origin::Live,
            findings: Vec::new(),
            latency_us: None,
            pair_hint: None,
        });
    }
    if let Err(error) = handle
        .flush(Duration::from_secs(60))
        .and_then(|()| handle.shutdown())
    {
        let _ = writeln!(std::io::stderr(), "flush failed: {error}");
        return ExitCode::from(1);
    }
    let mut out = std::io::stdout().lock();
    #[allow(
        clippy::print_stdout,
        clippy::disallowed_methods,
        reason = "this example reports on stdout"
    )]
    let _ = writeln!(out, "WROTE={n} DROPPED={}", handle.dropped());
    ExitCode::SUCCESS
}
