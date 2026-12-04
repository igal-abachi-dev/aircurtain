//! The NDJSON decoder must never panic, however the input is chunked.
//! The first byte picks the chunk size and the second the line cap.
#![no_main]

use ac_proto::codec::NdjsonCodec;
use bytes::BytesMut;
use libfuzzer_sys::fuzz_target;
use tokio_util::codec::Decoder;

fuzz_target!(|data: &[u8]| {
    let [chunk, cap, rest @ ..] = data else {
        return;
    };
    let chunk = usize::from(*chunk).max(1);
    let mut codec = NdjsonCodec::new(usize::from(*cap));
    let mut buf = BytesMut::new();
    for piece in rest.chunks(chunk) {
        buf.extend_from_slice(piece);
        while let Ok(Some(_)) = codec.decode(&mut buf) {}
    }
    while let Ok(Some(_)) = codec.decode_eof(&mut buf) {}
});
