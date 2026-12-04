//! Stream codecs: NDJSON for stdio and `text/event-stream` for HTTP.

pub mod ndjson;
pub mod sse;

pub use ndjson::{Line, NdjsonCodec, NdjsonError};
pub use sse::{SseDecoder, SseItem};
