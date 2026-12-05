//! E12-EN04-T01: the Anthropic provider against recorded fixtures on a local mock.

#[path = "support/mock_llm.rs"]
mod mock_llm;

use ac_bench::llm::{
    LlmProvider, Outcome, ProviderError, RouteRequest, ToolDef,
    anthropic::{ANTHROPIC_VERSION, AnthropicProvider},
};
use mock_llm::{Scripted, fixture, ok, serve};
use serde_json::json;

fn key(name: &str) -> Option<String> {
    (name == "ANTHROPIC_API_KEY").then(|| "test-key".to_owned())
}

fn request() -> RouteRequest {
    RouteRequest {
        system: Some("You are a data assistant.".into()),
        prompt: "How many users signed up last week?".into(),
        tools: vec![
            ToolDef {
                name: "list_tables".into(),
                description: "List tables".into(),
                input_schema: json!({"type": "object"}),
            },
            ToolDef {
                name: "query".into(),
                description: "Run read-only SQL".into(),
                input_schema: json!({"type": "object", "properties": {"sql": {"type": "string"}}, "required": ["sql"]}),
            },
        ],
    }
}

async fn provider(script: Vec<Scripted>) -> (AnthropicProvider, mock_llm::Seen) {
    let (url, seen) = serve("/v1/messages", script).await;
    (
        AnthropicProvider::from_env(key, Some(&url), "claude-opus-5-5").unwrap(),
        seen,
    )
}

#[tokio::test]
async fn request_has_no_sampling_params() {
    let (anthropic, seen) = provider(vec![ok("anthropic/tool_use.json")]).await;
    anthropic.route(&request()).await.unwrap();
    let anthropic = anthropic.effort(Some("medium"));
    anthropic.route(&request()).await.unwrap();
    let seen = seen.lock().unwrap();
    for (headers, body) in seen.iter() {
        for banned in [
            "temperature",
            "top_p",
            "top_k",
            "fallbacks",
            "stop_sequences",
        ] {
            assert!(body.get(banned).is_none(), "{banned} in {body}");
        }
        assert_eq!(headers["x-api-key"], "test-key");
        assert_eq!(headers["anthropic-version"], ANTHROPIC_VERSION);
        assert_eq!(headers["content-type"], "application/json");
        assert_eq!(body["model"], "claude-opus-5-5");
        assert_eq!(body["max_tokens"], 1024);
        assert_eq!(body["system"], "You are a data assistant.");
        assert_eq!(
            body["messages"],
            json!([{"role": "user", "content": "How many users signed up last week?"}])
        );
        assert_eq!(body["tools"][1]["input_schema"]["required"], json!(["sql"]));
    }
    // effort only when the suite sets it.
    assert!(seen[0].1.get("output_config").is_none());
    assert_eq!(seen[1].1["output_config"], json!({"effort": "medium"}));
    // A missing key is its own error.
    let none = AnthropicProvider::from_env(|_| None, None, "claude-opus-5-5").unwrap_err();
    assert_eq!(none, ProviderError::MissingKey("ANTHROPIC_API_KEY"));
    assert!(
        none.to_string()
            .contains("set ANTHROPIC_API_KEY or use a local OpenAI-compatible provider")
    );
}

#[tokio::test]
async fn tool_choice_is_auto() {
    let (anthropic, seen) = provider(vec![ok("anthropic/tool_use.json")]).await;
    let response = anthropic.route(&request()).await.unwrap();
    assert_eq!(
        seen.lock().unwrap()[0].1["tool_choice"],
        json!({"type": "auto"})
    );
    // The first tool_use block, input as a JSON value; thinking and text are ignored.
    match response.outcome {
        Outcome::ToolUse { name, input } => {
            assert_eq!(name, "query");
            assert!(
                input["sql"]
                    .as_str()
                    .unwrap()
                    .starts_with("select count(*)")
            );
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(response.usage.input, 412);
    assert_eq!(response.usage.output, 61);
    assert_eq!(response.usage.cache_read, 1830);
}

#[tokio::test]
async fn cache_control_on_last_tool() {
    let (anthropic, seen) = provider(vec![ok("anthropic/tool_use.json")]).await;
    anthropic.route(&request()).await.unwrap();
    let body = &seen.lock().unwrap()[0].1;
    let tools = body["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 2);
    assert!(tools[0].get("cache_control").is_none());
    assert_eq!(tools[1]["cache_control"], json!({"type": "ephemeral"}));
}

#[tokio::test]
async fn refusal_is_separate_outcome() {
    let (anthropic, _) = provider(vec![ok("anthropic/refusal.json")]).await;
    let response = anthropic.route(&request()).await.unwrap();
    assert_eq!(
        response.outcome,
        Outcome::Refused {
            category: Some("cyber".into())
        }
    );
    assert_eq!(response.outcome.as_str(), "refused");
    let (anthropic, _) = provider(vec![ok("anthropic/end_turn.json")]).await;
    assert_eq!(
        anthropic.route(&request()).await.unwrap().outcome,
        Outcome::NoTool
    );
}

#[tokio::test]
async fn max_tokens_is_truncated_outcome() {
    let (anthropic, _) = provider(vec![ok("anthropic/max_tokens.json")]).await;
    let response = anthropic.route(&request()).await.unwrap();
    assert_eq!(response.outcome, Outcome::Truncated);
    assert_eq!(response.outcome.as_str(), "truncated");
}

#[tokio::test]
async fn served_model_recorded() {
    let mut fallback: serde_json::Value =
        serde_json::from_str(&fixture("anthropic/tool_use.json")).unwrap();
    fallback["model"] = json!("claude-sonnet-5-5");
    let (anthropic, _) = provider(vec![
        ok("anthropic/tool_use.json"),
        Scripted {
            status: 200,
            headers: Vec::new(),
            body: fallback.to_string(),
        },
    ])
    .await;
    let first = anthropic.route(&request()).await.unwrap();
    assert_eq!(first.served_model.as_deref(), Some("claude-opus-5-5"));
    let second = anthropic.route(&request()).await.unwrap();
    assert_eq!(second.served_model.as_deref(), Some("claude-sonnet-5-5"));
}

#[tokio::test]
async fn retries_not_counted_as_trials() {
    let limited = Scripted {
        status: 429,
        headers: vec![("retry-after", "0")],
        body: fixture("anthropic/rate_limited.json"),
    };
    let overloaded = Scripted {
        status: 529,
        headers: vec![("retry-after", "0")],
        body: r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#
            .into(),
    };
    let (anthropic, seen) = provider(vec![
        limited.clone(),
        overloaded,
        ok("anthropic/tool_use.json"),
    ])
    .await;
    let response = anthropic.route(&request()).await.unwrap();
    assert_eq!(response.retries, 2);
    assert!(matches!(response.outcome, Outcome::ToolUse { .. }));
    assert_eq!(seen.lock().unwrap().len(), 3);
    // At most 3 retries, then the status is the error.
    let (anthropic, seen) = provider(vec![limited]).await;
    let error = anthropic.route(&request()).await.unwrap_err();
    assert!(
        matches!(error, ProviderError::Status { status: 429, .. }),
        "{error:?}"
    );
    assert_eq!(seen.lock().unwrap().len(), 4);
}
