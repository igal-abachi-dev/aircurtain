//! The Anthropic provider (plan §11.2): `POST /v1/messages` over raw HTTP.
//!
//! - `tool_choice: auto` (forced `any` / `tool` is rejected by current models, and `auto`
//!   is what hosts do);
//! - never `temperature`, `top_p`, `top_k` or `fallbacks`: current models reject sampling
//!   parameters, pass^k should measure natural variance, and a server-side fallback
//!   would silently change the model under test;
//! - `cache_control` on the last tool, so the k×n trials re-read the tool prefix from
//!   the cache;
//! - `output_config.effort` only when the suite sets it;
//! - `stop_reason` is read before the content.

use futures::future::BoxFuture;
use serde_json::{Value, json};

use super::{
    LlmProvider, Outcome, ProviderError, RouteRequest, RouteResponse, Usage, client, post_json,
};
pub use crate::tokens::{ANTHROPIC_BASE_URL, ANTHROPIC_VERSION};

/// `max_tokens` of every request: plenty for one tool call.
pub const MAX_TOKENS: u32 = 1024;

/// The Anthropic Messages API.
#[derive(Clone, Debug)]
pub struct AnthropicProvider {
    client: reqwest::Client,
    base_url: String,
    api_key: String,
    version: String,
    model: String,
    effort: Option<String>,
}

impl AnthropicProvider {
    /// Reads `ANTHROPIC_API_KEY` through `env`; `base_url` defaults to the public API.
    pub fn from_env(
        env: impl Fn(&str) -> Option<String>,
        base_url: Option<&str>,
        model: &str,
    ) -> Result<Self, ProviderError> {
        let api_key = env("ANTHROPIC_API_KEY")
            .filter(|k| !k.trim().is_empty())
            .ok_or(ProviderError::MissingKey("ANTHROPIC_API_KEY"))?;
        Ok(Self {
            client: client()?,
            base_url: base_url
                .unwrap_or(ANTHROPIC_BASE_URL)
                .trim_end_matches('/')
                .to_owned(),
            api_key,
            version: ANTHROPIC_VERSION.to_owned(),
            model: model.to_owned(),
            effort: None,
        })
    }

    /// Sets the `anthropic-version` header.
    #[must_use]
    pub fn version(mut self, version: &str) -> Self {
        version.clone_into(&mut self.version);
        self
    }

    /// Sets `output_config.effort`.
    #[must_use]
    pub fn effort(mut self, effort: Option<&str>) -> Self {
        self.effort = effort.map(str::to_owned);
        self
    }

    /// The request body for `req`.
    pub fn body(&self, req: &RouteRequest) -> Value {
        let count = req.tools.len();
        let tools: Vec<Value> = req
            .tools
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let mut tool = json!({
                    "name": t.name,
                    "description": t.description,
                    "input_schema": t.input_schema,
                });
                if i + 1 == count
                    && let Some(object) = tool.as_object_mut()
                {
                    object.insert("cache_control".into(), json!({"type": "ephemeral"}));
                }
                tool
            })
            .collect();
        let mut body = json!({
            "model": self.model,
            "max_tokens": MAX_TOKENS,
            "tools": tools,
            "tool_choice": {"type": "auto"},
            "messages": [{"role": "user", "content": req.prompt}],
        });
        if let Some(object) = body.as_object_mut() {
            if let Some(system) = &req.system {
                object.insert("system".into(), json!(system));
            }
            if let Some(effort) = &self.effort {
                object.insert("output_config".into(), json!({"effort": effort}));
            }
        }
        body
    }

    /// Reads a Messages API response.
    pub fn parse(response: &Value) -> Result<(Outcome, Option<String>, Usage), ProviderError> {
        let stop = response
            .get("stop_reason")
            .and_then(Value::as_str)
            .ok_or_else(|| ProviderError::Parse("no stop_reason".into()))?;
        let outcome = match stop {
            "tool_use" => {
                let block = response
                    .get("content")
                    .and_then(Value::as_array)
                    .and_then(|blocks| {
                        blocks
                            .iter()
                            .find(|b| b.get("type").and_then(Value::as_str) == Some("tool_use"))
                    })
                    .ok_or_else(|| {
                        ProviderError::Parse("stop_reason tool_use without a tool_use block".into())
                    })?;
                Outcome::ToolUse {
                    name: block
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    input: block.get("input").cloned().unwrap_or(Value::Null),
                }
            }
            "refusal" => Outcome::Refused {
                category: response
                    .pointer("/stop_details/category")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            },
            "max_tokens" | "model_context_window_exceeded" => Outcome::Truncated,
            // end_turn, stop_sequence, pause_turn: no tool was called.
            _ => Outcome::NoTool,
        };
        let usage = response.get("usage");
        let field = |name: &str| {
            usage
                .and_then(|u| u.get(name))
                .and_then(Value::as_u64)
                .unwrap_or(0)
        };
        Ok((
            outcome,
            response
                .get("model")
                .and_then(Value::as_str)
                .map(str::to_owned),
            Usage {
                input: field("input_tokens"),
                output: field("output_tokens"),
                cache_read: field("cache_read_input_tokens"),
            },
        ))
    }
}

impl LlmProvider for AnthropicProvider {
    fn model(&self) -> &str {
        &self.model
    }

    fn route<'a>(
        &'a self,
        req: &'a RouteRequest,
    ) -> BoxFuture<'a, Result<RouteResponse, ProviderError>> {
        Box::pin(async move {
            let headers = [
                ("x-api-key", self.api_key.clone()),
                ("anthropic-version", self.version.clone()),
            ];
            let (value, retries) = post_json(
                &self.client,
                &format!("{}/v1/messages", self.base_url),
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
