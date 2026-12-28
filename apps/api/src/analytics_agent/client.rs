//! OpenAI-compatible `POST <base_url>/chat/completions` client. The same code
//! serves serverless providers, self-hosted vLLM and BYOK endpoints.
//!
//! Errors are sanitized: they never carry upstream bodies, URLs or keys.

use std::net::SocketAddr;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};

use super::config::LlmEndpoint;

pub const MAX_OUTPUT_TOKENS: u32 = 1024;
const MAX_RESPONSE_BYTES: usize = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpstreamError {
    Timeout,
    Connect,
    RateLimited { retry_after_seconds: Option<u64> },
    Status(u16),
    Malformed,
}

impl UpstreamError {
    /// Worth one retry against the same endpoint.
    pub fn is_transient(self) -> bool {
        matches!(self, Self::Connect | Self::Status(500 | 502 | 503 | 504))
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct FunctionCall {
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub function: FunctionCall,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AssistantMessage {
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub tool_calls: Option<Vec<ToolCall>>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub prompt_tokens: u64,
    #[serde(default)]
    pub completion_tokens: u64,
}

#[derive(Deserialize)]
struct Choice {
    message: AssistantMessage,
}

#[derive(Deserialize)]
struct Completion {
    choices: Vec<Choice>,
    #[serde(default)]
    usage: Option<Usage>,
}

pub struct LlmClient {
    http: reqwest::Client,
    endpoint: LlmEndpoint,
}

impl LlmClient {
    /// `direct` disables proxies (dedicated and customer endpoints); `pin`
    /// fixes the addresses a host name may connect to. Redirects are never
    /// followed, so credentials cannot reach another host.
    pub fn new(
        endpoint: LlmEndpoint,
        direct: bool,
        pin: Option<&(String, Vec<SocketAddr>)>,
    ) -> Result<Self, UpstreamError> {
        let mut builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5));
        if direct {
            builder = builder.no_proxy();
        }
        if let Some((host, addrs)) = pin {
            builder = builder.resolve_to_addrs(host, addrs);
        }
        let http = builder.build().map_err(|_| UpstreamError::Connect)?;
        Ok(Self { http, endpoint })
    }

    pub async fn chat(
        &self,
        messages: &[Value],
        tools: &Value,
        timeout: Duration,
    ) -> Result<(AssistantMessage, Usage), UpstreamError> {
        let model = &self.endpoint.model;
        let mut body = json!({
            "model": model,
            "messages": messages,
            "tools": tools,
            "tool_choice": "auto",
        });
        // Newer OpenAI models only accept `max_completion_tokens`.
        let cap_field = if model.starts_with("gpt-5") || model.starts_with("gpt-6") {
            "max_completion_tokens"
        } else {
            body["temperature"] = json!(0);
            "max_tokens"
        };
        body[cap_field] = json!(MAX_OUTPUT_TOKENS);

        let classify = |e: reqwest::Error| {
            if e.is_timeout() {
                UpstreamError::Timeout
            } else {
                UpstreamError::Connect
            }
        };
        let mut response = self
            .http
            .post(self.endpoint.chat_completions_url())
            .bearer_auth(self.endpoint.api_key.expose())
            .timeout(timeout)
            .json(&body)
            .send()
            .await
            .map_err(classify)?;

        let status = response.status();
        if status.as_u16() == 429 {
            let retry_after_seconds = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse().ok());
            return Err(UpstreamError::RateLimited {
                retry_after_seconds,
            });
        }
        if !status.is_success() {
            return Err(UpstreamError::Status(status.as_u16()));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(classify)? {
            if bytes.len() + chunk.len() > MAX_RESPONSE_BYTES {
                return Err(UpstreamError::Malformed);
            }
            bytes.extend_from_slice(&chunk);
        }
        let completion: Completion =
            serde_json::from_slice(&bytes).map_err(|_| UpstreamError::Malformed)?;
        let usage = completion.usage.unwrap_or_default();
        completion
            .choices
            .into_iter()
            .next()
            .map(|c| (c.message, usage))
            .ok_or(UpstreamError::Malformed)
    }
}
