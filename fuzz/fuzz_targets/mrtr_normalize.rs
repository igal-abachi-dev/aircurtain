//! Modern-era (MRTR) asks and answers must never panic the normalizer or the ask helpers.
//! The input is used as the `inputRequests` of an `input_required` result (server to
//! host) and as the `inputResponses` of a retried request (host to server).
#![no_main]

use ac_engine::policy::{roots_filter, server_ask};
use ac_proto::{
    Correlation, Direction, Event, Frame, FrameMeta, Limits, Method, RpcId, Transport, normalize,
};
use bytes::Bytes;
use libfuzzer_sys::fuzz_target;
use serde_json::{Value, json};

/// Every id is a pending `tools/call` and a pending ask.
struct Pending;

impl Correlation for Pending {
    fn request_method(&self, _id: &RpcId) -> Option<Method> {
        Some(Method::ToolsCall)
    }

    fn is_server_ask(&self, _id: &RpcId) -> bool {
        true
    }
}

fn run(body: Value, dir: Direction) {
    let Ok(raw) = serde_json::to_vec(&body) else {
        return;
    };
    let meta = FrameMeta::new(0, Transport::Http);
    let Ok(frame) = Frame::decode(Bytes::from(raw), dir, meta, &Limits::default()) else {
        return;
    };
    for event in normalize(&frame, &Pending).iter() {
        match event {
            Event::ServerRequest(ask) => {
                let _ = server_ask::credential_fields(ask.params);
                if let Some(roots) = ask
                    .params
                    .and_then(|p| p.get("roots"))
                    .and_then(Value::as_array)
                {
                    for uri in roots.iter().filter_map(|r| r.get("uri")?.as_str()) {
                        let _ = roots_filter::root_path(uri);
                        let _ = roots_filter::root_exposed(uri, &["file:///C:/work"]);
                    }
                }
            }
            Event::ClientResponse(answer) => {
                if let Some(roots) = answer
                    .result
                    .and_then(|r| r.get("roots"))
                    .and_then(Value::as_array)
                {
                    for uri in roots.iter().filter_map(|r| r.get("uri")?.as_str()) {
                        let _ = roots_filter::root_exposed(uri, &["file:///C:/work"]);
                    }
                }
            }
            _ => {}
        }
    }
}

fuzz_target!(|data: &[u8]| {
    let Ok(value) = serde_json::from_slice::<Value>(data) else {
        return;
    };
    run(
        json!({"jsonrpc": "2.0", "id": 1, "result": {
            "resultType": "input_required", "inputRequests": value.clone()}}),
        Direction::ServerToHost,
    );
    run(
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
            "name": "t", "arguments": {}, "inputResponses": value.clone()}}),
        Direction::HostToServer,
    );
    run(value, Direction::ServerToHost);
});
