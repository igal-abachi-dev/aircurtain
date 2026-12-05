//! The OpenAI-compatible provider (plan §11.2): `POST {base_url}/chat/completions`, for
//! other vendors and local models (Ollama, vLLM, LM Studio). `tool_choice: "auto"`, no
//! sampling parameters.

use futures::future::BoxFuture;
use serde_json::{Value, json};

use super::{
    LlmProvider, Outcome, ProviderError, RouteRequest, RouteResponse, Usage, client, post_json,
};

/// An OpenAI-compatible chat completions endpoint.
#[derive(Clone, Debug)]
pub struct OpenAiCompatProvider {
    client: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
    model: String,
}

impl OpenAiCompatProvider {
    /// `base_url` is the API root (`https://api.example.com/v1`,
    /// `http://localhost:11434/v1`); `OPENAI_API_KEY` is optional (local servers need
    /// none).
    pub fn from_env(
        env: impl Fn(&str) -> Option<String>,
        base_url: &str,
        model: &str,
    ) -> Result<Self, ProviderError> {
        Ok(Self {
            client: client()?,
            base_url: base_url.trim_end_matches('/').to_owned(),
            api_key: env("OPENAI_API_KEY").filter(|k| !k.trim().is_empty()),
            model: model.to_owned(),
        })
    }

    /// The request body for `req`.
    pub fn body(&self, req: &RouteRequest) -> Value {
        let mut messages = Vec::new();
        if let Some(system) = &req.system {
            messages.push(json!({"role": "system", "content": system}));
        }
        messages.push(json!({"role": "user", "content": req.prompt}));
        let tools: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                json!({"type": "function", "function": {
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.input_schema,
                }})
            })
            .collect();
        json!({
            "model": self.model,
            "messages": messages,
            "tools": tools,
            "tool_choice": "auto",
        })
    }

    /// Reads a chat completions response. `arguments` is a JSON string and is parsed;
    /// when it isn't JSON, the input is that string, so argument checks fail.
    pub fn parse(response: &Value) -> Result<(Outcome, Option<String>, Usage), ProviderError> {
        let choice = response
            .pointer("/choices/0")
            .ok_or_else(|| ProviderError::Parse("no choices".into()))?;
        let finish = choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .unwrap_or("stop");
        let call = choice.pointer("/message/tool_calls/0/function");
        // Some local servers report `stop` even with a tool call: the call wins.
        let outcome = match (call, finish) {
            (Some(function), _) => {
                let arguments = function.get("arguments");
                let input = match arguments {
                    Some(Value::String(text)) => {
                        serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.clone()))
                    }
                    Some(other) => other.clone(),
                    None => json!({}),
                };
                Outcome::ToolUse {
                    name: function
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    input,
                }
            }
            (None, "length") => Outcome::Truncated,
            (None, "content_filter") => Outcome::Refused {
                category: Some("content_filter".into()),
            },
            (None, _) => Outcome::NoTool,
        };
        let usage = response.get("usage");
        let field = |pointer: &str| {
            usage
                .and_then(|u| u.pointer(pointer))
                .and_then(Value::as_u64)
                .unwrap_or(0)
        };
        let cached = field("/prompt_tokens_details/cached_tokens");
        Ok((
            outcome,
            response
                .get("model")
                .and_then(Value::as_str)
                .map(str::to_owned),
            Usage {
                input: field("/prompt_tokens").saturating_sub(cached),
                output: field("/completion_tokens"),
                cache_read: cached,
            },
        ))
    }
}

impl LlmProvider for OpenAiCompatProvider {
    fn model(&self) -> &str {
        &self.model
    }

    fn route<'a>(
        &'a self,
        req: &'a RouteRequest,
    ) -> BoxFuture<'a, Result<RouteResponse, ProviderError>> {
        Box::pin(async move {
            let headers: Vec<(&str, String)> = self
                .api_key
                .iter()
                .map(|key| ("authorization", format!("Bearer {key}")))
                .collect();
            let (value, retries) = post_json(
                &self.client,
                &format!("{}/chat/completions", self.base_url),
                &headers,
                &self.body(req),
            )
            .await?;
            let (outcome, served_model, usage) = Self::parse(&value)?;
            Ok(RouteResponse {
                outcome,
                served_model,
                usage,
                retries,
            })
        })
    }
}
