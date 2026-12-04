//! `IdMux` routing.

use std::{collections::HashSet, sync::Arc, time::Instant};

use ac_engine::PendingRequest;
use ac_proto::{Correlation, Method, RpcId};
use ac_proxy::mux::{AskSummary, IdMux, MuxError, Route};
use proptest::prelude::*;
use tokio::sync::oneshot;

fn req(method: Method) -> PendingRequest {
    PendingRequest {
        method,
        name: None,
        args_digest: [0; 32],
        started_at: Instant::now(),
        synthetic: false,
        cursor: None,
    }
}

fn s(text: &str) -> RpcId {
    RpcId::Str(Arc::from(text))
}

#[test]
fn host_ids_pass_through_untouched() {
    let mut mux = IdMux::with_salt(7);
    for id in [RpcId::Num(1), s("1"), s("abc"), RpcId::Num(-5)] {
        mux.register_host(id.clone(), req(Method::ToolsCall))
            .unwrap();
        assert_eq!(mux.request_method(&id), Some(Method::ToolsCall));
    }
    assert_eq!(mux.inflight(), 4);
    // `1` and `"1"` are different ids, and each routes back as itself.
    assert!(matches!(mux.route_response(&RpcId::Num(1)), Route::Host(_)));
    assert!(matches!(mux.route_response(&s("1")), Route::Host(_)));
    assert_eq!(mux.inflight(), 2);
}

#[test]
fn synthetic_ids_unique_and_prefixed() {
    let mut mux = IdMux::with_salt(0xab);
    // The host already uses what would be the first synthetic id.
    mux.register_host(s("ac~000000ab~1"), req(Method::Ping))
        .unwrap();
    let mut seen = HashSet::new();
    for _ in 0..100 {
        let id = mux.register_synthetic(req(Method::ToolsList), oneshot::channel().0);
        let RpcId::Str(text) = &id else { panic!() };
        assert!(text.starts_with("ac~000000ab~"), "{text}");
        assert_ne!(&**text, "ac~000000ab~1", "skips ids the host has in flight");
        assert!(mux.is_synthetic_id(&id));
        assert!(seen.insert(id));
    }
    let token = mux.mint_progress_token(s("ac~000000ab~2"));
    assert!(token.starts_with("ac~p~000000ab~"));
    assert_eq!(
        mux.progress_route(&token).unwrap().owner,
        s("ac~000000ab~2")
    );
}

#[test]
fn duplicate_host_id_rejected() {
    let mut mux = IdMux::with_salt(1);
    mux.register_host(RpcId::Num(9), req(Method::ToolsCall))
        .unwrap();
    assert_eq!(
        mux.register_host(RpcId::Num(9), req(Method::ToolsCall)),
        Err(MuxError::Duplicate(RpcId::Num(9)))
    );
    // A host id that collides with one of our in-flight synthetic ids is refused too.
    let synthetic = mux.register_synthetic(req(Method::ToolsList), oneshot::channel().0);
    assert!(
        mux.register_host(synthetic, req(Method::ToolsCall))
            .is_err()
    );
    // Once answered, the id may be used again.
    assert!(matches!(mux.route_response(&RpcId::Num(9)), Route::Host(_)));
    mux.register_host(RpcId::Num(9), req(Method::ToolsCall))
        .unwrap();
}

#[test]
fn unsolicited_response_detected() {
    let mut mux = IdMux::with_salt(1);
    assert!(matches!(
        mux.route_response(&RpcId::Num(3)),
        Route::Unsolicited
    ));
    mux.register_host(RpcId::Num(3), req(Method::ToolsCall))
        .unwrap();
    assert!(matches!(mux.route_response(&RpcId::Num(3)), Route::Host(_)));
    assert!(
        matches!(mux.route_response(&RpcId::Num(3)), Route::Unsolicited),
        "a duplicate response"
    );
    // Server asks and host answers.
    mux.register_server_ask(
        s("srv-1"),
        AskSummary {
            method: Method::SamplingCreateMessage,
            started_at: Instant::now(),
        },
    );
    assert!(mux.is_server_ask(&s("srv-1")));
    assert!(mux.route_client_answer(&s("srv-1")).is_some());
    assert!(mux.route_client_answer(&s("srv-1")).is_none());
    // Cancel keeps a host request routable (late responses are forwarded) but marks it.
    mux.register_host(RpcId::Num(4), req(Method::ToolsCall))
        .unwrap();
    assert!(mux.cancel(&RpcId::Num(4)));
    assert!(matches!(mux.route_response(&RpcId::Num(4)), Route::Host(_)));
    assert!(mux.take_cancelled(&RpcId::Num(4)));
    assert!(!mux.cancel(&RpcId::Num(77)));
}

#[derive(Clone, Debug)]
enum Op {
    Host(i64),
    HostStr(u8),
    Synthetic,
    Respond(usize),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (0..20_i64).prop_map(Op::Host),
        (0..8_u8).prop_map(Op::HostStr),
        Just(Op::Synthetic),
        (0..64_usize).prop_map(Op::Respond),
    ]
}

proptest! {
    #[test]
    fn no_synthetic_response_routes_to_host(ops in proptest::collection::vec(op(), 1..200)) {
        let mut mux = IdMux::with_salt(0x5a17);
        let mut issued: Vec<RpcId> = Vec::new();
        let mut synthetic: HashSet<RpcId> = HashSet::new();
        let mut host: HashSet<RpcId> = HashSet::new();
        for op in ops {
            match op {
                Op::Host(n) => {
                    let id = RpcId::Num(n);
                    if mux.register_host(id.clone(), req(Method::ToolsCall)).is_ok() {
                        host.insert(id.clone());
                        issued.push(id);
                    }
                }
                // Hostile hosts guess synthetic-looking ids.
                Op::HostStr(n) => {
                    let id = s(&format!("ac~00005a17~{n}"));
                    if mux.register_host(id.clone(), req(Method::ToolsCall)).is_ok() {
                        prop_assert!(!synthetic.contains(&id));
                        host.insert(id.clone());
                        issued.push(id);
                    }
                }
                Op::Synthetic => {
                    let id = mux.register_synthetic(req(Method::ToolsList), oneshot::channel().0);
                    prop_assert!(!host.contains(&id), "a synthetic id never shadows a host id");
                    synthetic.insert(id.clone());
                    issued.push(id);
                }
                Op::Respond(i) => {
                    let Some(id) = issued.get(i % issued.len().max(1)).cloned() else { continue };
                    match mux.route_response(&id) {
                        Route::Host(_) => {
                            prop_assert!(!synthetic.contains(&id), "synthetic {id:?} routed to the host");
                            prop_assert!(host.remove(&id));
                        }
                        Route::Synthetic(..) => {
                            prop_assert!(synthetic.remove(&id));
                        }
                        Route::Unsolicited => {
                            prop_assert!(!host.contains(&id) && !synthetic.contains(&id));
                        }
                    }
                }
            }
        }
    }
}
