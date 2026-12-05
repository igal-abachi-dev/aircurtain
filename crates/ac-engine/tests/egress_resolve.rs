//! E09-EN02-T04: the optional DNS check (`floor.ssrf.resolve`).

use std::{net::IpAddr, sync::Arc, time::Duration};

use ac_engine::{
    FrameCtx, HoldReason, Outcome, Pipeline, SessionView, Step,
    catalog::CatalogHandle,
    floor::{EgressGuard, EgressPolicy, Resolve, Resolver, egress::LookupFuture},
};
use ac_proto::{Direction, Frame, FrameMeta, Limits, NoCorrelation, Transport};
use bytes::Bytes;
use serde_json::{Value, json};

/// Answers every name with the system's answer for `localhost`.
struct AsLocalhost;

impl Resolver for AsLocalhost {
    fn lookup(&self, _host: String, port: u16) -> LookupFuture {
        Box::pin(async move {
            Ok(tokio::net::lookup_host(("localhost", port))
                .await?
                .map(|a| a.ip())
                .collect())
        })
    }
}

/// A fixed answer, after a delay.
struct Fixed(Vec<IpAddr>, Duration);

impl Resolver for Fixed {
    fn lookup(&self, _host: String, _port: u16) -> LookupFuture {
        let (addrs, delay) = (self.0.clone(), self.1);
        Box::pin(async move {
            tokio::time::sleep(delay).await;
            Ok(addrs)
        })
    }
}

fn policy(resolver: impl Resolver + 'static, resolve: Resolve) -> EgressPolicy {
    EgressPolicy {
        resolve,
        resolver: Arc::new(resolver),
        ..EgressPolicy::default()
    }
}

/// `Ok(None)` forwarded, `Ok(Some(code, message))` denied; `held` says whether it parked.
async fn call(policy: EgressPolicy, args: Value) -> (Option<(i64, String)>, bool) {
    let pipeline = Arc::new(
        Pipeline::builder()
            .add(Arc::new(EgressGuard::new(policy)))
            .build(),
    );
    let cx = FrameCtx::new(
        Arc::new(SessionView::new("s", "srv")),
        CatalogHandle::default(),
    );
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "fetch", "arguments": args}});
    let frame = Frame::decode(
        Bytes::from(body.to_string()),
        Direction::HostToServer,
        FrameMeta::new(1, Transport::Stdio),
        &Limits::default(),
    )
    .unwrap();
    let (outcome, held) = match pipeline.run(cx, frame, &NoCorrelation) {
        Step::Done(outcome) => (outcome, false),
        Step::Parked(parked) => {
            assert_eq!(parked.hold().reason, HoldReason::Async("dns".into()));
            (parked.resume(pipeline.clone()).await, true)
        }
    };
    let result = match outcome {
        Outcome::Reply(f) => Some((
            f.value()["error"]["code"].as_i64().unwrap(),
            f.value()["error"]["message"].as_str().unwrap().to_owned(),
        )),
        Outcome::Forward(_) => None,
        Outcome::Drop => panic!("dropped"),
    };
    (result, held)
}

#[tokio::test]
async fn resolve_blocks_domain_pointing_to_loopback() {
    let url = json!({"url": "http://innocent.example/admin"});
    // Off: a public-looking name passes on literal checks alone.
    let (result, held) = call(policy(AsLocalhost, Resolve::Off), url.clone()).await;
    assert_eq!(result, None);
    assert!(!held);
    // On: the name resolves (like localhost) to loopback, so the call is denied.
    let (result, held) = call(policy(AsLocalhost, Resolve::All), url.clone()).await;
    assert!(held);
    let (code, message) = result.expect("denied");
    assert_eq!(code, -32015);
    assert!(
        message.contains("innocent.example resolves to a loopback"),
        "{message}"
    );
    assert!(message.contains("argument /url"), "{message}");
    // Only for the listed tools.
    let (result, _) = call(
        policy(AsLocalhost, Resolve::Tools(vec!["other".into()])),
        url.clone(),
    )
    .await;
    assert_eq!(result, None);
    let (result, _) = call(
        policy(AsLocalhost, Resolve::Tools(vec!["fetch".into()])),
        url,
    )
    .await;
    assert!(result.is_some());
    // A public answer passes; an allowlisted private answer too.
    let public = Fixed(vec!["93.184.216.34".parse().unwrap()], Duration::ZERO);
    let (result, held) = call(
        policy(public, Resolve::All),
        json!({"u": "https://ok.example"}),
    )
    .await;
    assert_eq!(result, None);
    assert!(held);
    let mut allowed = policy(
        Fixed(vec!["10.1.2.3".parse().unwrap()], Duration::ZERO),
        Resolve::All,
    );
    allowed.allow_nets.push("10.0.0.0/8".parse().unwrap());
    assert_eq!(
        call(allowed, json!({"u": "https://intranet.example"}))
            .await
            .0,
        None
    );
    // Address literals need no lookup.
    let (result, held) = call(
        policy(AsLocalhost, Resolve::All),
        json!({"u": "https://93.184.216.34/"}),
    )
    .await;
    assert_eq!(result, None);
    assert!(!held);
}

#[tokio::test]
async fn resolve_timeout_denies() {
    let mut slow = policy(
        Fixed(
            vec!["93.184.216.34".parse().unwrap()],
            Duration::from_secs(30),
        ),
        Resolve::All,
    );
    slow.resolve_timeout = Duration::from_millis(100);
    let started = std::time::Instant::now();
    let (result, held) = call(slow, json!({"url": "https://slow.example"})).await;
    assert!(held);
    let (code, message) = result.expect("denied on timeout");
    assert_eq!(code, -32015);
    assert!(message.contains("longer than 100 ms"), "{message}");
    assert!(started.elapsed() < Duration::from_secs(5));
}
