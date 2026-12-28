//! OpenAI provider adapter (FR-7).
//!
//! Hits `POST /v1/chat/completions` with `Bearer` auth. Maps the response into
//! [`ProviderResponse`]; maps every failure mode into
//! [`anseo_core::ProviderErrorKind`].

use async_trait::async_trait;
use std::time::Duration;

use anseo_core::{ProviderName, Secret};

use crate::wire::WireRequest;
use crate::{
    map_reqwest_err, HttpClient, Provider, ProviderError, ProviderRequest, ProviderResponse,
};

/// Default OpenAI base URL. Overridable via `OpenAiProvider::with_base_url`
/// for tests against wiremock.
pub const DEFAULT_OPENAI_BASE_URL: &str = "https://api.openai.com";

/// Allowlist of supported models. Pre-flight validation rejects anything outside
/// this set so we never burn API credits on a typo (FR-9 AC).
/// Story 60.4: added GPT-6 Luna (Tier 1), frontier models, and web-search variants.
pub const SUPPORTED_MODELS: &[&str] = &[
    // Story 60.4 — new models
    "gpt-6-luna",
    "gpt-6.3-astra",
    "gpt-6-3-astra",
    "gpt-4o",
    "gpt-4o-web_search",
    "gpt-4o-search-preview",
    "gpt-4o-search-preview-2025-03-11",
    // Legacy models (backward compatibility)
    "gpt-4o-2024-08-06",
    "gpt-4o-mini-2024-07-18",
    "gpt-4-turbo-2024-04-09",
    "gpt-3.5-turbo-0125",
];

pub struct OpenAiProvider {
    http: HttpClient,
}

impl OpenAiProvider {
    pub fn new(api_key: Secret) -> Self {
        Self::with_base_url(api_key, DEFAULT_OPENAI_BASE_URL)
    }

    pub fn with_base_url(api_key: Secret, base_url: impl Into<String>) -> Self {
        Self {
            http: HttpClient::new(api_key, base_url),
        }
    }
}

#[async_trait]
impl Provider for OpenAiProvider {
    fn name(&self) -> ProviderName {
        ProviderName::Openai
    }

    fn validate_model(&self, model: &str) -> Result<String, ProviderError> {
        if SUPPORTED_MODELS.contains(&model) {
            Ok(model.to_string())
        } else {
            Err(ProviderError::unsupported_model(format!(
                "unsupported OpenAI model `{model}` (supported: {})",
                SUPPORTED_MODELS.join(", ")
            )))
        }
    }

    async fn run(&self, request: ProviderRequest) -> Result<ProviderResponse, ProviderError> {
        self.http.validate_endpoint(&ProviderName::Openai)?;
        // Chat Completions has no `web_search` tool; it lives on the Responses
        // API. `*-search-preview` models search natively on Chat Completions.
        let mut wire = WireRequest::new(&request);
        wire.default_output_limit();
        let use_responses = wire.search && !wire.model.contains("search-preview");
        let (path, body) = if use_responses {
            ("/v1/responses", build_responses_body(&request, wire))
        } else {
            ("/v1/chat/completions", build_chat_body(&request, wire))
        };
        let url = format!("{}{path}", self.http.base_url());

        let response = self
            .http
            .inner()
            .post(&url)
            .bearer_auth(self.http.api_key().expose())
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
            ProviderError::invalid_response(format!("non-JSON OpenAI response: {e}"))
        })?;

        let message_text = if use_responses {
            extract_responses_text(&raw).ok_or_else(|| {
                ProviderError::invalid_response("OpenAI response missing output[].content[].text")
            })?
        } else {
            extract_message_text(&raw).ok_or_else(|| {
                ProviderError::invalid_response(
                    "OpenAI response missing choices[0].message.content",
                )
            })?
        };

        let model = raw
            .get("model")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| request.model.clone());

        Ok(ProviderResponse {
            provider: ProviderName::Openai,
            model,
            region: None,
            raw_response: raw,
            message_text,
        })
    }
}

fn build_chat_body(request: &ProviderRequest, wire: WireRequest) -> serde_json::Value {
    // Start from the user's request_parameters (temperature, top_p, etc) and
    // overlay model + messages so the orchestrator can't accidentally pass a
    // conflicting `model` field.
    let mut obj = wire.params;
    obj.remove("top_k");
    // OpenAI GPT-6 (and GPT-5 / reasoning) Chat Completions models require
    // max_completion_tokens instead of the legacy max_tokens parameter.
    if wire.model.starts_with("gpt-6") {
        if let Some(limit) = obj.remove("max_tokens") {
            obj.insert("max_completion_tokens".into(), limit);
        }
    }
    if wire.model.contains("search-preview") {
        // Search-preview models reject sampling parameters.
        obj.remove("temperature");
        obj.remove("top_p");
    }
    obj.insert("model".into(), wire.model.into());
    obj.insert(
        "messages".into(),
        serde_json::json!([
            {"role": "user", "content": request.prompt_text}
        ]),
    );
    serde_json::Value::Object(obj)
}

/// Cap on billable searches per run.
const MAX_WEB_SEARCHES: u32 = 2;

fn build_responses_body(request: &ProviderRequest, wire: WireRequest) -> serde_json::Value {
    let mut params = wire.params;
    let mut body = serde_json::json!({
        "model": wire.model,
        "input": request.prompt_text,
        "tools": [{"type": "web_search"}],
        "max_tool_calls": MAX_WEB_SEARCHES,
    });
    for (from, to) in [
        ("temperature", "temperature"),
        ("top_p", "top_p"),
        ("max_tokens", "max_output_tokens"),
    ] {
        if let Some(value) = params.remove(from) {
            body[to] = value;
        }
    }
    body
}

