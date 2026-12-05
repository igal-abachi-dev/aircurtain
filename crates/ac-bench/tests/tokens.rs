//! E12-EN01-T04: token estimators. No real network: the Anthropic endpoint is a local
//! mock serving testdata/llm/anthropic/count_tokens.json.

use std::sync::{Arc, Mutex};

use ac_bench::tokens::{AnthropicCountTokens, Heuristic, TokenError, TokenEstimator};
use axum::{Router, http::HeaderMap, routing::post};
use serde_json::{Value, json};

#[test]
fn heuristic_is_deterministic() {
    let tool =
        json!({"name": "echo", "description": "Echoes text.", "inputSchema": {"type": "object"}});
    // Key order doesn't matter: the estimate uses canonical JSON.
    let reordered =
        json!({"inputSchema": {"type": "object"}, "description": "Echoes text.", "name": "echo"});
    let bytes = serde_jcs::to_vec(&tool).unwrap().len() as u64;
    assert_eq!(Heuristic.tool_tokens(&tool), (bytes * 2).div_ceil(7));
    assert_eq!(
        Heuristic.tool_tokens(&tool),
        Heuristic.tool_tokens(&reordered)
    );
    for _ in 0..3 {
        assert_eq!(Heuristic.tool_tokens(&tool), Heuristic.tool_tokens(&tool));
    }
    assert_eq!(
        Heuristic.list_tokens(&[&tool, &tool]),
        2 * Heuristic.tool_tokens(&tool)
    );
}

type Seen = Arc<Mutex<Vec<(HeaderMap, Value)>>>;

async fn mock() -> (String, Seen) {
    let seen: Seen = Arc::default();
    let fixture = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("testdata/llm/anthropic/count_tokens.json"),
    )
    .unwrap();
    let app = Router::new().route(
        "/v1/messages/count_tokens",
        post({
            let seen = seen.clone();
            move |headers: HeaderMap, body: String| {
                let seen = seen.clone();
                let fixture = fixture.clone();
                async move {
                    let body: Value = serde_json::from_str(&body).unwrap();
                    // The fixture's count, plus 10 per tool so per-tool deltas are visible.
                    let tools = body["tools"].as_array().map_or(0, Vec::len) as u64;
                    let base: Value = serde_json::from_str(&fixture).unwrap();
                    seen.lock().unwrap().push((headers, body));
                    axum::Json(json!({"input_tokens": base["input_tokens"].as_u64().unwrap() + 10 * tools}))
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, seen)
}

#[tokio::test]
async fn anthropic_count_tokens_parses_mock() {
    let (url, seen) = mock().await;
    let key = |name: &str| (name == "ANTHROPIC_API_KEY").then(|| "test-key".to_owned());
    let counter = AnthropicCountTokens::from_env(key, Some(&url), "claude-opus-5-5").unwrap();
    let tool = json!({"name": "echo", "description": "Echoes text.", "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}}});
    assert_eq!(counter.count(&[&tool]).await.unwrap(), 1244);
    let counted = counter.per_tool(&[&tool]).await.unwrap();
    assert_eq!(counted.tool_tokens(&tool), 10);
    let seen = seen.lock().unwrap();
    let (headers, body) = &seen[0];
    assert_eq!(headers["x-api-key"], "test-key");
    assert_eq!(headers["anthropic-version"], "2026-10-21");
    assert_eq!(headers["content-type"], "application/json");
    assert_eq!(body["model"], "claude-opus-5-5");
    assert_eq!(body["messages"], json!([{"role": "user", "content": "x"}]));
    assert_eq!(
        body["tools"][0],
        json!({"name": "echo", "description": "Echoes text.", "input_schema": {"type": "object", "properties": {"text": {"type": "string"}}}})
    );
    // The baseline request of per_tool sends no tools.
    assert!(seen[1].1.get("tools").is_none());
}

#[test]
fn missing_api_key_error() {
    let error = AnthropicCountTokens::from_env(|_| None, None, "claude-opus-5-5").unwrap_err();
    assert!(matches!(error, TokenError::MissingKey));
    assert!(error.to_string().contains("ANTHROPIC_API_KEY"));
    let blank = AnthropicCountTokens::from_env(|_| Some("  ".into()), None, "m").unwrap_err();
    assert!(matches!(blank, TokenError::MissingKey));
}
