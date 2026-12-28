//! Anthropic provider adapter (FR-8).
//!
//! Hits `POST /v1/messages` with `x-api-key` + `anthropic-version` headers.
//! Same error-taxonomy mapping as the OpenAI adapter.

use async_trait::async_trait;

use anseo_core::{ProviderName, Secret};

use crate::wire::WireRequest;
use crate::{
    map_reqwest_err, HttpClient, Provider, ProviderError, ProviderRequest, ProviderResponse,
};

pub const DEFAULT_ANTHROPIC_BASE_URL: &str = "https://api.anthropic.com";
pub const ANTHROPIC_VERSION: &str = "2023-06-01";

/// Story 60.4: added Claude Haiku 5.5 (Tier 1), Sonnet 5.6 (web-search), Fable (frontier).
pub const SUPPORTED_MODELS: &[&str] = &[
    // Story 60.4 — new models
    "claude-haiku-5-5",
    "claude-haiku-5.5",
    "claude-5-5-haiku",
    "claude-sonnet-5-6",
    "claude-sonnet-5.6",
    "claude-sonnet-5-6-web_search",
    "claude-fable",
    "claude-fable-5.2",
    "claude-fable-5-2",
    // Legacy models (backward compatibility)
    "claude-3-5-sonnet-20241022",
    "claude-3-5-haiku-20241022",
    "claude-3-opus-20240229",
    "claude-3-sonnet-20240229",
    "claude-3-haiku-20240307",
];

pub struct AnthropicProvider {
    http: HttpClient,
}

impl AnthropicProvider {
    pub fn new(api_key: Secret) -> Self {
        Self::with_base_url(api_key, DEFAULT_ANTHROPIC_BASE_URL)
    }

    pub fn with_base_url(api_key: Secret, base_url: impl Into<String>) -> Self {
        Self {
            http: HttpClient::new(api_key, base_url),
        }
    }
}

#[async_trait]
impl Provider for AnthropicProvider {
    fn name(&self) -> ProviderName {
        ProviderName::Anthropic
    }

    fn validate_model(&self, model: &str) -> Result<String, ProviderError> {
        if SUPPORTED_MODELS.contains(&model) {
            Ok(model.to_string())
        } else {
            Err(ProviderError::unsupported_model(format!(
                "unsupported Anthropic model `{model}` (supported: {})",
                SUPPORTED_MODELS.join(", ")
            )))
        }
    }

    async fn run(&self, request: ProviderRequest) -> Result<ProviderResponse, ProviderError> {
        self.http.validate_endpoint(&ProviderName::Anthropic)?;
        let url = format!("{}/v1/messages", self.http.base_url());
        let body = build_messages_body(&request);

        let response = self
            .http
            .inner()
            .post(&url)
            .header("x-api-key", self.http.api_key().expose())
            .header("anthropic-version", ANTHROPIC_VERSION)
            .header("X-Anseo-Request-Id", request.request_id.to_string())
            .timeout(request.timeout)
            .json(&body)
            .send()
            .await
            .map_err(map_reqwest_err)?;

        let status = response.status();
        let raw_text = response.text().await.map_err(map_reqwest_err)?;

        if !status.is_success() {
            return Err(classify_status(status.as_u16(), &raw_text));
        }

        let raw: serde_json::Value = serde_json::from_str(&raw_text).map_err(|e| {
            ProviderError::invalid_response(format!("non-JSON Anthropic response: {e}"))
        })?;

        let message_text = extract_message_text(&raw).ok_or_else(|| {
            ProviderError::invalid_response(
                "Anthropic response missing content[*].text or content[*].type=text",
            )
        })?;

        let model = raw
            .get("model")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| request.model.clone());

        Ok(ProviderResponse {
            provider: ProviderName::Anthropic,
            model,
            region: None,
            raw_response: raw,
            message_text,
        })
    }
}

/// Cap on billable searches per run.
const MAX_WEB_SEARCHES: u32 = 2;

