//! Event normalization: one test per row of plan §8.3.

use std::collections::HashMap;

use ac_proto::{
    AskKind, Direction, Frame, FrameMeta, Limits, Method, ResultType, RpcId, Transport,
    event::{
        AnswerVia, AskVia, ClientAnswer, ClientRequest, Correlation, Event, NoCorrelation,
        Notification, ServerAsk, normalize,
    },
};
use bytes::Bytes;
use serde_json::{Value, json};

fn frame(dir: Direction, value: Value) -> Frame {
    Frame::decode(
        Bytes::from(serde_json::to_vec(&value).unwrap()),
        dir,
        FrameMeta::new(1, Transport::Stdio),
        &Limits::default(),
    )
    .unwrap()
}

#[derive(Default)]
struct FakeCorr {
    requests: HashMap<RpcId, Method>,
    asks: Vec<RpcId>,
}

impl Correlation for FakeCorr {
    fn request_method(&self, id: &RpcId) -> Option<Method> {
        self.requests.get(id).cloned()
    }

    fn is_server_ask(&self, id: &RpcId) -> bool {
        self.asks.contains(id)
    }
}

#[test]
fn normalize_host_request() {
    let f = frame(
        Direction::HostToServer,
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"echo"}}),
    );
    let events = normalize(&f, &NoCorrelation);
    assert_eq!(
        events.as_slice(),
        [Event::ClientRequest(ClientRequest {
            id: &RpcId::Num(1),
            method: &Method::ToolsCall,
            params: Some(&json!({"name":"echo"})),
        })]
    );
    assert_eq!(events[0].method(), Some(&Method::ToolsCall));
}

#[test]
fn normalize_server_result_complete() {
    let corr = FakeCorr {
        requests: HashMap::from([(RpcId::Num(2), Method::ToolsList)]),
        ..FakeCorr::default()
    };
    let f = frame(
        Direction::ServerToHost,
        json!({"jsonrpc":"2.0","id":2,"result":{"tools":[]}}),
    );
    let events = normalize(&f, &corr);
    assert_eq!(events.len(), 1);
    let Event::ServerResult(result) = &events[0] else {
        panic!("{events:?}")
    };
    assert_eq!(result.id, Some(&RpcId::Num(2)));
    assert_eq!(result.for_method, Some(Method::ToolsList));
    assert_eq!(result.result_type, ResultType::Complete);
    assert_eq!(result.result, Some(&json!({"tools":[]})));
    assert_eq!(events[0].method(), Some(&Method::ToolsList));

    let error = frame(
        Direction::ServerToHost,
        json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"x"}}),
    );
    let events = normalize(&error, &corr);
    let Event::ServerResult(result) = &events[0] else {
        panic!()
    };
    assert_eq!(result.id, None);
    assert_eq!(result.for_method, None);
    assert!(result.error.is_some());
}

#[test]
fn normalize_mrtr_input_required() {
    let f = frame(
        Direction::ServerToHost,
        json!({"jsonrpc":"2.0","id":5,"result":{
            "resultType":"input_required",
            "inputRequests":{
                "name":{"method":"elicitation/create","params":{"mode":"form"}},
                "llm":{"method":"sampling/createMessage","params":{"maxTokens":5}}
            },
            "requestState":"rs-1"
        }}),
    );
    let events = normalize(&f, &NoCorrelation);
    assert_eq!(events.len(), 3, "{events:?}");
    let Event::ServerResult(result) = &events[0] else {
        panic!()
    };
    assert_eq!(result.result_type, ResultType::InputRequired);
    assert_eq!(
        events[1],
        Event::ServerRequest(ServerAsk {
            via: AskVia::Mrtr {
                parent_id: &RpcId::Num(5),
                key: "name"
            },
            method: Method::ElicitationCreate,
            kind: Some(AskKind::Elicitation),
            params: Some(&json!({"mode":"form"})),
        })
    );
    let Event::ServerRequest(ask) = &events[2] else {
        panic!()
    };
    assert_eq!(ask.kind, Some(AskKind::Sampling));
    assert!(matches!(ask.via, AskVia::Mrtr { key: "llm", .. }));

    // inputRequests on a complete result are ignored.
    let complete = frame(
        Direction::ServerToHost,
        json!({"jsonrpc":"2.0","id":6,"result":{"inputRequests":{"x":{}}}}),
    );
    assert_eq!(normalize(&complete, &NoCorrelation).len(), 1);
}

