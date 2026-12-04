//! `NdjsonCodec`: line splitting, CRLF, blank lines, size cap with resync, encoding.

use ac_proto::codec::ndjson::{Line, NdjsonCodec, NdjsonError};
use bytes::{Bytes, BytesMut};
use proptest::prelude::*;
use tokio_util::codec::{Decoder, Encoder};

/// Feeds `chunks` one at a time, then signals EOF; returns every decoded line.
fn decode_chunks(codec: &mut NdjsonCodec, chunks: &[&[u8]]) -> Vec<Line> {
    let mut buf = BytesMut::new();
    let mut out = Vec::new();
    for chunk in chunks {
        buf.extend_from_slice(chunk);
        while let Some(line) = codec.decode(&mut buf).unwrap() {
            out.push(line);
        }
    }
    while let Some(line) = codec.decode_eof(&mut buf).unwrap() {
        out.push(line);
    }
    out
}

fn data(text: &str) -> Line {
    Line::Data(Bytes::copy_from_slice(text.as_bytes()))
}

#[test]
fn ndjson_splits_lines() {
    let lines = decode_chunks(
        &mut NdjsonCodec::new(1024),
        &[b"{\"a\":1}\n{\"b\":2}\n{\"c\":"],
    );
    assert_eq!(
        lines,
        [data("{\"a\":1}"), data("{\"b\":2}"), data("{\"c\":")]
    );
}

#[test]
fn ndjson_tolerates_crlf() {
    let lines = decode_chunks(
        &mut NdjsonCodec::new(1024),
        &[b"one\r\ntwo\r", b"\nthree\r\n"],
    );
    assert_eq!(lines, [data("one"), data("two"), data("three")]);
}

#[test]
fn ndjson_skips_blank_lines() {
    let lines = decode_chunks(&mut NdjsonCodec::new(1024), &[b"\n\r\na\n\n\nb\n\r\n"]);
    assert_eq!(lines, [data("a"), data("b")]);
}

#[test]
fn ndjson_oversize_emits_once_then_resyncs() {
    // Whole oversize line in the buffer.
    let lines = decode_chunks(&mut NdjsonCodec::new(4), &[b"ok\n0123456789\nfine\n"]);
    assert_eq!(
        lines,
        [data("ok"), Line::Oversize { len: 10 }, data("fine")]
    );

    // Oversize line arriving in pieces: one Oversize, then discard up to the newline.
    let mut codec = NdjsonCodec::new(4);
    let lines = decode_chunks(&mut codec, &[b"012345", b"6789", b"abc", b"\nnext\n"]);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(matches!(lines[0], Line::Oversize { .. }));
    assert_eq!(lines[1], data("next"));

    // A line of exactly the cap is fine, even with CRLF split across reads.
    let lines = decode_chunks(&mut NdjsonCodec::new(4), &[b"abcd\r", b"\n"]);
    assert_eq!(lines, [data("abcd")]);

    // An oversize tail at EOF is reported, a discarded tail is not.
    assert_eq!(
        decode_chunks(&mut NdjsonCodec::new(4), &[b"abcdef"]),
        [Line::Oversize { len: 6 }]
    );
}

#[test]
fn ndjson_encoder_rejects_embedded_newline() {
    let mut codec = NdjsonCodec::new(1024);
    let mut dst = BytesMut::new();
    codec
        .encode(Bytes::from_static(b"{\"a\":1}"), &mut dst)
        .unwrap();
    assert_eq!(&dst[..], b"{\"a\":1}\n");
    let error = codec
        .encode(Bytes::from_static(b"{\"a\":\n1}"), &mut dst)
        .unwrap_err();
    assert!(matches!(error, NdjsonError::EmbeddedNewline));
    assert_eq!(&dst[..], b"{\"a\":1}\n", "nothing written on error");
}

/// Oversize lengths depend on chunking; compare them as equal.
fn normalize(lines: Vec<Line>) -> Vec<Line> {
    lines
        .into_iter()
        .map(|line| match line {
            Line::Oversize { .. } => Line::Oversize { len: 0 },
            data => data,
        })
        .collect()
}

fn arb_stream() -> impl Strategy<Value = Vec<u8>> {
    let line = prop_oneof![
        "[a-z{}\":,0-9 ]{0,12}", // within the cap of 16, or blank
        "[a-z]{17,40}",          // oversize
    ];
    let ending = prop_oneof![Just("\n"), Just("\r\n")];
    prop::collection::vec((line, ending), 0..12).prop_map(|parts| {
        parts
            .into_iter()
            .flat_map(|(line, end)| format!("{line}{end}").into_bytes())
            .collect()
    })
}

proptest! {
    #[test]
    fn ndjson_arbitrary_chunking_same_lines(
        stream in arb_stream(),
        cuts in prop::collection::vec(any::<prop::sample::Index>(), 0..10),
    ) {
        let whole = decode_chunks(&mut NdjsonCodec::new(16), &[&stream]);
        let mut points: Vec<usize> = cuts.iter().map(|c| c.index(stream.len() + 1)).collect();
        points.sort_unstable();
        let mut chunks = Vec::new();
        let mut last = 0;
        for point in points {
            chunks.push(&stream[last..point]);
            last = point;
        }
        chunks.push(&stream[last..]);
        let pieces = decode_chunks(&mut NdjsonCodec::new(16), &chunks);
        prop_assert_eq!(normalize(pieces), normalize(whole));
    }
}
