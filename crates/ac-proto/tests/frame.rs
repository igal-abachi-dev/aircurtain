//! `Frame`: decode, classify, encode and mutate.

use ac_proto::{
    Direction, Frame, FrameMeta, InvalidReason, Kind, Limits, Method, RpcId, StrictError, Transport,
};
use bytes::Bytes;
use serde_json::json;

fn decode(text: &str) -> Frame {
    try_decode(text).unwrap_or_else(|e| panic!("{text}: {e}"))
}

fn try_decode(text: &str) -> Result<Frame, StrictError> {
    Frame::decode(
        Bytes::copy_from_slice(text.as_bytes()),
        Direction::HostToServer,
        FrameMeta::new(1, Transport::Stdio),
        &Limits::default(),
    )
}

#[test]
fn frame_classifies_request_notification_response_error() {
    let request = decode(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}"#);
    assert_eq!(request.kind(), &Kind::Request);
    assert_eq!(request.id(), Some(&RpcId::Num(1)));
    assert_eq!(request.method(), Some(&Method::ToolsList));
    assert_eq!(request.params(), Some(&json!({})));

    let string_id = decode(r#"{"jsonrpc":"2.0","id":"a","method":"ping"}"#);
    assert_eq!(string_id.kind(), &Kind::Request);
    assert_eq!(string_id.id(), Some(&RpcId::from("a")));

    let notification = decode(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    assert_eq!(notification.kind(), &Kind::Notification);
    assert_eq!(notification.id(), None);
    assert_eq!(notification.method(), Some(&Method::Initialized));

    let response = decode(r#"{"jsonrpc":"2.0","id":7,"result":{"tools":[]}}"#);
    assert_eq!(response.kind(), &Kind::Response);
    assert_eq!(response.id(), Some(&RpcId::Num(7)));
    assert_eq!(response.result(), Some(&json!({"tools": []})));
    assert_eq!(response.method(), None);

    let error = decode(r#"{"jsonrpc":"2.0","id":"x","error":{"code":-32601,"message":"no"}}"#);
    assert_eq!(error.kind(), &Kind::ErrorResponse);
    assert_eq!(error.id(), Some(&RpcId::from("x")));
    assert_eq!(error.error().unwrap()["code"], -32601);

    let batch = decode(r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#);
    assert_eq!(batch.kind(), &Kind::Batch);
}

#[test]
fn frame_encode_clean_returns_identical_bytes() {
    let text = "{ \"method\" :\"tools/call\",\t\"jsonrpc\":\"2.0\" , \"id\":  42,\"params\":{\"z\":1,\"a\":[1, 2 ,3]}}";
    let frame = decode(text);
    assert!(!frame.is_dirty());
    assert_eq!(frame.encode(), Bytes::copy_from_slice(text.as_bytes()));
    assert_eq!(frame.raw().as_ref(), text.as_bytes());
    assert_eq!(frame.dir(), Direction::HostToServer);
    assert_eq!(frame.meta().seq, 1);
    assert_eq!(frame.meta().transport, Transport::Stdio);
}

#[test]
fn frame_with_body_marks_dirty_and_reserializes() {
    let original = decode(
        r#"{"jsonrpc":"2.0", "id":3, "method":"tools/call","params":{"name":"q","arguments":{"z":1,"a":2}}}"#,
    );
    let mut body = original.value().clone();
    body["params"]["arguments"]["limit"] = json!(10);
    let mutated = original.with_body(body);

    assert!(mutated.is_dirty());
    assert!(!original.is_dirty());
    assert_eq!(mutated.raw(), original.raw(), "the ingress bytes are kept");
    assert_eq!(mutated.dir(), original.dir());
    assert_eq!(mutated.meta().seq, original.meta().seq);
    assert_eq!(
        mutated.encode(),
        Bytes::from_static(br#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"q","arguments":{"z":1,"a":2,"limit":10}}}"#),
        "re-serialized compactly with key order preserved"
    );

    // The head is re-derived from the new body.
    let notification =
        original.with_body(json!({"jsonrpc":"2.0","method":"notifications/cancelled"}));
    assert_eq!(notification.kind(), &Kind::Notification);
    assert_eq!(notification.method(), Some(&Method::Cancelled));
    assert_eq!(notification.id(), None);
}

#[test]
fn frame_error_response_with_null_id_is_allowed() {
    let frame = decode(r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"parse"}}"#);
    assert_eq!(frame.kind(), &Kind::ErrorResponse);
    assert_eq!(frame.id(), None);
}

#[test]
fn frame_invalid_shapes_are_kind_invalid() {
    let cases: &[(&str, InvalidReason, Option<RpcId>)] = &[
        (
            r#"{"id":1,"method":"ping"}"#,
            InvalidReason::BadVersion,
            Some(RpcId::Num(1)),
        ),
        (
            r#"{"jsonrpc":"1.0","id":"a","method":"ping"}"#,
            InvalidReason::BadVersion,
            Some(RpcId::from("a")),
        ),
        (
            r#"{"jsonrpc":"2.0","id":1,"result":{},"error":{"code":1,"message":"x"}}"#,
            InvalidReason::ResultAndError,
            Some(RpcId::Num(1)),
        ),
        (
            r#"{"jsonrpc":"2.0","id":1.5,"method":"ping"}"#,
            InvalidReason::BadId(json!(1.5)),
            None,
        ),
        (
            r#"{"jsonrpc":"2.0","id":true,"result":{}}"#,
            InvalidReason::BadId(json!(true)),
            None,
        ),
        (
            r#"{"jsonrpc":"2.0","id":{"k":1},"method":"ping"}"#,
            InvalidReason::BadId(json!({"k":1})),
            None,
        ),
        (
            r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#,
            InvalidReason::BadId(json!(null)),
            None,
        ),
        (
            r#"{"jsonrpc":"2.0","id":null,"result":{}}"#,
            InvalidReason::BadId(json!(null)),
            None,
        ),
        (
            r#"{"jsonrpc":"2.0","id":1,"method":5}"#,
            InvalidReason::Shape,
            Some(RpcId::Num(1)),
        ),
        (
            r#"{"jsonrpc":"2.0","id":1,"method":"ping","result":{}}"#,
            InvalidReason::Shape,
            Some(RpcId::Num(1)),
        ),
        (
            r#"{"jsonrpc":"2.0","result":{}}"#,
            InvalidReason::Shape,
            None,
        ),
        (
            r#"{"jsonrpc":"2.0","error":{"code":1,"message":"x"}}"#,
            InvalidReason::Shape,
            None,
        ),
        (
            r#"{"jsonrpc":"2.0","id":4}"#,
            InvalidReason::Shape,
            Some(RpcId::Num(4)),
        ),
        ("42", InvalidReason::Shape, None),
        (r#""text""#, InvalidReason::Shape, None),
        ("null", InvalidReason::Shape, None),
    ];
    for (text, reason, id) in cases {
        let frame = decode(text);
        assert_eq!(frame.kind(), &Kind::Invalid(reason.clone()), "{text}");
        assert_eq!(frame.id(), id.as_ref(), "{text}");
    }
    // A string method survives on an invalid frame, so the floor can still report it.
    assert_eq!(
        decode(r#"{"id":1,"method":"ping"}"#).method(),
        Some(&Method::Ping)
    );
}

#[test]
fn frame_strict_parse_errors_are_errors() {
    assert!(matches!(
        try_decode(r#"{"jsonrpc":"2.0","id":1,"id":2,"method":"ping"}"#),
        Err(StrictError::DuplicateKey { .. })
    ));
    assert!(matches!(try_decode("{"), Err(StrictError::Syntax { .. })));
}

#[test]
fn frame_from_value_is_clean() {
    let value = json!({"jsonrpc":"2.0","id":"ac~1","method":"tools/list"});
    let frame = Frame::from_value(
        value.clone(),
        Direction::HostToServer,
        FrameMeta::new(9, Transport::Http),
    );
    assert!(!frame.is_dirty());
    assert_eq!(frame.kind(), &Kind::Request);
    assert_eq!(
        frame.encode(),
        Bytes::from(serde_json::to_vec(&value).unwrap())
    );
}
