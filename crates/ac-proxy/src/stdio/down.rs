//! `StdioDown`: our stdin (frames from the host) and the single stdout writer.

use ac_proto::{Direction, Limits};
use bytes::Bytes;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::mpsc,
    task::JoinHandle,
};

use super::{Read, SeqCounter, read_frames, write_lines};

/// What arrives from the host.
#[allow(
    clippy::large_enum_variant,
    reason = "Frame is the per-frame fast path; boxing it would allocate on every frame"
)]
#[derive(Debug)]
pub enum Inbound {
    /// A decoded frame.
    Frame(ac_proto::Frame),
    /// A line that isn't strict JSON; the session answers `-32700` with `id: null`.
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
    /// The host closed our stdin.
    Eof,
}

/// Starts the host reader: decodes our stdin into [`Inbound`]s on `inbox`.
pub fn spawn_down_reader<R>(
    stdin: R,
    limits: Limits,
    seq: SeqCounter,
    inbox: mpsc::Sender<Inbound>,
) -> JoinHandle<()>
where
    R: AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(read_frames(
        stdin,
        Direction::HostToServer,
        limits,
        seq,
        inbox,
        |read| match read {
            Read::Frame(frame) => Inbound::Frame(frame),
            Read::Malformed { raw, error } => Inbound::Malformed { raw, error },
            Read::Oversize { len } => Inbound::Oversize { len },
            Read::End => Inbound::Eof,
        },
    ))
}

/// The host stopped reading our stdout; this triggers shutdown.
#[derive(Debug, thiserror::Error)]
#[error("stdout closed: {0}")]
pub struct StdoutClosed(#[from] pub std::io::Error);

/// The single writer of our stdout.
#[derive(Debug)]
pub struct StdoutWriter;

impl StdoutWriter {
    /// Writes every frame from `rx` to our stdout as one line, flushing after each,
    /// until `rx` closes.
    ///
    /// Single stdout owner (plan §4.1 rule 3): this is the only place in the workspace
    /// that touches the process's stdout, so nothing else can corrupt the MCP stream.
    #[allow(
        clippy::disallowed_methods,
        reason = "single stdout owner (plan §4.1 rule 3)"
    )]
    pub async fn run(rx: mpsc::Receiver<Bytes>) -> Result<(), StdoutClosed> {
        Self::run_on(tokio::io::stdout(), rx).await
    }

    /// The same loop over any output (tests).
    pub async fn run_on<W: AsyncWrite + Unpin>(
        mut out: W,
        mut rx: mpsc::Receiver<Bytes>,
    ) -> Result<(), StdoutClosed> {
        write_lines(&mut out, &mut rx).await?;
        Ok(())
    }
}
