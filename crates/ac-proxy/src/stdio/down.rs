//! `StdioDown`: our stdin (frames from the host) and the single stdout writer.

use ac_proto::{Direction, Limits};
use bytes::Bytes;
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt},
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

/// Seeded byte-level faults toward the host (`wrap --chaos`, plan §11.1): only ever set
/// with `--chaos`. Responses only (frames with an `id` and no `method`), never the first
/// one (the handshake), so the host can start.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ByteFaults {
    /// The seed of every decision.
    pub seed: u64,
    /// `truncate { p }`: half of the frame's bytes, then a newline.
    pub truncate: Option<f64>,
    /// `malformed { p }`: `{"jsonrpc":` and a newline instead of the frame.
    pub malformed: Option<f64>,
    /// `duplicate_response { p }`: the frame twice.
    pub duplicate: Option<f64>,
}

/// The line `malformed` writes.
pub const MALFORMED_LINE: &[u8] = br#"{"jsonrpc":"#;

impl ByteFaults {
    fn hit(&self, n: u64, fault: &str, p: Option<f64>) -> bool {
        p.is_some_and(|p| {
            ac_engine::callouts::chaos::draw(self.seed, &format!("frame:{n}"), fault).0 < p
        })
    }

    /// The lines to write for the `n`th response frame (0-based) `frame`, without their
    /// newlines.
    pub fn lines(&self, n: u64, frame: &[u8]) -> Vec<Vec<u8>> {
        if n == 0 {
            return vec![frame.to_vec()];
        }
        if self.hit(n, "truncate", self.truncate) {
            let half = frame.len() / 2;
            return vec![frame.iter().take(half).copied().collect()];
        }
        if self.hit(n, "malformed", self.malformed) {
            return vec![MALFORMED_LINE.to_vec()];
        }
        if self.hit(n, "duplicate_response", self.duplicate) {
            return vec![frame.to_vec(), frame.to_vec()];
        }
        vec![frame.to_vec()]
    }
}

fn is_response(frame: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(frame)
        .ok()
        .is_some_and(|v| v.get("id").is_some() && v.get("method").is_none())
}

/// The single writer of our stdout.
#[derive(Debug)]
pub struct StdoutWriter;

impl StdoutWriter {
    /// Writes every frame from `rx` to our stdout as one line, flushing after each,
    /// until `rx` closes.
    ///
    /// Single stdout owner (plan §4.1 rule 3): this is the only place in the workspace
    /// that touches the process's stdout, so nothing else can corrupt the MCP stream.
    pub async fn run(rx: mpsc::Receiver<Bytes>) -> Result<(), StdoutClosed> {
        Self::run_with(rx, None).await
    }

    /// The same loop over any output (tests).
    pub async fn run_on<W: AsyncWrite + Unpin>(
        mut out: W,
        mut rx: mpsc::Receiver<Bytes>,
    ) -> Result<(), StdoutClosed> {
        write_lines(&mut out, &mut rx).await?;
        Ok(())
    }

    /// [`Self::run`] with optional byte faults (`None`: exactly [`Self::run`]).
    #[allow(
        clippy::disallowed_methods,
        reason = "single stdout owner (plan §4.1 rule 3)"
    )]
    pub async fn run_with(
        rx: mpsc::Receiver<Bytes>,
        faults: Option<ByteFaults>,
    ) -> Result<(), StdoutClosed> {
        Self::run_on_with(tokio::io::stdout(), rx, faults).await
    }

    /// [`Self::run_on`] with optional byte faults.
    pub async fn run_on_with<W: AsyncWrite + Unpin>(
        mut out: W,
        mut rx: mpsc::Receiver<Bytes>,
        faults: Option<ByteFaults>,
    ) -> Result<(), StdoutClosed> {
        let Some(faults) = faults else {
            return Self::run_on(out, rx).await;
        };
        let mut responses = 0_u64;
        while let Some(frame) = rx.recv().await {
            let lines = if is_response(&frame) {
                let lines = faults.lines(responses, &frame);
                responses += 1;
                lines
            } else {
                vec![frame.to_vec()]
            };
            for line in lines {
                out.write_all(&line).await?;
                out.write_all(b"\n").await?;
            }
            out.flush().await?;
        }
        Ok(())
    }
}
