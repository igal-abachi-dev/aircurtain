//! `bench llm` (plan §11.2): single-turn routing. Given the virtualized `tools/list` and a
//! prompt, which tool does the model call, with which arguments?
//!
//! Providers speak raw HTTP: [`anthropic::AnthropicProvider`] (Messages API) and
//! [`openai_compat::OpenAiCompatProvider`] (`/chat/completions`, for other vendors and
//! local models). Both retry 429 and 5xx honouring `retry-after`; retries are not trials.

pub mod anthropic;
pub mod openai_compat;
pub mod runner;

use std::time::Duration;

use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// At most this many retries per request.
pub const MAX_RETRIES: u32 = 3;
/// The longest `retry-after` honoured.
pub const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);

/// A tool as the model sees it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolDef {
    /// The name.
    pub name: String,
    /// The description.
    pub description: String,
    /// The JSON Schema of the arguments.
    pub input_schema: Value,
}

impl ToolDef {
    /// From an MCP tool definition.
    pub fn from_mcp(tool: &Value) -> Option<Self> {
        Some(Self {
            name: tool.get("name")?.as_str()?.to_owned(),
            description: tool
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            input_schema: tool
                .get("inputSchema")
                .cloned()
                .unwrap_or_else(|| serde_json::json!({"type": "object"})),
        })
    }
}

/// One routing question.
#[derive(Clone, Debug, PartialEq)]
pub struct RouteRequest {
    /// The system prompt.
    pub system: Option<String>,
    /// The user prompt.
    pub prompt: String,
    /// The tools.
    pub tools: Vec<ToolDef>,
}

/// What the model did.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Outcome {
    /// It called a tool.
    ToolUse {
        /// The tool.
        name: String,
        /// The arguments (a JSON value; a string when the provider's JSON didn't parse).
        input: Value,
    },
    /// It answered without a tool.
    NoTool,
    /// It refused (a failure, reported separately).
    Refused {
        /// The refusal category, when given.
        category: Option<String>,
    },
    /// It ran out of output tokens.
    Truncated,
}

impl Outcome {
    /// `tool_use`, `no_tool`, `refused` or `truncated`.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ToolUse { .. } => "tool_use",
            Self::NoTool => "no_tool",
            Self::Refused { .. } => "refused",
            Self::Truncated => "truncated",
        }
    }
}

/// Token usage of one request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// Input tokens (uncached).
    pub input: u64,
    /// Output tokens.
    pub output: u64,
    /// Input tokens read from the prompt cache.
    pub cache_read: u64,
}

/// The answer to a [`RouteRequest`].
#[derive(Clone, Debug, PartialEq)]
pub struct RouteResponse {
    /// What the model did.
    pub outcome: Outcome,
    /// The model that answered (a mismatch with the requested model fails the trial).
    pub served_model: Option<String>,
    /// Usage.
    pub usage: Usage,
    /// Retries on 429 / 5xx before the answer (not trials).
    pub retries: u32,
}

/// Why a provider gave no answer.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    /// No API key in the environment.
    #[error("set {0} or use a local OpenAI-compatible provider")]
    MissingKey(&'static str),
    /// Network failure.
    #[error("request failed: {0}")]
    Transport(String),
    /// A non-success status after the retries.
    #[error("HTTP {status}: {body}")]
    Status {
        /// The status.
        status: u16,
        /// The start of the body.
        body: String,
    },
    /// The response isn't what the API documents.
    #[error("unexpected response: {0}")]
    Parse(String),
}

/// A model provider.
pub trait LlmProvider: Send + Sync {
    /// The model under test.
    fn model(&self) -> &str;
    /// Asks the model once.
    fn route<'a>(
        &'a self,
        req: &'a RouteRequest,
    ) -> BoxFuture<'a, Result<RouteResponse, ProviderError>>;
}

/// The wait a `retry-after` header asks for (seconds; HTTP dates fall back to 1 s).
fn retry_after(headers: &reqwest::header::HeaderMap, attempt: u32) -> Duration {
    let asked = headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.trim().parse::<f64>().ok());
    match asked {
        Some(Some(seconds)) if seconds.is_finite() && seconds >= 0.0 => {
            Duration::from_secs_f64(seconds).min(MAX_RETRY_AFTER)
        }
        Some(_) => Duration::from_secs(1),
        None => Duration::from_millis(500u64.saturating_mul(1 << attempt.min(6))),
    }
}

/// POSTs `body` to `url` with `headers`, retrying 429 and 5xx (at most
/// [`MAX_RETRIES`]). Returns the JSON body and the number of retries.
pub(crate) async fn post_json(
    client: &reqwest::Client,
    url: &str,
    headers: &[(&str, String)],
    body: &Value,
) -> Result<(Value, u32), ProviderError> {
    let mut retries = 0;
    loop {
        let mut request = client
            .post(url)
            .header("content-type", "application/json")
            .body(body.to_string());
        for (name, value) in headers {
            request = request.header(*name, value);
        }
        let response = request
            .send()
            .await
            .map_err(|e| ProviderError::Transport(e.without_url().to_string()))?;
        let status = response.status();
        if (status.as_u16() == 429 || status.is_server_error()) && retries < MAX_RETRIES {
            let wait = retry_after(response.headers(), retries);
            retries += 1;
            tokio::time::sleep(wait).await;
            continue;
        }
        let text = response
            .text()
            .await
            .map_err(|e| ProviderError::Transport(e.without_url().to_string()))?;
        if !status.is_success() {
            return Err(ProviderError::Status {
                status: status.as_u16(),
                body: text.chars().take(300).collect(),
            });
        }
        let value = serde_json::from_str(&text).map_err(|e| ProviderError::Parse(e.to_string()))?;
        return Ok((value, retries));
    }
}

/// A `reqwest` client per the workspace rules.
pub(crate) fn client() -> Result<reqwest::Client, ProviderError> {
    ac_proxy::http::build_client(ac_proxy::http::ClientOpts::default())
        .map_err(|e| ProviderError::Transport(e.to_string()))
}
