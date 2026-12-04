//! SSE decoder and encoder.

use ac_proto::codec::sse::{SseDecoder, SseItem, encode_comment, encode_event};
use bytes::{Bytes, BytesMut};
use proptest::prelude::*;
use tokio_util::codec::Decoder;

fn decode_chunks(decoder: &mut SseDecoder, chunks: &[&[u8]]) -> Vec<SseItem> {
    let mut buf = BytesMut::new();
    let mut out = Vec::new();
    for chunk in chunks {
        buf.extend_from_slice(chunk);
        while let Some(item) = decoder.decode(&mut buf).unwrap() {
            out.push(item);
        }
    }
    while let Some(item) = decoder.decode_eof(&mut buf).unwrap() {
        out.push(item);
    }
    out
}

fn decode_all(input: &[u8]) -> Vec<SseItem> {
    decode_chunks(&mut SseDecoder::new(1024), &[input])
}

fn event(data: &str, id: Option<&str>, name: Option<&str>) -> SseItem {
    SseItem::Event {
        event: name.map(str::to_owned),
        data: Bytes::copy_from_slice(data.as_bytes()),
        id: id.map(str::to_owned),
    }
}

#[test]
fn sse_parses_multiline_data() {
    let items = decode_all(b"event: message\nid: 7\ndata: {\"a\":\ndata:1}\n\ndata: second\n\n");
    assert_eq!(
        items,
        [
            event("{\"a\":\n1}", Some("7"), Some("message")),
            event("second", None, None)
        ]
    );
    // Only one leading space is stripped; a missing value is an empty string.
    assert_eq!(
        decode_all(b"data:  two spaces\n\n"),
        [event(" two spaces", None, None)]
    );
    assert_eq!(decode_all(b"data\n\n"), [event("", None, None)]);
    // Events without data aren't dispatched; unknown fields and retry are ignored.
    assert_eq!(
        decode_all(b"event: x\nid: 1\n\nretry: 5\nfoo: bar\ndata: y\n\n"),
        [event("y", None, None)]
    );
}

#[test]
fn sse_handles_crlf_and_cr() {
    let expected = [event("a", None, None), event("b", Some("2"), None)];
    assert_eq!(
        decode_all(b"data: a\r\n\r\nid: 2\r\ndata: b\r\n\r\n"),
        expected
    );
    assert_eq!(decode_all(b"data: a\r\rid: 2\rdata: b\r\r"), expected);
    // A CRLF split across reads is still one line ending.
    let split = decode_chunks(&mut SseDecoder::new(1024), &[b"data: a\r", b"\n\r", b"\n"]);
    assert_eq!(split, [event("a", None, None)]);
    // A leading BOM is stripped, even when split.
    let bom = decode_chunks(
        &mut SseDecoder::new(1024),
        &[b"\xEF\xBB", b"\xBFdata: x\n\n"],
    );
    assert_eq!(bom, [event("x", None, None)]);
}

#[test]
fn sse_comment_is_item() {
    let items = decode_all(b": keep-alive\n:\ndata: z\n\n");
    assert_eq!(
        items,
        [
            SseItem::Comment(" keep-alive".into()),
            SseItem::Comment(String::new()),
            event("z", None, None)
        ]
    );
}

#[test]
fn sse_oversize_skips_event() {
    // Accumulated lines exceed the cap: one Oversize, the rest of the event is skipped.
    let items = decode_chunks(
        &mut SseDecoder::new(16),
        &[b"data: 0123456789\ndata: 0123456789\ndata: more\n\ndata: ok\n\n"],
    );
    assert_eq!(items, [SseItem::Oversize, event("ok", None, None)]);

    // One huge unterminated line, fed in pieces.
    let items = decode_chunks(
        &mut SseDecoder::new(16),
        &[
            b"data: 01234567",
            b"89abcdefghijk",
            b"lmnop\ndata: tail\n",
            b"\ndata: next\n\n",
        ],
    );
    assert_eq!(items, [SseItem::Oversize, event("next", None, None)]);

    // An incomplete event at EOF is dropped.
    assert_eq!(decode_all(b"data: partial\n"), []);
}

#[test]
fn sse_encoder_shapes() {
    assert_eq!(
        &encode_event(b"a\nb", Some("1"), Some("message"))[..],
        b"event: message\nid: 1\ndata: a\ndata: b\n\n"
    );
    assert_eq!(&encode_comment("ping")[..], b":ping\n\n");
}

proptest! {
    #[test]
    fn sse_roundtrip_encoder_decoder(
        events in prop::collection::vec(
            (
                "[^\r\n]{0,40}(\n[^\r\n]{0,20}){0,3}",
                prop::option::of("[a-zA-Z0-9~_-]{1,12}"),
                prop::option::of("[a-z]{1,8}"),
                prop::option::of("[a-z -]{0,10}"),
            ),
            0..6,
        ),
        cut in any::<prop::sample::Index>(),
    ) {
        let mut stream = Vec::new();
        let mut expected = Vec::new();
        for (data, id, name, comment) in &events {
            if let Some(comment) = comment {
                stream.extend_from_slice(&encode_comment(comment));
                expected.push(SseItem::Comment(comment.clone()));
            }
            stream.extend_from_slice(&encode_event(data.as_bytes(), id.as_deref(), name.as_deref()));
            expected.push(event(data, id.as_deref(), name.as_deref()));
        }
        prop_assert_eq!(&decode_chunks(&mut SseDecoder::new(1 << 20), &[&stream]), &expected);
        let at = cut.index(stream.len() + 1);
        let (head, tail) = stream.split_at(at);
        prop_assert_eq!(&decode_chunks(&mut SseDecoder::new(1 << 20), &[head, tail]), &expected);
    }
}
