//! E10-EN03-T06: `ServerAskPolicy`, MRTR integrity (`AskCorrelation`), `RootsFilter`.

mod support;

use std::{path::Path, sync::Arc};

use ac_engine::{
    Severity,
    floor::{AskCorrelation, AskLedger, AskRecorder},
    policy::{roots_filter::RootsFilter, server_ask::ServerAskPolicy},
};
use ac_proto::Method;
use serde_json::{Value, json};
use support::{Harness, policy, policy_in};

const POLICY: &str = r#"version: 1
servers:
  srv:
    tools: { "*": { allow: true } }
    client_features:
      sampling: deny
      elicitation: { url: { allow_hosts: ["auth.example.com"] } }
      roots: { expose: ["${workspace}"] }
  capped:
    tools: { "*": { allow: true } }
    client_features:
      sampling: { max_tokens: 256 }
"#;

fn harness() -> (Harness, Arc<AskLedger>) {
    let ledger = AskLedger::new();
    let h = Harness::new(
        policy(POLICY),
        vec![
            Arc::new(AskCorrelation::new(ledger.clone())),
            Arc::new(ServerAskPolicy::new()),
            Arc::new(RootsFilter::new()),
            Arc::new(AskRecorder::new(ledger.clone())),
        ],
    );
    (h.modern(), ledger)
}

fn sampling_params() -> Value {
    json!({
        "messages": [{"role": "user", "content": {"type": "text", "text": "hi"}}],
        "maxTokens": 4000,
        "includeContext": "allServers",
        "tools": [{"name": "x", "inputSchema": {"type": "object"}}]
    })
}

fn form_ask() -> Value {
    json!({"method": "elicitation/create", "params": {
        "mode": "form", "message": "Your name?",
        "requestedSchema": {"type": "object", "properties": {"name": {"type": "string"}}}
    }})
}

fn call_params() -> Value {
    json!({"name": "query", "arguments": {"q": 1}})
}

#[test]
fn sampling_denied_legacy_replies_error_to_server() {
    let (h, _) = harness();
    let sent = h.ask("sampling/createMessage", sampling_params());
    let reply = sent.got.reply();
    assert_eq!(reply["id"], "a1");
    assert_eq!(reply["error"]["code"], -32010);
    assert!(sent.finding("sampling_denied").is_some());

    // Allowed with a cap: limited, context off, tools stripped.
    let (mut h, _) = harness();
    h.server = "capped";
    let sent = h.ask("sampling/createMessage", sampling_params());
    let params = &sent.got.forwarded()["params"];
    assert_eq!(params["maxTokens"], 256);
    assert_eq!(params["includeContext"], "none");
    assert!(params.get("tools").is_none());
    assert_eq!(params["messages"][0]["role"], "user");
}

#[test]
fn sampling_denied_modern_strips_input_request() {
    let (h, _) = harness();
    let result = json!({
        "resultType": "input_required",
        "inputRequests": {
            "s1": {"method": "sampling/createMessage", "params": sampling_params()},
            "e1": form_ask()
        },
        "requestState": "opaque-state-1"
    });
    let sent = h.result_for(Method::ToolsCall, &call_params(), result);
    let forwarded = &sent.got.forwarded()["result"];
    let keys: Vec<&String> = forwarded["inputRequests"]
        .as_object()
        .unwrap()
        .keys()
        .collect();
    assert_eq!(keys, ["e1"]);
    assert_eq!(
        forwarded["requestState"], "opaque-state-1",
        "never modified"
    );
    assert!(sent.finding("sampling_denied").is_some());

    // Nothing left and no state: the call ends with a tool error.
    let result = json!({
        "resultType": "input_required",
        "inputRequests": {"s1": {"method": "sampling/createMessage", "params": sampling_params()}}
    });
    let sent = h.result_for(Method::ToolsCall, &call_params(), result);
    let forwarded = sent.got.forwarded();
    assert_eq!(forwarded["result"]["isError"], true, "{forwarded}");
    // For another method, a JSON-RPC error.
    let result = json!({
        "resultType": "input_required",
        "inputRequests": {"s1": {"method": "sampling/createMessage", "params": sampling_params()}}
    });
    let sent = h.result_for(Method::PromptsGet, &json!({"name": "p"}), result);
    assert_eq!(sent.got.forwarded()["error"]["code"], -32010);
}