#[test]
fn normalize_legacy_server_request() {
    let f = frame(
        Direction::ServerToHost,
        json!({"jsonrpc":"2.0","id":"s1","method":"roots/list"}),
    );
    let events = normalize(&f, &NoCorrelation);
    assert_eq!(
        events.as_slice(),
        [Event::ServerRequest(ServerAsk {
            via: AskVia::Legacy {
                id: &RpcId::from("s1")
            },
            method: Method::RootsList,
            kind: Some(AskKind::Roots),
            params: None,
        })]
    );
    let ping = frame(
        Direction::ServerToHost,
        json!({"jsonrpc":"2.0","id":9,"method":"ping"}),
    );
    let Event::ServerRequest(ask) = &normalize(&ping, &NoCorrelation)[0] else {
        panic!()
    };
    assert_eq!(ask.kind, None, "a server ping is a request but not an ask");
}

#[test]
fn normalize_mrtr_retry_with_input_responses() {
    let f = frame(
        Direction::HostToServer,
        json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{
            "name":"ask",
            "inputResponses":{"name":{"action":"accept","content":{"name":"Ada"}}},
            "requestState":"rs-1"
        }}),
    );
    let events = normalize(&f, &NoCorrelation);
    assert_eq!(events.len(), 2);
    assert!(matches!(events[0], Event::ClientRequest(_)));
    assert_eq!(
        events[1],
        Event::ClientResponse(ClientAnswer {
            via: AnswerVia::Mrtr {
                retry_id: &RpcId::Num(7),
                key: "name"
            },
            result: Some(&json!({"action":"accept","content":{"name":"Ada"}})),
            error: None,
            solicited: true,
        })
    );
}

#[test]
fn normalize_legacy_client_response() {
    let corr = FakeCorr {
        asks: vec![RpcId::from("s1")],
        ..FakeCorr::default()
    };
    let f = frame(
        Direction::HostToServer,
        json!({"jsonrpc":"2.0","id":"s1","result":{"roots":[]}}),
    );
    assert_eq!(
        normalize(&f, &corr).as_slice(),
        [Event::ClientResponse(ClientAnswer {
            via: AnswerVia::Legacy {
                id: Some(&RpcId::from("s1"))
            },
            result: Some(&json!({"roots":[]})),
            error: None,
            solicited: true,
        })]
    );
    // An unsolicited response still yields an event (so the floor can drop it).
    let stray = frame(
        Direction::HostToServer,
        json!({"jsonrpc":"2.0","id":"zz","result":{}}),
    );
    let Event::ClientResponse(answer) = &normalize(&stray, &corr)[0] else {
        panic!()
    };
    assert!(!answer.solicited);
}

#[test]
fn normalize_notification() {
    for dir in [Direction::HostToServer, Direction::ServerToHost] {
        let f = frame(
            dir,
            json!({"jsonrpc":"2.0","method":"notifications/tools/list_changed",
                   "params":{"_meta":{"io.modelcontextprotocol/subscriptionId":"s"}}}),
        );
        assert_eq!(
            normalize(&f, &NoCorrelation).as_slice(),
            [Event::Notification(Notification {
                method: &Method::ToolsListChanged,
                params: Some(&json!({"_meta":{"io.modelcontextprotocol/subscriptionId":"s"}})),
                dir,
            })]
        );
    }
}

#[test]
fn normalize_batch_and_invalid_have_no_events() {
    for value in [
        json!([{"jsonrpc":"2.0","method":"x"}]),
        json!({"id":1,"method":"x"}),
    ] {
        assert!(normalize(&frame(Direction::HostToServer, value), &NoCorrelation).is_empty());
    }
}
