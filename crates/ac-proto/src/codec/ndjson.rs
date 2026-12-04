//! Newline-delimited JSON framing for stdio (plan §8.1).
//!
//! The codec only splits lines; strict parsing happens in `Frame::decode`, which the links
//! call on every [`Line::Data`].

use bytes::{Buf, Bytes, BytesMut};
use tokio_util::codec::{Decoder, Encoder};

use crate::Limits;

/// One decoded line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    /// A line without its `\n` (and without a trailing `\r`).
    Data(Bytes),
    /// A line longer than the cap; emitted once, then input is discarded up to and
    /// including the next `\n`. `len` is the number of bytes seen before discarding began
    /// (the whole line when it arrived in one piece).
    Oversize {
        /// Bytes seen so far.
        len: usize,
    },
}

/// Why encoding failed.
#[derive(Debug, thiserror::Error)]
pub enum NdjsonError {
    /// The payload contains `\n`, which would split it into two frames.
    #[error("payload contains an embedded newline; it would desynchronize the stream")]
    EmbeddedNewline,
    /// The underlying I/O failed.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// NDJSON decoder/encoder with a per-line size cap.
#[derive(Clone, Debug)]
pub struct NdjsonCodec {
    max_len: usize,
    /// Skipping the rest of an oversize line.
    discarding: bool,
    /// Bytes of the buffer already searched for `\n`.
    searched: usize,
}

impl NdjsonCodec {
    /// A codec that caps lines at `max_len` bytes (excluding the line ending).
    pub fn new(max_len: usize) -> Self {
        Self {
            max_len,
            discarding: false,
            searched: 0,
        }
    }

    /// A codec capped at the frame limit.
    pub fn with_limits(limits: &Limits) -> Self {
        Self::new(limits.max_frame_bytes)
    }

    /// The line cap.
    pub fn max_len(&self) -> usize {
        self.max_len
    }
}

impl Default for NdjsonCodec {
    fn default() -> Self {
        Self::with_limits(&Limits::default())
    }
}

fn find_newline(bytes: &[u8]) -> Option<usize> {
    bytes.iter().position(|b| *b == b'\n')
}

/// Strips a trailing `\r`.
fn trim_cr(mut line: BytesMut) -> BytesMut {
    if line.last() == Some(&b'\r') {
        line.truncate(line.len().saturating_sub(1));
    }
    line
}

impl Decoder for NdjsonCodec {
    type Item = Line;
    type Error = NdjsonError;

    fn decode(&mut self, buf: &mut BytesMut) -> Result<Option<Line>, NdjsonError> {
        loop {
            if self.discarding {
                match find_newline(buf) {
                    Some(at) => {
                        buf.advance(at.saturating_add(1));
                        self.discarding = false;
                        self.searched = 0;
                        continue;
                    }
                    None => {
                        buf.clear();
                        return Ok(None);
                    }
                }
            }
            let start = self.searched.min(buf.len());
            let found = buf
                .get(start..)
                .and_then(find_newline)
                .map(|offset| start.saturating_add(offset));
            match found {
                Some(at) => {
                    self.searched = 0;
                    let mut line = buf.split_to(at.saturating_add(1));
                    line.truncate(at);
                    let line = trim_cr(line);
                    if line.len() > self.max_len {
                        return Ok(Some(Line::Oversize { len: line.len() }));
                    }
                    if line.is_empty() {
                        continue;
                    }
                    return Ok(Some(Line::Data(line.freeze())));
                }
                None => {
                    // Allow one extra byte for a `\r` whose `\n` hasn't arrived yet.
                    if buf.len() > self.max_len.saturating_add(1) {
                        let len = buf.len();
                        buf.clear();
                        self.searched = 0;
                        self.discarding = true;
                        return Ok(Some(Line::Oversize { len }));
                    }
                    self.searched = buf.len();
                    return Ok(None);
                }
            }
        }
    }

    fn decode_eof(&mut self, buf: &mut BytesMut) -> Result<Option<Line>, NdjsonError> {
        if let Some(line) = self.decode(buf)? {
            return Ok(Some(line));
        }
        if self.discarding {
            buf.clear();
            self.discarding = false;
            return Ok(None);
        }
        self.searched = 0;
        let line = trim_cr(buf.split());
        if line.is_empty() {
            return Ok(None);
        }
        if line.len() > self.max_len {
            return Ok(Some(Line::Oversize { len: line.len() }));
        }
        Ok(Some(Line::Data(line.freeze())))
    }
}

impl Encoder<Bytes> for NdjsonCodec {
    type Error = NdjsonError;

    fn encode(&mut self, payload: Bytes, dst: &mut BytesMut) -> Result<(), NdjsonError> {
        if find_newline(&payload).is_some() {
            return Err(NdjsonError::EmbeddedNewline);
        }
        dst.reserve(payload.len().saturating_add(1));
        dst.extend_from_slice(&payload);
        dst.extend_from_slice(b"\n");
        Ok(())
    }
}
