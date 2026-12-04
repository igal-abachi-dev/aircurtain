//! Header value decoding and encoding must never panic, and a decoded value must
//! re-encode to something that decodes back to it.
#![no_main]

use ac_proto::headers::{decode_value, encode_value};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    if let Ok(decoded) = decode_value(text) {
        assert_eq!(
            decode_value(&encode_value(&decoded)).as_deref(),
            Ok(decoded.as_str())
        );
    }
    let encoded = encode_value(text);
    assert_eq!(decode_value(&encoded).as_deref(), Ok(text));
});
