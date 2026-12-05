//! stdio links (plan §4.7): our stdin/stdout toward the host, the child's stdin/stdout
//! toward the server.

pub mod down;
pub mod up;

use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use ac_proto::{
    Direction, Frame, FrameMeta, Limits, Transport,
    codec::{Line, NdjsonCodec},
};
use bytes::Bytes;
use futures::StreamExt as _;
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt},
    sync::mpsc,
};
use tokio_util::codec::FramedRead;

pub use down::{ByteFaults, Inbound, StdoutClosed, StdoutWriter, spawn_down_reader};
pub use up::{StdioUp, UpEvent, spawn_up_reader, spawn_up_writer};

/// Capacity of every link channel (plan §4.7: always bounded).
pub const CHANNEL_CAPACITY: usize = 1024;

/// Per-session frame sequence numbers, shared by both directions.
pub type SeqCounter = Arc<AtomicU64>;

/// What a reader saw.
#[allow(
    clippy::large_enum_variant,
    reason = "Frame is the per-frame fast path; boxing it would allocate on every frame"
)]
pub(crate) enum Read {
    Frame(Frame),
    Malformed { raw: Bytes, error: String },
    Oversize { len: usize },
    End,
}

/// Reads NDJSON lines and decodes each as a frame travelling `dir`, sending `map(read)`
/// on `tx` until EOF (or until `tx` closes). Blank lines are skipped.
pub(crate) async fn read_frames<R, T>(
    input: R,
    dir: Direction,
    limits: Limits,
    seq: SeqCounter,
    tx: mpsc::Sender<T>,
    map: impl Fn(Read) -> T,
) where
    R: AsyncRead + Unpin,
{
    let mut lines = FramedRead::new(input, NdjsonCodec::with_limits(&limits));
    while let Some(line) = lines.next().await {
        let read = match line {
            Ok(Line::Data(raw)) if raw.iter().all(u8::is_ascii_whitespace) => continue,
            Ok(Line::Data(raw)) => {
                let meta = FrameMeta::new(seq.fetch_add(1, Ordering::Relaxed), Transport::Stdio);
                match Frame::decode(raw.clone(), dir, meta, &limits) {
                    Ok(frame) => Read::Frame(frame),
                    Err(error) => Read::Malformed {
                        raw,
                        error: error.to_string(),
                    },
                }
            }
            Ok(Line::Oversize { len }) => Read::Oversize { len },
            Err(_) => break,
        };
        if tx.send(map(read)).await.is_err() {
            return;
        }
    }
    let _ = tx.send(map(Read::End)).await;
}

/// Writes each frame plus `\n` and flushes, until `rx` closes. Fails when the output is
/// closed.
pub(crate) async fn write_lines<W: AsyncWrite + Unpin>(
    out: &mut W,
    rx: &mut mpsc::Receiver<Bytes>,
) -> std::io::Result<()> {
    while let Some(frame) = rx.recv().await {
        out.write_all(&frame).await?;
        out.write_all(b"\n").await?;
        out.flush().await?;
    }
    Ok(())
}
