//! `StdioUp`: the child's stdin (single writer) and stdout reader.

use std::sync::Arc;

use ac_proto::{Direction, Limits};
use bytes::Bytes;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::mpsc,
    task::JoinHandle,
};

use super::{CHANNEL_CAPACITY, Read, SeqCounter, read_frames, write_lines};
use crate::process::{ProcessTree, ResolvedCommand, ServerLog, SpawnError, spawn_stderr_pump};

/// What arrives from the server.
#[allow(
    clippy::large_enum_variant,
    reason = "Frame is the per-frame fast path; boxing it would allocate on every frame"
)]
#[derive(Debug)]
pub enum UpEvent {
    /// A decoded frame.
    Frame(ac_proto::Frame),
    /// A line that isn't strict JSON.
    Malformed {
        /// The line.
        raw: Bytes,
        /// Why it failed.
        error: String,
    },
    /// A line over the frame cap (discarded).
    Oversize {
        /// Bytes seen.
        len: usize,
    },
    /// The child closed its stdout (it exited or is exiting).
    Closed,
}

/// Starts the single writer of the child's stdin. When `rx` closes (or a write fails)
/// the stdin is dropped, which closes it.
pub fn spawn_up_writer<W>(stdin: W, mut rx: mpsc::Receiver<Bytes>) -> JoinHandle<()>
where
    W: AsyncWrite + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut stdin = stdin;
        let _ = write_lines(&mut stdin, &mut rx).await;
    })
}

/// Starts the child stdout reader.
pub fn spawn_up_reader<R>(
    stdout: R,
    limits: Limits,
    seq: SeqCounter,
    tx: mpsc::Sender<UpEvent>,
) -> JoinHandle<()>
where
    R: AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(read_frames(
        stdout,
        Direction::ServerToHost,
        limits,
        seq,
        tx,
        |read| match read {
            Read::Frame(frame) => UpEvent::Frame(frame),
            Read::Malformed { raw, error } => UpEvent::Malformed { raw, error },
            Read::Oversize { len } => UpEvent::Oversize { len },
            Read::End => UpEvent::Closed,
        },
    ))
}

/// A running stdio upstream: the process tree and its two channels.
#[derive(Debug)]
pub struct StdioUp {
    /// Frames and lifecycle events from the server.
    pub events: mpsc::Receiver<UpEvent>,
    /// Bytes for the child's stdin (one frame per message, no newline).
    pub out: mpsc::Sender<Bytes>,
    /// The process tree; `None` for channel-only links in tests.
    pub tree: Option<ProcessTree>,
}

impl StdioUp {
    /// Spawns `cmd` and wires its stdin, stdout and stderr (echoed to our stderr and
    /// sent to `logs`).
    pub fn spawn(
        cmd: &ResolvedCommand,
        limits: &Limits,
        seq: SeqCounter,
        session: Arc<str>,
        logs: Option<mpsc::Sender<ServerLog>>,
    ) -> Result<Self, SpawnError> {
        let (tree, stdio) = ProcessTree::spawn(cmd)?;
        let (out, out_rx) = mpsc::channel(CHANNEL_CAPACITY);
        let (events_tx, events) = mpsc::channel(CHANNEL_CAPACITY);
        spawn_up_writer(stdio.stdin, out_rx);
        spawn_up_reader(stdio.stdout, *limits, seq, events_tx);
        spawn_stderr_pump(stdio.stderr, session, logs, std::io::stderr());
        Ok(Self {
            events,
            out,
            tree: Some(tree),
        })
    }

    /// A link over plain channels (tests, in-process upstreams).
    pub fn from_channels(events: mpsc::Receiver<UpEvent>, out: mpsc::Sender<Bytes>) -> Self {
        Self {
            events,
            out,
            tree: None,
        }
    }
}
