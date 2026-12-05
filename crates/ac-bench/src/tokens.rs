//! Token estimators (plan §11.4, "Token estimation").
//!
//! - [`Heuristic`] (default): `ceil(canonical JSON bytes / 3.5)`. Deterministic and
//!   offline; an **approximation**, not a tokenizer.
//! - [`AnthropicCountTokens`] (`--tokens anthropic`): `POST /v1/messages/count_tokens`
//!   for exact Claude numbers. Counts are prefetched ([`AnthropicCountTokens::per_tool`])
//!   because rules run synchronously.

use std::collections::HashMap;

use serde_json::{Value, json};

/// Estimates the tokens a tool definition costs in a prompt.
pub trait TokenEstimator: Send + Sync {
    /// Tokens for one `tools/list` item.
    fn tool_tokens(&self, tool: &Value) -> u64;

    /// Tokens for a whole tool list (the sum by default).
    fn list_tokens(&self, tools: &[&Value]) -> u64 {
        tools.iter().map(|tool| self.tool_tokens(tool)).sum()
    }
}

/// `ceil(len(canonical_json_bytes) / 3.5)`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Heuristic;

impl Heuristic {
    /// The estimate for any JSON value.
    pub fn of(value: &Value) -> u64 {
        let bytes = serde_jcs::to_vec(value).map_or_else(|_| value.to_string().len(), |v| v.len());
        let bytes = u64::try_from(bytes).unwrap_or(u64::MAX);
        // ceil(bytes / 3.5) = ceil(2 * bytes / 7)
        bytes.saturating_mul(2).div_ceil(7)
    }
}

impl TokenEstimator for Heuristic {
    fn tool_tokens(&self, tool: &Value) -> u64 {
        Self::of(tool)
    }
}

/// Prefetched counts by tool name; [`Heuristic`] for anything not counted.
#[derive(Clone, Debug, Default)]
pub struct Counted {
    /// Tokens per tool name.
    pub per_tool: HashMap<String, u64>,
}

impl TokenEstimator for Counted {
    fn tool_tokens(&self, tool: &Value) -> u64 {
        tool.get("name")
            .and_then(Value::as_str)
            .and_then(|name| self.per_tool.get(name).copied())
            .unwrap_or_else(|| Heuristic::of(tool))
    }
}

/// Why counting failed.
#[derive(Debug, thiserror::Error)]
pub enum TokenError {
    /// No `ANTHROPIC_API_KEY`.
    #[error("--tokens anthropic needs ANTHROPIC_API_KEY; set it, or use --tokens heuristic")]
    MissingKey,
    /// The client couldn't be built or the request failed.
    #[error("count_tokens request failed: {0}")]
    Transport(String),
    /// A non-2xx answer.
    #[error("count_tokens answered HTTP {status}: {body}")]
    Status {
        /// The status.
        status: u16,
        /// The start of the body.
        body: String,
    },
    /// The answer had no `input_tokens`.
    #[error("count_tokens answer has no input_tokens")]
    Parse,
}

/// The Anthropic token-counting endpoint.
#[derive(Clone, Debug)]
pub struct AnthropicCountTokens {
    client: reqwest::Client,
    base_url: String,
    api_key: String,
    version: String,
    model: String,
}

/// The `anthropic-version` sent by default: the current documented API version
/// (`2026-10-21`, checked December 2026). Override with [`AnthropicCountTokens::version`].
pub const ANTHROPIC_VERSION: &str = "2026-10-21";

/// The default API base URL.
pub const ANTHROPIC_BASE_URL: &str = "https://api.anthropic.com";

/// Converts an MCP tool to the Messages API's tool shape.
pub fn anthropic_tool(tool: &Value) -> Value {
    json!({
        "name": tool.get("name").cloned().unwrap_or(Value::Null),
        "description": tool.get("description").cloned().unwrap_or_else(|| json!("")),
        "input_schema": tool.get("inputSchema").cloned().unwrap_or_else(|| json!({"type": "object"})),
    })
}

impl AnthropicCountTokens {
    /// Reads the key through `env` (`ANTHROPIC_API_KEY`); `base_url` defaults to the
    /// public API.
    pub fn from_env(
        env: impl Fn(&str) -> Option<String>,
        base_url: Option<&str>,
        model: &str,
    ) -> Result<Self, TokenError> {
        let api_key = env("ANTHROPIC_API_KEY")
            .filter(|k| !k.trim().is_empty())
            .ok_or(TokenError::MissingKey)?;
        let client = ac_proxy::http::build_client(ac_proxy::http::ClientOpts::default())
            .map_err(|e| TokenError::Transport(e.to_string()))?;
        Ok(Self {
            client,
            base_url: base_url
                .unwrap_or(ANTHROPIC_BASE_URL)
                .trim_end_matches('/')
                .to_owned(),
            api_key,
            version: ANTHROPIC_VERSION.to_owned(),
            model: model.to_owned(),
        })
    }

    /// Sets the `anthropic-version` header.
    #[must_use]
    pub fn version(mut self, version: &str) -> Self {
        version.clone_into(&mut self.version);
        self
    }

    /// `input_tokens` for a request carrying `tools` (MCP shape) and one tiny message.
    pub async fn count(&self, tools: &[&Value]) -> Result<u64, TokenError> {
        let mut body = json!({
            "model": self.model,
            "messages": [{"role": "user", "content": "x"}],
        });
        if !tools.is_empty()
            && let Some(object) = body.as_object_mut()
        {
            object.insert(
                "tools".into(),
                Value::Array(tools.iter().map(|t| anthropic_tool(t)).collect()),
            );
        }
        let response = self
            .client
            .post(format!("{}/v1/messages/count_tokens", self.base_url))
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", &self.version)
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .map_err(|e| TokenError::Transport(e.without_url().to_string()))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|e| TokenError::Transport(e.without_url().to_string()))?;
        if !status.is_success() {
            return Err(TokenError::Status {
                status: status.as_u16(),
                body: text.chars().take(300).collect(),
            });
        }
        serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.get("input_tokens").and_then(Value::as_u64))
            .ok_or(TokenError::Parse)
    }

    /// Each tool's cost: the count with the tool minus the count without tools.
    pub async fn per_tool(&self, tools: &[&Value]) -> Result<Counted, TokenError> {
        let baseline = self.count(&[]).await?;
        let mut per_tool = HashMap::new();
        for tool in tools {
            let Some(name) = tool.get("name").and_then(Value::as_str) else {
                continue;
            };
            let with = self.count(&[tool]).await?;
            per_tool.insert(name.to_owned(), with.saturating_sub(baseline));
        }
        Ok(Counted { per_tool })
    }
}
