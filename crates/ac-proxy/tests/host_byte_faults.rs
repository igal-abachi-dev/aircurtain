//! E12-EN05-T02: byte-level faults toward the host in the stdout writer.

use ac_proxy::{
    SessionConfig,
    stdio::{ByteFaults, StdoutWriter},
};
use bytes::Bytes;
use tokio::{io::AsyncReadExt, sync::mpsc};

fn response(id: u64) -> Bytes {
    Bytes::from(format!(
        r#"{{"jsonrpc":"2.0","id":{id},"result":{{"content":[{{"type":"text","text":"answer number {id}"}}]}}}}"#
    ))
}

/// Writes `frames` through the writer with `faults`; returns the output lines.
async fn written(frames: Vec<Bytes>, faults: Option<ByteFaults>) -> Vec<String> {
    let (tx, rx) = mpsc::channel(frames.len().max(1));
    for frame in frames {
        tx.send(frame).await.unwrap();
    }
    drop(tx);
    let (client, mut server) = tokio::io::duplex(1 << 20);
    StdoutWriter::run_on_with(client, rx, faults).await.unwrap();
    let mut out = String::new();
    server.read_to_string(&mut out).await.unwrap();
    out.lines().map(str::to_owned).collect()
}

#[tokio::test]
async fn byte_faults_off_by_default() {
    // Never active without --chaos: a fresh session config has no hook.
    assert!(SessionConfig::new("s", "srv").byte_faults.is_none());
    // Without faults the writer is byte-for-byte the plain one.
    let frames: Vec<Bytes> = (1..=20).map(response).collect();
    let expected: Vec<String> = frames
        .iter()
        .map(|f| String::from_utf8(f.to_vec()).unwrap())
        .collect();
    assert_eq!(written(frames, None).await, expected);
    // Faults that never fire change nothing either.
    let quiet = ByteFaults {
        seed: 1,
        truncate: Some(0.0),
        malformed: Some(0.0),
        duplicate: Some(0.0),
    };
    let frames: Vec<Bytes> = (1..=20).map(response).collect();
    assert_eq!(written(frames, Some(quiet)).await, expected);
}

#[tokio::test]
async fn truncate_fault_writes_partial_line() {
    let faults = ByteFaults {
        seed: 9,
        truncate: Some(1.0),
        ..ByteFaults::default()
    };
    let note =
        Bytes::from_static(br#"{"jsonrpc":"2.0","method":"notifications/progress","params":{}}"#);
    let frames = vec![response(1), note.clone(), response(2), response(3)];
    let lines = written(frames.clone(), Some(faults.clone())).await;
    assert_eq!(lines.len(), 4);
    // The first response (the handshake) and notifications are never touched.
    assert_eq!(lines[0].as_bytes(), &frames[0][..]);
    assert_eq!(lines[1].as_bytes(), &note[..]);
    for (line, frame) in lines.iter().zip(&frames).skip(2) {
        assert_eq!(line.len(), frame.len() / 2);
        assert!(frame.starts_with(line.as_bytes()));
        assert!(serde_json::from_str::<serde_json::Value>(line).is_err());
    }
    // malformed and duplicate.
    let malformed = ByteFaults {
        seed: 9,
        malformed: Some(1.0),
        ..ByteFaults::default()
    };
    let lines = written(vec![response(1), response(2)], Some(malformed)).await;
    assert_eq!(lines[1], r#"{"jsonrpc":"#);
    let duplicate = ByteFaults {
        seed: 9,
        duplicate: Some(1.0),
        ..ByteFaults::default()
    };
    let lines = written(vec![response(1), response(2)], Some(duplicate)).await;
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[1], lines[2]);
    // Seeded: the same seed faults the same frames.
    let half = ByteFaults {
        seed: 4,
        truncate: Some(0.5),
        ..ByteFaults::default()
    };
    let frames: Vec<Bytes> = (1..=60).map(response).collect();
    let a = written(frames.clone(), Some(half.clone())).await;
    assert_eq!(a, written(frames.clone(), Some(half)).await);
    let cut = a
        .iter()
        .zip(&frames)
        .filter(|(l, f)| l.len() < f.len())
        .count();
    assert!((15..=45).contains(&cut), "{cut}");
}
