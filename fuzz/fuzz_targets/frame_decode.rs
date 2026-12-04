//! Frame decoding, classification, event normalization and re-encoding must never panic.
#![no_main]

use ac_proto::{Direction, Frame, FrameMeta, Limits, NoCorrelation, Transport, batch, normalize};
use bytes::Bytes;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    for dir in [Direction::HostToServer, Direction::ServerToHost] {
        let meta = FrameMeta::new(0, Transport::Stdio);
        if let Ok(frame) =
            Frame::decode(Bytes::copy_from_slice(data), dir, meta, &Limits::default())
        {
            let _ = normalize(&frame, &NoCorrelation);
            let _ = frame.encode();
            let _ = frame.with_body(frame.value().clone()).encode();
            if let Ok(items) = batch::split_batch(&frame) {
                for item in &items {
                    let _ = normalize(item, &NoCorrelation);
                }
            }
        }
    }
});
