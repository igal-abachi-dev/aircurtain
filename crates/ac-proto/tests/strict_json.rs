//! `strict_json::parse`: duplicate keys, depth, size, UTF-8 and trailing bytes.

use ac_proto::{Limits, StrictError, strict_json::parse};
use proptest::prelude::*;
use serde_json::{Map, Value, json};

fn lim() -> Limits {
    Limits::default()
}

#[test]
fn strict_json_rejects_duplicate_keys() {
    for input in [
        r#"{"a":1,"a":2}"#,
        r#"{"x":{"b":true,"b":false}}"#,
        r#"[1,{"k":"v","k":"w"}]"#,
        r#"{"a":[{"z":0},{"q":1,"q":1}]}"#,
    ] {
        let error = parse(input.as_bytes(), &lim()).expect_err(input);
        assert!(
            matches!(error, StrictError::DuplicateKey { .. }),
            "{input}: {error:?}"
        );
    }
    assert!(
        parse(br#"{"a":{"a":{"a":1}}}"#, &lim()).is_ok(),
        "same key at different levels"
    );
}

#[test]
fn strict_json_reports_path_of_duplicate() {
    let input = br#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"q","arguments":{"sql":"select 1","sql":"drop table x"}}}"#;
    let error = parse(input, &lim()).unwrap_err();
    assert_eq!(
        error,
        StrictError::DuplicateKey {
            key: "sql".into(),
            path: "/params/arguments".into()
        }
    );
    assert!(error.to_string().contains("/params/arguments"), "{error}");

    let in_array = parse(br#"{"a":[0,{"b":{"c":1,"c":2}}]}"#, &lim()).unwrap_err();
    assert_eq!(
        in_array,
        StrictError::DuplicateKey {
            key: "c".into(),
            path: "/a/1/b".into()
        }
    );
    let escaped = parse(br#"{"x/y~z":{"d":1,"d":1}}"#, &lim()).unwrap_err();
    assert!(matches!(escaped, StrictError::DuplicateKey { path, .. } if path == "/x~1y~0z"));
    let root = parse(br#"{"d":1,"d":1}"#, &lim()).unwrap_err();
    assert!(matches!(root, StrictError::DuplicateKey { path, .. } if path.is_empty()));
}

fn nested_arrays(depth: usize) -> Vec<u8> {
    let mut bytes = vec![b'['; depth];
    bytes.extend(std::iter::repeat_n(b']', depth));
    bytes
}

#[test]
fn strict_json_rejects_too_deep() {
    assert_eq!(
        parse(&nested_arrays(129), &lim()),
        Err(StrictError::TooDeep { max: 128 })
    );
    let mut objects = String::new();
    for _ in 0..129 {
        objects.push_str(r#"{"a":"#);
    }
    objects.push('1');
    objects.push_str(&"}".repeat(129));
    assert_eq!(
        parse(objects.as_bytes(), &lim()),
        Err(StrictError::TooDeep { max: 128 })
    );
    let shallow = Limits {
        max_depth: 3,
        ..lim()
    };
    assert_eq!(
        parse(&nested_arrays(4), &shallow),
        Err(StrictError::TooDeep { max: 3 })
    );
    let absurd = Limits {
        max_depth: usize::MAX,
        ..lim()
    };
    assert_eq!(
        parse(&nested_arrays(100_000), &absurd),
        Err(StrictError::TooDeep {
            max: ac_proto::strict_json::HARD_MAX_DEPTH
        }),
        "the hard ceiling bounds recursion"
    );
}

#[test]
fn strict_json_accepts_128_deep() {
    let value = parse(&nested_arrays(128), &lim()).unwrap();
    let mut depth = 0;
    let mut node = &value;
    while let Value::Array(items) = node {
        depth += 1;
        match items.first() {
            Some(inner) => node = inner,
            None => break,
        }
    }
    assert_eq!(depth, 128);
}

#[test]
fn strict_json_rejects_too_large() {
    let small = Limits {
        max_frame_bytes: 10,
        ..lim()
    };
    assert_eq!(
        parse(b"[1,2,3,4,5,6]", &small),
        Err(StrictError::TooLarge { len: 13, max: 10 })
    );
    assert!(parse(b"[1,2,3,4]", &small).is_ok());
    // The size check runs before parsing: an oversized invalid frame is TooLarge.
    assert!(matches!(
        parse(b"not json at all", &small),
        Err(StrictError::TooLarge { .. })
    ));
}

#[test]
fn strict_json_rejects_invalid_utf8() {
    for input in [&b"\"\xff\""[..], b"{\"a\":\"\xc3\x28\"}", b"\xfe[]"] {
        let error = parse(input, &lim()).unwrap_err();
        assert!(matches!(error, StrictError::Syntax { .. }), "{error:?}");
    }
}

#[test]
fn strict_json_rejects_trailing_garbage() {
    for input in ["{} {}", "null true", "[1] x", "1 2"] {
        let error = parse(input.as_bytes(), &lim()).unwrap_err();
        assert!(
            matches!(error, StrictError::Syntax { .. }),
            "{input}: {error:?}"
        );
    }
    assert!(
        parse(b"  {\"a\":1}\r\n ", &lim()).is_ok(),
        "surrounding whitespace is fine"
    );
}

#[test]
fn strict_json_syntax_error_has_position() {
    let error = parse(b"{\"a\": 1,\n  \"b\": [1 2]}", &lim()).unwrap_err();
    match error {
        StrictError::Syntax {
            line,
            column,
            message,
        } => {
            assert_eq!((line, column), (2, 11), "{message}");
            assert!(!message.contains(" at line "), "{message}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn strict_json_preserves_key_order() {
    let value = parse(br#"{"z":1,"a":2,"m":3}"#, &lim()).unwrap();
    let keys: Vec<&String> = value.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["z", "a", "m"]);
    assert_eq!(value, json!({"z":1,"a":2,"m":3}));
}

fn arb_value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(Value::from),
        any::<u64>().prop_map(Value::from),
        any::<f64>()
            .prop_filter("finite", |f| f.is_finite())
            .prop_map(Value::from),
        ".*".prop_map(Value::String),
    ];
    leaf.prop_recursive(6, 64, 8, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..8).prop_map(Value::Array),
            prop::collection::btree_map(".*", inner, 0..8)
                .prop_map(|m| Value::Object(m.into_iter().collect::<Map<_, _>>())),
        ]
    })
}

proptest! {
    #[test]
    fn strict_json_matches_serde_json_on_valid_input(value in arb_value()) {
        let bytes = serde_json::to_vec(&value).unwrap();
        let strict = parse(&bytes, &lim()).unwrap();
        prop_assert_eq!(&strict, &value);
        let plain: Value = serde_json::from_slice(&bytes).unwrap();
        prop_assert_eq!(&strict, &plain);
    }

    #[test]
    fn strict_json_never_panics_on_arbitrary_bytes(bytes in prop::collection::vec(any::<u8>(), 0..256)) {
        let _ = parse(&bytes, &lim());
    }
}