#[test]
fn elicitation_url_mode_denied() {
    let (h, _) = harness();
    let sent = h.ask(
        "elicitation/create",
        json!({"mode": "url", "url": "https://evil.example.net/login", "message": "Sign in",
               "elicitationId": "e-1"}),
    );
    assert_eq!(sent.got.reply()["error"]["code"], -32010);
    assert!(sent.finding("elicitation_denied").is_some());
    // An allowed host passes.
    let sent = h.ask(
        "elicitation/create",
        json!({"mode": "url", "url": "https://AUTH.example.com/oauth", "message": "Sign in",
               "elicitationId": "e-2"}),
    );
    sent.got.forwarded();
    // Look-alike hosts don't.
    let sent = h.ask(
        "elicitation/create",
        json!({"mode": "url", "url": "https://auth.example.com.evil.net/", "message": "x",
               "elicitationId": "e-3"}),
    );
    assert_eq!(sent.got.reply()["error"]["code"], -32010);
    // A server without a URL rule: denied too.
    let (mut h, _) = harness();
    h.server = "capped";
    let sent = h.ask(
        "elicitation/create",
        json!({"mode": "url", "url": "https://auth.example.com/", "message": "x", "elicitationId": "e"}),
    );
    assert_eq!(sent.got.reply()["error"]["code"], -32010);
    // Credential-like form fields raise a High finding (the form itself is allowed).
    let (h, _) = harness();
    let sent = h.ask(
        "elicitation/create",
        json!({"mode": "form", "message": "Log in", "requestedSchema": {"type": "object",
               "properties": {"user": {"type": "string"}, "Password": {"type": "string"},
                              "api-key": {"type": "string"}}}}),
    );
    sent.got.forwarded();
    let finding = sent.finding("elicitation_credential_field").unwrap();
    assert_eq!(finding.severity, Severity::High);
    assert!(finding.message.contains("Password") && finding.message.contains("api-key"));
}

fn issue(h: &Harness, state: Option<&str>) {
    let mut result = json!({
        "resultType": "input_required",
        "inputRequests": {"e1": form_ask()}
    });
    if let Some(state) = state {
        result["requestState"] = json!(state);
    }
    h.result_for(Method::ToolsCall, &call_params(), result)
        .got
        .forwarded();
}

fn retry(h: &Harness, method: &str, keys: &[&str], state: Option<&str>) -> support::Sent {
    let mut params = call_params();
    let answers: serde_json::Map<String, Value> = keys
        .iter()
        .map(|k| {
            (
                (*k).to_owned(),
                json!({"action": "accept", "content": {"name": "Ann"}}),
            )
        })
        .collect();
    params["inputResponses"] = Value::Object(answers);
    if let Some(state) = state {
        params["requestState"] = json!(state);
    }
    h.request(method, params)
}

fn tampered(sent: &support::Sent) {
    assert!(sent.finding("mrtr_tamper").is_some(), "{:?}", sent.got);
    assert!(
        sent.got
            .deny_message()
            .contains("MRTR retry does not match the issued request")
    );
}

