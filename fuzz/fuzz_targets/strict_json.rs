//! Strict JSON parsing must never panic, at any depth or size.
#![no_main]

use ac_proto::{Limits, strict_json};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = strict_json::parse(data, &Limits::default());
    let tight = Limits {
        max_frame_bytes: 256,
        max_depth: 4,
    };
    let _ = strict_json::parse(data, &tight);
});