fn extract_responses_text(raw: &serde_json::Value) -> Option<String> {
    let text = raw
        .get("output")?
        .as_array()?
        .iter()
        .filter_map(|item| item.get("content")?.as_array())
        .flatten()
        .filter(|part| part.get("type").and_then(|v| v.as_str()) == Some("output_text"))
        .filter_map(|part| part.get("text")?.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    (!text.is_empty()).then_some(text)
}

fn extract_message_text(raw: &serde_json::Value) -> Option<String> {
    raw.get("choices")?
        .get(0)?
        .get("message")?
        .get("content")?
        .as_str()
        .map(str::to_string)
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

/// Convenience constructor used by tests that need a `ProviderRequest`
/// targeting a fast-failing remote endpoint.
#[doc(hidden)]
pub fn _doctest_ctor() -> OpenAiProvider {
    OpenAiProvider::new(Secret::new("test"))
}

#[allow(dead_code)]
const _DEFAULT_TIMEOUT_SANITY: Duration = Duration::from_secs(60);

#[cfg(test)]
mod tests {
    use super::*;
    use anseo_core::ProviderErrorKind;

    #[test]
    fn validate_model_accepts_supported() {
        let p = OpenAiProvider::new(Secret::new("test"));
        assert!(p.validate_model("gpt-4o-2024-08-06").is_ok());
    }

    #[test]
    fn validate_model_rejects_unknown() {
        let p = OpenAiProvider::new(Secret::new("test"));
        let err = p.validate_model("gpt-77").unwrap_err();
        assert_eq!(err.kind, ProviderErrorKind::ProviderUnsupportedModel);
        assert!(err.message.contains("gpt-77"));
    }

    /// Run one request against a wiremock server; return (path, body).
    async fn send(model: &str, params: serde_json::Value) -> (String, serde_json::Value) {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "choices": [{"message": {"content": "ok"}}],
                    "output": [{"type": "message", "content": [{"type": "output_text", "text": "ok"}]}],
                })),
            )
            .mount(&server)
            .await;
        OpenAiProvider::with_base_url(Secret::new("test"), server.uri())
            .run(ProviderRequest::new("q", model).with_parameters(params))
            .await
            .expect("run");
        let sent = server.received_requests().await.expect("recorded");
        (
            sent[0].url.path().to_string(),
            sent[0].body_json().expect("json body"),
        )
    }

    #[tokio::test]
    async fn web_search_uses_responses_api_with_base_model() {
        for (model, params) in [
            ("gpt-4o-web_search", serde_json::json!({})),
            ("gpt-4o", serde_json::json!({"web_search": true})),
        ] {
            let (path, body) = send(model, params).await;
            assert_eq!(path, "/v1/responses");
            assert_eq!(
                body,
                serde_json::json!({
                    "model": "gpt-4o",
                    "input": "q",
                    "tools": [{"type": "web_search"}],
                    "max_tool_calls": 2,
                    "max_output_tokens": 1024,
                })
            );
        }
    }

    #[tokio::test]
    async fn search_preview_is_a_real_model_on_chat_completions() {
        let (path, body) = send("gpt-4o-search-preview", serde_json::json!({})).await;
        assert_eq!(path, "/v1/chat/completions");
        assert_eq!(body["model"], "gpt-4o-search-preview");
        assert!(body.get("tools").is_none());
        assert_eq!(body["max_tokens"], 1024);
    }

    #[test]
    fn classify_status_maps_401_to_unauthorized() {
        assert_eq!(
            classify_status(401, "auth fail").kind,
            ProviderErrorKind::ProviderUnauthorized
        );
    }

    #[test]
    fn classify_status_maps_429_to_rate_limited() {
        assert_eq!(
            classify_status(429, "slow down").kind,
            ProviderErrorKind::ProviderRateLimited
        );
    }

    #[test]
    fn classify_status_maps_5xx() {
        assert_eq!(
            classify_status(503, "down").kind,
            ProviderErrorKind::Provider5xx
        );
    }

    #[test]
    fn extract_message_text_from_canonical_shape() {
        let raw = serde_json::json!({
            "choices": [
                {"message": {"role": "assistant", "content": "hello"}}
            ]
        });
        assert_eq!(extract_message_text(&raw).as_deref(), Some("hello"));
    }

    #[test]
    fn build_chat_body_uses_max_completion_tokens_for_gpt6_models() {
        for model in ["gpt-6-luna", "gpt-6.3-astra"] {
            let req = ProviderRequest::new("hello", model);
            let mut wire = WireRequest::new(&req);
            wire.default_output_limit();
            let body = build_chat_body(&req, wire);
            assert_eq!(body["max_completion_tokens"], serde_json::json!(1024));
            assert!(body.get("max_tokens").is_none());
            assert_eq!(body["model"], serde_json::json!(model));
        }
        // Legacy gpt-4o continues to send max_tokens
        let legacy_req = ProviderRequest::new("hello", "gpt-4o-2024-08-06");
        let mut legacy_wire = WireRequest::new(&legacy_req);
        legacy_wire.default_output_limit();
        let legacy_body = build_chat_body(&legacy_req, legacy_wire);
        assert_eq!(legacy_body["max_tokens"], serde_json::json!(1024));
        assert!(legacy_body.get("max_completion_tokens").is_none());
    }
}