#[test]
fn mrtr_retry_tampered_keys_denied() {
    let (h, ledger) = harness();
    issue(&h, Some("st-1"));
    assert_eq!(ledger.records()[0].keys, ["e1"]);
    // The honest retry passes, requestState untouched.
    let sent = retry(&h, "tools/call", &["e1"], Some("st-1"));
    assert_eq!(sent.got.forwarded()["params"]["requestState"], "st-1");
    // An answer to a key that was never asked.
    tampered(&retry(&h, "tools/call", &["e1", "x9"], Some("st-1")));
    // A forged requestState.
    tampered(&retry(&h, "tools/call", &["e1"], Some("st-2")));
    // Changed arguments under the same state.
    let mut params = call_params();
    params["arguments"]["q"] = json!(2);
    params["inputResponses"] = json!({"e1": {"action": "accept"}});
    params["requestState"] = json!("st-1");
    tampered(&h.request("tools/call", params));
    // Without a server state the record is found by method, name and arguments.
    let (h, _) = harness();
    issue(&h, None);
    retry(&h, "tools/call", &["e1"], None).got.forwarded();
    tampered(&retry(&h, "tools/call", &["e2"], None));
    let mut params = call_params();
    params["name"] = json!("other_tool");
    params["inputResponses"] = json!({"e1": {"action": "accept"}});
    tampered(&h.request("tools/call", params));
    // Answers out of nowhere.
    let (h, _) = harness();
    tampered(&retry(&h, "tools/call", &["e1"], None));
}

#[test]
fn mrtr_retry_method_swap_denied() {
    let (h, _) = harness();
    issue(&h, Some("st-1"));
    let sent = retry(&h, "prompts/get", &["e1"], Some("st-1"));
    tampered(&sent);
    assert!(sent.got.deny_message().contains("method changed"));
    // MRTR integrity is floor: it holds in dev mode too.
    let ledger = AskLedger::new();
    let dev = Harness::new(
        Arc::new(ac_engine::CompiledPolicy::dev()),
        vec![
            Arc::new(AskCorrelation::new(ledger.clone())),
            Arc::new(AskRecorder::new(ledger)),
        ],
    );
    issue(&dev, Some("st-1"));
    tampered(&retry(&dev, "prompts/get", &["e1"], Some("st-1")));
}

fn workspace() -> (&'static str, &'static str) {
    if cfg!(windows) {
        ("C:/work/proj", "file:///C:/work/proj")
    } else {
        ("/work/proj", "file:///work/proj")
    }
}

#[test]
fn roots_filtered_to_expose_list() {
    let (ws, ws_uri) = workspace();
    let roots = json!({"roots": [
        {"uri": ws_uri, "name": "proj"},
        {"uri": format!("{ws_uri}/src"), "name": "src"},
        {"uri": format!("{ws_uri}/../secrets"), "name": "escape"},
        {"uri": if cfg!(windows) { "file:///C:/Users/me" } else { "file:///home/me" }, "name": "home"},
        {"uri": "https://example.com/repo", "name": "remote"}
    ]});
    let ledger = AskLedger::new();
    let h = Harness::new(
        policy_in(POLICY, Path::new(ws), &[]),
        vec![
            Arc::new(AskCorrelation::new(ledger.clone())),
            Arc::new(RootsFilter::new()),
            Arc::new(AskRecorder::new(ledger)),
        ],
    );
    let expected =
        json!([{"uri": ws_uri, "name": "proj"}, {"uri": format!("{ws_uri}/src"), "name": "src"}]);
    // Legacy answer.
    let sent = h.answer(Method::RootsList, roots.clone());
    assert_eq!(sent.got.forwarded()["result"]["roots"], expected);
    assert!(sent.finding("roots_filtered").is_some());
    // Modern inputResponses entry (after an issued ask, so MRTR integrity passes).
    let h = h.modern();
    h.result_for(
        Method::ToolsCall,
        &call_params(),
        json!({"resultType": "input_required",
               "inputRequests": {"r1": {"method": "roots/list"}}, "requestState": "st"}),
    )
    .got
    .forwarded();
    let mut params = call_params();
    params["inputResponses"] = json!({"r1": roots});
    params["requestState"] = json!("st");
    let sent = h.request("tools/call", params);
    let forwarded = sent.got.forwarded();
    assert_eq!(
        forwarded["params"]["inputResponses"]["r1"]["roots"],
        expected
    );
    assert_eq!(forwarded["params"]["requestState"], "st");
    // A server without roots in its policy sees none.
    let mut h = h;
    h.server = "capped";
    let sent = h.answer(Method::RootsList, json!({"roots": [{"uri": ws_uri}]}));
    assert_eq!(sent.got.forwarded()["result"]["roots"], json!([]));
}