fn build_messages_body(request: &ProviderRequest) -> serde_json::Value {
    let wire = WireRequest::new(request);
    let mut obj = wire.params;
    // The Messages API rejects these OpenAI-style fields.
    for key in ["seed", "presence_penalty", "frequency_penalty"] {
        obj.remove(key);
    }
    if let Some(stop) = obj.remove("stop") {
        let stop = match stop {
            serde_json::Value::String(s) => serde_json::json!([s]),
            other => other,
        };
        obj.insert("stop_sequences".into(), stop);
    }
    if wire.search {
        let tools = obj.entry("tools").or_insert_with(|| serde_json::json!([]));
        if let Some(tools) = tools.as_array_mut() {
            tools.push(serde_json::json!({
                "type": "web_search_20250305",
                "name": "web_search",
                "max_uses": MAX_WEB_SEARCHES,
            }));
        }
    }
    obj.insert("model".into(), wire.model.into());
    obj.entry("max_tokens")
        .or_insert(serde_json::Value::from(1024));
    obj.insert(
        "messages".into(),
        serde_json::json!([
            {"role": "user", "content": request.prompt_text}
        ]),
    );
    serde_json::Value::Object(obj)
}

fn extract_message_text(raw: &serde_json::Value) -> Option<String> {
    // Anthropic responses have `content: [{type: "text", text: "…"}]`.
    let arr = raw.get("content")?.as_array()?;
    let mut out = String::new();
    for block in arr {
        let kind = block.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if kind != "text" {
            continue;
        }
        if let Some(t) = block.get("text").and_then(|v| v.as_str()) {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(t);
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn classify_status(status: u16, body: &str) -> ProviderError {
    let truncated_body = body.chars().take(400).collect::<String>();
    match status {
        401 | 403 => ProviderError::unauthorized(format!("HTTP {status}: {truncated_body}")),
        429 => ProviderError::rate_limited(format!("HTTP {status}: {truncated_body}")),
        500..=599 => ProviderError::five_xx(format!("HTTP {status}: {truncated_body}")),
        _ => ProviderError::invalid_response(format!("HTTP {status}: {truncated_body}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anseo_core::ProviderErrorKind;

    #[test]
    fn validate_model_accepts_supported() {
        let p = AnthropicProvider::new(Secret::new("test"));
        assert!(p.validate_model("claude-3-5-sonnet-20241022").is_ok());
    }

    #[test]
    fn validate_model_rejects_unknown() {
        let p = AnthropicProvider::new(Secret::new("test"));
        let err = p.validate_model("claude-99").unwrap_err();
        assert_eq!(err.kind, ProviderErrorKind::ProviderUnsupportedModel);
    }

    #[tokio::test]
    async fn web_search_sends_base_model_and_server_tool() {
        for (model, params) in [
            ("claude-sonnet-5-6-web_search", serde_json::json!({})),
            ("claude-sonnet-5-6", serde_json::json!({"web_search": true})),
        ] {
            let server = wiremock::MockServer::start().await;
            wiremock::Mock::given(wiremock::matchers::path("/v1/messages"))
                .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({"content": [{"type": "text", "text": "ok"}]}),
                ))
                .mount(&server)
                .await;
            AnthropicProvider::with_base_url(Secret::new("test"), server.uri())
                .run(ProviderRequest::new("q", model).with_parameters(params))
                .await
                .expect("run");
            let sent = server.received_requests().await.expect("recorded");
            let body: serde_json::Value = sent[0].body_json().expect("json body");
            assert_eq!(
                body,
                serde_json::json!({
                    "model": "claude-sonnet-5-6",
                    "max_tokens": 1024,
                    "messages": [{"role": "user", "content": "q"}],
                    "tools": [{"type": "web_search_20250305", "name": "web_search", "max_uses": 2}],
                })
            );
        }
    }

    #[test]
    fn extract_concatenates_text_blocks() {
        let raw = serde_json::json!({
            "content": [
                {"type": "text", "text": "alpha"},
                {"type": "tool_use", "name": "x"},
                {"type": "text", "text": "beta"}
            ]
        });
        assert_eq!(extract_message_text(&raw).as_deref(), Some("alpha\nbeta"));
    }

    #[test]
    fn classify_status_maps_429() {
        assert_eq!(
            classify_status(429, "slow").kind,
            ProviderErrorKind::ProviderRateLimited
        );
    }
}
