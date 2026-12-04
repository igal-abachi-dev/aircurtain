//! `StdioDown`: the host reader and the single stdout writer.

use std::{path::Path, sync::Arc};

use ac_proto::{Kind, Limits};
use ac_proxy::stdio::{Inbound, StdoutWriter, spawn_down_reader};
use bytes::Bytes;
use tokio::sync::mpsc;

async fn read_all(input: &'static [u8], limits: Limits) -> Vec<Inbound> {
    let (tx, mut rx) = mpsc::channel(16);
    spawn_down_reader(input, limits, Arc::default(), tx);
    let mut out = Vec::new();
    while let Some(item) = rx.recv().await {
        let eof = matches!(item, Inbound::Eof);
        out.push(item);
        if eof {
            break;
        }
    }
    out
}

#[tokio::test]
async fn down_reader_decodes_frames() {
    let input = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\r\n\n{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n";
    let items = read_all(input, Limits::default()).await;
    assert_eq!(
        items.len(),
        3,
        "two frames (the blank line is skipped) and EOF"
    );
    let Inbound::Frame(first) = &items[0] else {
        panic!("{:?}", items[0])
    };
    assert_eq!(first.kind(), &Kind::Request);
    assert_eq!(
        first.raw(),
        &Bytes::from_static(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}")
    );
    let Inbound::Frame(second) = &items[1] else {
        panic!()
    };
    assert_eq!(second.kind(), &Kind::Notification);
    assert!(
        second.meta().seq > first.meta().seq,
        "sequence numbers increase"
    );
    assert!(matches!(items[2], Inbound::Eof));
}

#[tokio::test]
async fn down_reader_reports_malformed() {
    let input = b"{not json\n{\"a\":1,\"a\":2}\n";
    let mut limits = Limits::default();
    let items = read_all(input, limits).await;
    assert!(
        matches!(&items[0], Inbound::Malformed { raw, .. } if raw == &Bytes::from_static(b"{not json"))
    );
    assert!(
        matches!(&items[1], Inbound::Malformed { error, .. } if error.contains("duplicate")),
        "{:?}",
        items[1]
    );
    limits.max_frame_bytes = 8;
    let items = read_all(b"{\"jsonrpc\":\"2.0\"}\n", limits).await;
    assert!(matches!(items[0], Inbound::Oversize { .. }));
}

#[tokio::test]
async fn stdout_writer_writes_one_line_per_frame() {
    let (tx, rx) = mpsc::channel(4);
    let (mut client, server) = tokio::io::duplex(1 << 16);
    let writer = tokio::spawn(StdoutWriter::run_on(server, rx));
    tx.send(Bytes::from_static(b"{\"id\":1}")).await.unwrap();
    tx.send(Bytes::from_static(b"{\"id\":2}")).await.unwrap();
    drop(tx);
    writer.await.unwrap().unwrap();
    let mut out = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut client, &mut out)
        .await
        .unwrap();
    assert_eq!(out, b"{\"id\":1}\n{\"id\":2}\n");

    // A closed output is reported, which triggers shutdown.
    let (tx, rx) = mpsc::channel(4);
    let (client, server) = tokio::io::duplex(16);
    drop(client);
    tx.send(Bytes::from_static(b"{}")).await.unwrap();
    assert!(StdoutWriter::run_on(server, rx).await.is_err());
}

fn rust_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Plan §4.1 rule 3. `ac-testkit` is excluded: its fixture *is* an MCP server (a test
/// stand-in for the upstream), so writing its own stdout is its job.
#[test]
fn only_one_stdout_site() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut tokio_sites = Vec::new();
    let mut std_sites = Vec::new();
    for entry in std::fs::read_dir(crates).unwrap() {
        let krate = entry.unwrap().path();
        if krate.file_name().is_some_and(|n| n == "ac-testkit") || !krate.join("src").is_dir() {
            continue;
        }
        let mut files = Vec::new();
        rust_files(&krate.join("src"), &mut files);
        for file in files {
            let text = std::fs::read_to_string(&file).unwrap();
            let rel = file
                .strip_prefix(crates)
                .unwrap()
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/");
            tokio_sites.extend(std::iter::repeat_n(
                rel.clone(),
                text.matches("tokio::io::stdout").count(),
            ));
            std_sites.extend(std::iter::repeat_n(
                rel,
                text.matches("std::io::stdout").count(),
            ));
        }
    }
    assert_eq!(tokio_sites, ["ac-proxy/src/stdio/down.rs"]);
    assert!(
        std_sites.iter().all(|s| s == "ac-cli/src/output.rs"),
        "std::io::stdout outside ac-cli/src/output.rs: {std_sites:?}"
    );
}
