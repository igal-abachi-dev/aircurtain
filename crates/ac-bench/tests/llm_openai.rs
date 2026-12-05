//! E12-EN04-T02: the OpenAI-compatible provider against recorded fixtures on a local mock.

#[path = "support/mock_llm.rs"]
mod mock_llm;

use ac_bench::llm::{
    LlmProvider, Outcome, RouteRequest, ToolDef, openai_compat::OpenAiCompatProvider,
};
use mock_llm::{Scripted, ok, serve};
use serde_json::json;

fn request() -> RouteRequest {
    RouteRequest {
        system: Some("You are a data assistant.".into()),
        prompt: "How many users?".into(),
        tools: vec![ToolDef {
            name: "query".into(),
            description: "Run read-only SQL".into(),
            input_schema: json!({"type": "object", "properties": {"sql": {"type": "string"}}}),
        }],
    }
}

async fn provider(
    script: Vec<Scripted>,
    key: Option<&'static str>,
) -> (OpenAiCompatProvider, mock_llm::Seen) {
    let (url, seen) = serve("/v1/chat/completions", script).await;
    let env = move |name: &str| {
        (name == "OPENAI_API_KEY")
            .then(|| key.map(str::to_owned))
            .flatten()
    };
    (
        OpenAiCompatProvider::from_env(env, &format!("{url}/v1/"), "llama3.3:70b").unwrap(),
        seen,
    )
}

#[tokio::test]
async fn openai_compat_parses_tool_call() {
    let (openai, seen) = provider(vec![ok("openai/tool_call.json")], Some("sk-test")).await;
    let response = openai.route(&request()).await.unwrap();
    assert!(matches!(&response.outcome, Outcome::ToolUse { name, .. } if name == "query"));
    assert_eq!(response.served_model.as_deref(), Some("llama3.3:70b"));
    assert_eq!(response.usage.input, 150);
    assert_eq!(response.usage.cache_read, 800);
    assert_eq!(response.usage.output, 24);
    let (headers, body) = seen.lock().unwrap()[0].clone();
    assert_eq!(headers["authorization"], "Bearer sk-test");
    assert_eq!(body["model"], "llama3.3:70b");
    assert_eq!(body["tool_choice"], "auto");
    assert_eq!(
        body["messages"],
        json!([
            {"role": "system", "content": "You are a data assistant."},
            {"role": "user", "content": "How many users?"}
        ])
    );
    assert_eq!(body["tools"][0]["type"], "function");
    assert_eq!(body["tools"][0]["function"]["name"], "query");
    assert_eq!(body["tools"][0]["function"]["parameters"]["type"], "object");
    for banned in ["temperature", "top_p", "seed"] {
        assert!(body.get(banned).is_none(), "{banned}");
    }
    // finish_reason mapping.
    for (file, outcome) in [
        ("openai/stop.json", Outcome::NoTool),
        ("openai/length.json", Outcome::Truncated),
        (
            "openai/content_filter.json",
            Outcome::Refused {
                category: Some("content_filter".into()),
            },
        ),
    ] {
        let (openai, _) = provider(vec![ok(file)], None).await;
        assert_eq!(
            openai.route(&request()).await.unwrap().outcome,
            outcome,
            "{file}"
        );
    }
    // No key: no Authorization header (local servers).
    let (openai, seen) = provider(vec![ok("openai/stop.json")], None).await;
    openai.route(&request()).await.unwrap();
    assert!(seen.lock().unwrap()[0].0.get("authorization").is_none());
}

#[tokio::test]
async fn openai_compat_arguments_string_parsed() {
    let (openai, _) = provider(vec![ok("openai/tool_call.json")], None).await;
    match openai.route(&request()).await.unwrap().outcome {
        Outcome::ToolUse { input, .. } => {
            assert_eq!(
                input,
                json!({"sql": "select count(*) from users", "limit": 1})
            );
        }
        other => panic!("{other:?}"),
    }
    // Arguments that aren't JSON stay a string (so argument checks fail), and a tool call
    // reported with finish_reason stop still counts as a tool call.
    let broken = json!({
        "model": "llama3.3:70b",
        "choices": [{"index": 0, "finish_reason": "stop", "message": {"role": "assistant",
            "tool_calls": [{"id": "c", "type": "function", "function": {"name": "query", "arguments": "{sql: oops"}}]}}]
    });
    let (openai, _) = provider(
        vec![Scripted {
            status: 200,
            headers: Vec::new(),
            body: broken.to_string(),
        }],
        None,
    )
    .await;
    assert_eq!(
        openai.route(&request()).await.unwrap().outcome,
        Outcome::ToolUse {
            name: "query".into(),
            input: json!("{sql: oops")
        }
    );
}
