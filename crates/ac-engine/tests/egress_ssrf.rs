//! E09-EN02-T02: literal SSRF checks (plan §9.1 EgressGuard, §10 #14).

use std::sync::Arc;

use ac_engine::{
    FrameCtx, Outcome, Pipeline, SessionView, Step,
    catalog::{CatalogHandle, ItemKind},
    floor::{EgressGuard, EgressPolicy},
    netclass::{HostClass, is_public_host},
};
use ac_proto::{Direction, Frame, FrameMeta, Limits, NoCorrelation, Transport};
use bytes::Bytes;
use serde_json::{Value, json};

fn call(guard: EgressGuard, catalog: &CatalogHandle, args: Value) -> Option<(i64, String)> {
    let pipeline = Pipeline::builder().add(Arc::new(guard)).build();
    let cx = FrameCtx::new(Arc::new(SessionView::new("s", "srv")), catalog.clone());
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "fetch", "arguments": args}});
    let frame = Frame::decode(
        Bytes::from(body.to_string()),
        Direction::HostToServer,
        FrameMeta::new(1, Transport::Stdio),
        &Limits::default(),
    )
    .unwrap();
    let Step::Done(outcome) = pipeline.run(cx, frame, &NoCorrelation) else {
        panic!("parked")
    };
    match outcome {
        Outcome::Reply(f) => Some((
            f.value()["error"]["code"].as_i64().unwrap(),
            f.value()["error"]["message"].as_str().unwrap().to_owned(),
        )),
        Outcome::Forward(_) => None,
        Outcome::Drop => panic!("dropped"),
    }
}

#[test]
fn ssrf_literal_table() {
    let catalog = CatalogHandle::default();
    let blocked = [
        "http://2130706433/",
        "http://0x7f.0.0.1/",
        "http://[::ffff:127.0.0.1]/",
        "http://169.254.169.254/latest",
        "http://[fd00:ec2::254]/",
        "http://localhost./",
        "http://foo.localhost/",
        "http://10.0.0.1",
        "http://[fe80::1]",
        "HTTPS://LOCALHOST:8443/x",
        "ws://192.168.1.1/socket",
        "ftp://0.0.0.0/",
        "http://100.64.0.1/",
        "http://metadata.google.internal/computeMetadata/v1/",
    ];
    for url in blocked {
        let denied = call(EgressGuard::default(), &catalog, json!({"url": url}));
        let (code, message) = denied.unwrap_or_else(|| panic!("{url} was allowed"));
        assert_eq!(code, -32015, "{url}");
        assert!(message.contains("argument /url"), "{message}");
    }
    for url in [
        "https://example.com",
        "http://93.184.216.34/",
        "https://[2606:4700::1111]/",
    ] {
        assert_eq!(
            call(EgressGuard::default(), &catalog, json!({"url": url})),
            None,
            "{url}"
        );
    }
    // Nested and in arrays; the path names the argument.
    let (_, message) = call(
        EgressGuard::default(),
        &catalog,
        json!({"targets": [{"href": "https://ok.example"}, {"href": "http://127.1/"}]}),
    )
    .unwrap();
    assert!(message.contains("/targets/1/href"), "{message}");
    assert!(message.contains("loopback"), "{message}");
    // Plain text mentioning a host is not a URL; a file URL has no host.
    assert_eq!(
        call(
            EgressGuard::default(),
            &catalog,
            json!({"q": "localhost is slow", "f": "file:///etc/passwd"})
        ),
        None
    );
    // Literal classification helpers.
    assert!(is_public_host("example.com"));
    assert!(!is_public_host("127.0.0.1"));
    assert!(!is_public_host("::1"));
    assert_eq!(
        ac_engine::netclass::classify_v6("64:ff9b::a00:1".parse().unwrap()),
        HostClass::Private,
        "NAT64 of 10.0.0.1"
    );
}

#[test]
fn ssrf_schema_uri_format_checks_any_scheme() {
    let catalog = CatalogHandle::default();
    catalog.write().commit_page(
        ItemKind::Tool,
        &[
            json!({"name": "fetch", "inputSchema": {"type": "object", "properties": {
                "src": {"type": "string", "format": "uri"},
                "list": {"type": "array", "items": {"type": "string", "format": "uri"}}
            }}}),
        ],
        true,
        true,
    );
    // gopher isn't a checked scheme for free text, but the schema says it's a URI.
    assert!(
        call(
            EgressGuard::default(),
            &catalog,
            json!({"src": "gopher://127.0.0.1:25/"})
        )
        .is_some()
    );
    assert!(
        call(
            EgressGuard::default(),
            &catalog,
            json!({"list": ["redis://10.1.2.3/"]})
        )
        .is_some()
    );
    assert_eq!(
        call(
            EgressGuard::default(),
            &catalog,
            json!({"other": "gopher://127.0.0.1/"})
        ),
        None
    );
}

#[test]
fn ssrf_allow_private_net_flag() {
    let catalog = CatalogHandle::default();
    let policy = EgressPolicy::from_cidrs(["10.0.0.0/8", "127.0.0.1"]).unwrap();
    let guard = || EgressGuard::new(policy.clone());
    assert_eq!(
        call(guard(), &catalog, json!({"url": "http://10.20.30.40/"})),
        None
    );
    assert_eq!(
        call(guard(), &catalog, json!({"url": "http://127.0.0.1:8080/"})),
        None
    );
    assert_eq!(
        call(
            guard(),
            &catalog,
            json!({"url": "http://[::ffff:10.0.0.1]/"})
        ),
        None,
        "mapped v4"
    );
    assert!(
        call(guard(), &catalog, json!({"url": "http://127.0.0.2/"})).is_some(),
        "only that address"
    );
    assert!(call(guard(), &catalog, json!({"url": "http://192.168.0.1/"})).is_some());
    assert!(call(guard(), &catalog, json!({"url": "http://169.254.169.254/"})).is_some());
    let mut named = EgressPolicy::default();
    named.allow_hosts.push("localhost".into());
    assert_eq!(
        call(
            EgressGuard::new(named),
            &catalog,
            json!({"url": "http://LOCALHOST./"})
        ),
        None
    );
    assert!(EgressPolicy::from_cidrs(["not-a-net"]).is_err());
}
