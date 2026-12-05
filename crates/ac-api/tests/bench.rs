//! E12-S01-T04: the bench endpoints over a real store.

mod support;

use ac_engine::telemetry::TelemetrySink;
use ac_store::{BenchRunRow, BenchTrialRow, StoreMsg};
use serde_json::{Value, json};
use support::data::{db, hub};

#[tokio::test]
async fn export_case_yaml_shape() {
    let db = db();
    db.session("s1", None);
    db.frame(
        "s1",
        1,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"query","arguments":{"sql":"select 1","filter":{"region":"eu"}}}}"#,
    );
    db.flush();
    let id = db.ids()[0];
    let hub = hub(&db, false).await;

    let reply = hub
        .post("/api/v1/bench/export-case", &json!({"frame_id": id}))
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    let body: Value = serde_json::from_str(&reply.body).unwrap();
    let yaml = body["yaml"].as_str().unwrap();
    assert_eq!(
        yaml,
        format!(
            "- id: query-{id}\n  call: {{ tool: \"query\", args: {{\"sql\":\"select 1\",\"filter\":{{\"region\":\"eu\"}}}} }}\n  expect: {{ no_error: true, output_schema_valid: true }}\n"
        )
    );
    // The arguments keep their recorded order. It is YAML, and it says what the JSON says.
    let parsed: Vec<Value> = serde_saphyr::from_str(yaml).unwrap();
    assert_eq!(parsed[0], body["case"]);
    assert_eq!(parsed[0]["call"]["tool"], "query");
    assert_eq!(parsed[0]["call"]["args"]["filter"]["region"], "eu");
    assert_eq!(
        parsed[0]["expect"],
        json!({"no_error": true, "output_schema_valid": true})
    );
    assert_eq!(body["server"], "fixture");

    // Not a tool call, a missing frame, a bad body.
    db.writer.emit({
        let mut event =
            support::data::trace("s1", 2, r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#);
        event.method = Some("tools/list".into());
        event.name = None;
        event
    });
    db.flush();
    let list = *db.ids().last().unwrap();
    let reply = hub
        .post("/api/v1/bench/export-case", &json!({"frame_id": list}))
        .await;
    assert_eq!(reply.status, 422, "{}", reply.body);
    assert!(reply.body.contains("not_a_tool_call"));
    assert_eq!(
        hub.post("/api/v1/bench/export-case", &json!({"frame_id": 999_999}))
            .await
            .status,
        404
    );
    assert_eq!(
        hub.post("/api/v1/bench/export-case", &json!({"frame": 1}))
            .await
            .status,
        400
    );
}

#[tokio::test]
async fn bench_runs_and_trials() {
    let db = db();
    for (id, at) in [("run-a", 10), ("run-b", 20)] {
        db.writer
            .control(StoreMsg::BenchRun(BenchRunRow {
                id: id.into(),
                suite: "bench.yaml".into(),
                kind: "chaos".into(),
                git_sha: None,
                seed: 42,
                n: 2,
                k: 2,
                config: json!({"server": "fx"}).to_string(),
                summary: Some(json!({"pass_hat_k": 0.5, "cases": [{"id": "echo"}]}).to_string()),
                started_at: at,
                ended_at: Some(at + 5),
            }))
            .unwrap();
    }
    for (case, attempt, passed) in [("echo", 1, false), ("echo", 0, true), ("add", 0, true)] {
        db.writer
            .control(StoreMsg::BenchTrial(BenchTrialRow {
                run_id: "run-b".into(),
                case_id: case.into(),
                attempt,
                passed,
                outcome: json!({"outcome": if passed { "ok" } else { "crash" }}).to_string(),
                latency_us: Some(1500),
                faults: Some(json!(["malformed_frame:truncated"]).to_string()),
                failure: (!passed).then(|| "no_error: the MCP server exited".to_owned()),
                frame_ids: Some("[1,2]".into()),
            }))
            .unwrap();
    }
    db.flush();
    let hub = hub(&db, false).await;

    let runs: Vec<Value> = serde_json::from_str(&hub.get("/api/v1/bench/runs").await.body).unwrap();
    let ids: Vec<&str> = runs.iter().map(|r| r["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["run-b", "run-a"], "newest first");
    assert_eq!(runs[0]["summary"]["pass_hat_k"], 0.5);
    assert_eq!(runs[0]["config"]["server"], "fx");

    let run: Value = serde_json::from_str(&hub.get("/api/v1/bench/runs/run-b").await.body).unwrap();
    let trials = run["trials"].as_array().unwrap();
    let order: Vec<(String, i64)> = trials
        .iter()
        .map(|t| {
            (
                t["case_id"].as_str().unwrap().to_owned(),
                t["attempt"].as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        order,
        [("add".into(), 0), ("echo".into(), 0), ("echo".into(), 1)]
    );
    assert_eq!(trials[2]["outcome"], "crash");
    assert_eq!(trials[2]["latency_ms"], 1.5);
    assert_eq!(trials[2]["faults"][0], "malformed_frame:truncated");
    assert_eq!(trials[2]["frame_ids"], json!([1, 2]));
    assert_eq!(hub.get("/api/v1/bench/runs/nope").await.status, 404);
    assert_eq!(hub.get("/api/v1/bench/runs?limit=x").await.status, 400);
}
