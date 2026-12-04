//! `text/event-stream` decoding and encoding (WHATWG rules, plan §8.1).
//!
//! Each event is one inspection unit; whole streams are never buffered. Events larger than
//! `max_event` bytes are reported once as [`SseItem::Oversize`] and skipped.

use bytes::{Buf, Bytes, BytesMut};
use tokio_util::codec::Decoder;

use crate::Limits;

/// One decoded item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SseItem {
    /// A dispatched event.
    Event {
        /// The `event` field, if set in this event.
        event: Option<String>,
        /// The `data` lines joined with `\n`.
        data: Bytes,
        /// The `id` field, if set in this event.
        id: Option<String>,
    },
    /// A `:` comment line (keep-alives are relayed); the text after the colon.
    Comment(String),
    /// An event exceeded the cap; it's skipped up to the next blank line.
    Oversize,
}

/// Incremental event-stream decoder.
#[derive(Clone, Debug)]
pub struct SseDecoder {
    max_event: usize,
    /// At stream start: a UTF-8 BOM may still need stripping.
    at_start: bool,
    /// The previous line ended with `\r`; skip a following `\n`.
    skip_lf: bool,
    /// Skipping an oversize event until the next blank line.
    skipping: bool,
    /// Discarding the rest of an oversize, unterminated line.
    discarding_line: bool,
    /// Bytes counted toward the current event.
    event_bytes: usize,
    data: BytesMut,
    has_data: bool,
    event: Option<String>,
    id: Option<String>,
}

/// The UTF-8 byte-order mark.
const BOM: &[u8] = b"\xEF\xBB\xBF";

impl SseDecoder {
    /// A decoder capping each event at `max_event` bytes.
    pub fn new(max_event: usize) -> Self {
        Self {
            max_event,
            at_start: true,
            skip_lf: false,
            skipping: false,
            discarding_line: false,
            event_bytes: 0,
            data: BytesMut::new(),
            has_data: false,
            event: None,
            id: None,
        }
    }

    /// A decoder capped at the frame limit.
    pub fn with_limits(limits: &Limits) -> Self {
        Self::new(limits.max_frame_bytes)
    }

    fn reset_event(&mut self) {
        self.event_bytes = 0;
        self.data.clear();
        self.has_data = false;
        self.event = None;
        self.id = None;
    }

    /// Begins skipping the current event; returns the one `Oversize` item.
    fn overflow(&mut self) -> SseItem {
        self.reset_event();
        self.skipping = true;
        SseItem::Oversize
    }

    /// Processes one complete line (without its terminator).
    fn line(&mut self, line: &[u8]) -> Option<SseItem> {
        if line.is_empty() {
            if self.skipping {
                self.skipping = false;
                self.reset_event();
                return None;
            }
            return self.dispatch();
        }
        if self.skipping {
            return None;
        }
        if let Some(comment) = line.strip_prefix(b":") {
            return Some(SseItem::Comment(
                String::from_utf8_lossy(comment).into_owned(),
            ));
        }
        self.event_bytes = self.event_bytes.saturating_add(line.len());
        if self.event_bytes > self.max_event {
            return Some(self.overflow());
        }
        let (field, value) = match line.iter().position(|b| *b == b':') {
            Some(colon) => {
                let field = line.get(..colon).unwrap_or_default();
                let value = line.get(colon.saturating_add(1)..).unwrap_or_default();
                (field, value.strip_prefix(b" ").unwrap_or(value))
            }
            None => (line, &b""[..]),
        };
        match field {
            b"data" => {
                if self.has_data {
                    self.data.extend_from_slice(b"\n");
                }
                self.data.extend_from_slice(value);
                self.has_data = true;
            }
            b"event" => self.event = Some(String::from_utf8_lossy(value).into_owned()),
            b"id" if !value.contains(&0) => {
                self.id = Some(String::from_utf8_lossy(value).into_owned());
            }
            // `retry` and unknown fields are ignored; we never reconnect (plan §3.1).
            _ => {}
        }
        None
    }

    fn dispatch(&mut self) -> Option<SseItem> {
        if !self.has_data {
            self.reset_event();
            return None;
        }
        let item = SseItem::Event {
            event: self.event.take(),
            data: self.data.split().freeze(),
            id: self.id.take(),
        };
        self.reset_event();
        Some(item)
    }
}

impl Default for SseDecoder {
    fn default() -> Self {
        Self::with_limits(&Limits::default())
    }
}

impl Decoder for SseDecoder {
    type Item = SseItem;
    type Error = std::io::Error;

    fn decode(&mut self, buf: &mut BytesMut) -> Result<Option<SseItem>, std::io::Error> {
        loop {
            if self.at_start {
                if buf.len() < BOM.len() && BOM.starts_with(&buf[..]) {
                    return Ok(None); // maybe a split BOM: wait for more bytes
                }
                if buf.starts_with(BOM) {
                    buf.advance(BOM.len());
                }
                self.at_start = false;
            }
            if self.skip_lf {
                match buf.first() {
                    None => return Ok(None),
                    Some(b'\n') => buf.advance(1),
                    Some(_) => {}
                }
                self.skip_lf = false;
            }
            let Some(end) = buf.iter().position(|b| *b == b'\n' || *b == b'\r') else {
                if self.discarding_line {
                    buf.clear();
                    return Ok(None);
                }
                if !self.skipping && self.event_bytes.saturating_add(buf.len()) > self.max_event {
                    buf.clear();
                    self.discarding_line = true;
                    return Ok(Some(self.overflow()));
                }
                if self.skipping {
                    buf.clear();
                }
                return Ok(None);
            };
            let terminator = buf.get(end).copied();
            let line = buf.split_to(end);
            buf.advance(1);
            if terminator == Some(b'\r') {
                self.skip_lf = true;
            }
            if self.discarding_line {
                self.discarding_line = false;
                continue;
            }
            if let Some(item) = self.line(&line) {
                return Ok(Some(item));
            }
        }
    }

    fn decode_eof(&mut self, buf: &mut BytesMut) -> Result<Option<SseItem>, std::io::Error> {
        // An incomplete event at EOF is discarded, as the WHATWG algorithm requires.
        let item = self.decode(buf)?;
        if item.is_none() {
            buf.clear();
            self.reset_event();
        }
        Ok(item)
    }
}

/// Encodes one event. `data` is split on `\n` into `data:` lines; the event ends with a
/// blank line. `id` and `event` must not contain line breaks.
pub fn encode_event(data: &[u8], id: Option<&str>, event: Option<&str>) -> Bytes {
    let mut out = BytesMut::with_capacity(data.len().saturating_add(32));
    if let Some(event) = event {
        out.extend_from_slice(b"event: ");
        out.extend_from_slice(event.as_bytes());
        out.extend_from_slice(b"\n");
    }
    if let Some(id) = id {
        out.extend_from_slice(b"id: ");
        out.extend_from_slice(id.as_bytes());
        out.extend_from_slice(b"\n");
    }
    for line in data.split(|b| *b == b'\n') {
        out.extend_from_slice(b"data: ");
        out.extend_from_slice(line);
        out.extend_from_slice(b"\n");
    }
    out.extend_from_slice(b"\n");
    out.freeze()
}

/// Encodes a comment (`:<text>`), for example a keep-alive.
pub fn encode_comment(text: &str) -> Bytes {
    Bytes::from(format!(":{text}\n\n"))
}
