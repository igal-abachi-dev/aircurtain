//! MCP header value encoding (the spec's value-encoding table) and JSON→header mapping.

use ac_proto::headers::{
    HeaderError, MAX_SAFE_INTEGER, decode_value, encode_value, header_value_for_json,
};
use serde_json::json;

#[test]
fn header_encoding_spec_examples() {
    let table = [
        ("us-west1", "us-west1"),
        ("Hello, 世界", "=?base64?SGVsbG8sIOS4lueVjA==?="),
        (" padded ", "=?base64?IHBhZGRlZCA=?="),
        ("line1\nline2", "=?base64?bGluZTEKbGluZTI=?="),
        ("=?base64?literal?=", "=?base64?PT9iYXNlNjQ/bGl0ZXJhbD89?="),
    ];
    for (input, encoded) in table {
        assert_eq!(encode_value(input), encoded, "{input:?}");
        assert_eq!(decode_value(encoded).unwrap(), input, "{encoded:?}");
    }
    // Inner spaces and tabs stay plain; edge whitespace and controls don't.
    assert_eq!(encode_value("a b\tc"), "a b\tc");
    assert!(encode_value("tab\t").starts_with("=?base64?"));
    assert!(encode_value("bell\x07").starts_with("=?base64?"));
    assert_eq!(encode_value(""), "");
}

#[test]
fn header_decode_rejects_control_chars() {
    for bad in ["a\nb", "a\rb", "nul\0", "del\x7f", "é"] {
        assert_eq!(decode_value(bad), Err(HeaderError::InvalidChars), "{bad:?}");
    }
    assert_eq!(
        decode_value("=?base64?***?="),
        Err(HeaderError::InvalidBase64)
    );
    assert_eq!(
        decode_value("=?base64?/w==?="),
        Err(HeaderError::InvalidUtf8)
    );
    // Values compare case-sensitively: decoding never folds case.
    assert_eq!(decode_value("MiXeD").unwrap(), "MiXeD");
}

#[test]
fn header_integer_safe_range() {
    assert_eq!(
        header_value_for_json(&json!(42)).unwrap().as_deref(),
        Some("42")
    );
    assert_eq!(
        header_value_for_json(&json!(MAX_SAFE_INTEGER)).unwrap(),
        Some("9007199254740991".to_owned())
    );
    assert_eq!(
        header_value_for_json(&json!(-MAX_SAFE_INTEGER)).unwrap(),
        Some("-9007199254740991".to_owned())
    );
    for too_big in [
        json!(MAX_SAFE_INTEGER + 1),
        json!(-MAX_SAFE_INTEGER - 1),
        json!(u64::MAX),
    ] {
        assert!(
            matches!(
                header_value_for_json(&too_big),
                Err(HeaderError::OutOfRange(_))
            ),
            "{too_big}"
        );
    }
    assert_eq!(
        header_value_for_json(&json!(7.0)).unwrap().as_deref(),
        Some("7")
    );
    assert_eq!(
        header_value_for_json(&json!(1.5)),
        Err(HeaderError::UnsupportedType("non-integer number"))
    );
    assert_eq!(
        header_value_for_json(&json!(true)).unwrap().as_deref(),
        Some("true")
    );
    assert_eq!(
        header_value_for_json(&json!("x")).unwrap().as_deref(),
        Some("x")
    );
    assert_eq!(header_value_for_json(&json!(null)).unwrap(), None);
    assert!(header_value_for_json(&json!([1])).is_err());
    assert!(header_value_for_json(&json!({})).is_err());
}
