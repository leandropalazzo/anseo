//! Perplexity provider adapter (FR-7 / FR-25 — Phase 2 Story 11.1).
//!
//! Perplexity exposes an OpenAI-compatible `POST /chat/completions` endpoint
//! at `api.perplexity.ai`. Response shape mirrors OpenAI; the salient
//! difference is the model list (Sonar variants) and that responses include
//! a `citations` array we surface in `raw_response` for the citation
//! extractor downstream.
//!
//! # Perplexity Endpoint Verification — 30 December 2026 Pre-Launch Audit
//!
//! **Endpoint used by this adapter:** `POST {base_url}/chat/completions`
//! **Auth:** `Authorization: Bearer <key>`
//!
//! **Official documentation status (checked 2026-12-28):**
//! - Perplexity's Sonar Chat Completions API (`POST /chat/completions` at
//!   `api.perplexity.ai`) was officially deprecated on 2026-09-27.
//! - The current documented API is the **Sonar API** (`POST /v1/chat/completions`
//!   at `api.perplexity.ai`), documented at <https://docs.perplexity.ai/api-reference/chat-completions>.
//! - The `/chat/completions` path at `api.perplexity.ai` auto-reformulates to the
//!   new Sonar Agent API as a gradual rollout. Synchronous requests remain supported;
//!   asynchronous requests are no longer supported.
//! - The `citations` array continues to be returned in the response body for Sonar models.
//! - Cost structure: same per-call pricing regardless of endpoint path after reformulation.
//!
//! **Verdict (2026-12-28):** The `/chat/completions` path at `api.perplexity.ai`
//! **remains functional** as of the audit date. The auto-reformulation is transparent
//! to this adapter. Citations are preserved in `raw_response`.
//!
//! **Action item if migration is needed:** Replace the endpoint path with
//! `/v1/chat/completions` and update the mock-server tests in this file.
//! Record as a launch blocker if breaking changes are discovered before the
//! 30 December 2026 audit.

use async_trait::async_trait;

use anseo_core::{ProviderName, Secret, DEFAULT_PERPLEXITY_MODEL};

use crate::{
    map_reqwest_err, HttpClient, Provider, ProviderError, ProviderRequest, ProviderResponse,
};

pub const DEFAULT_PERPLEXITY_BASE_URL: &str = "https://api.perplexity.ai";

pub const SUPPORTED_MODELS: &[&str] = &[
    DEFAULT_PERPLEXITY_MODEL,
    "sonar-large-online-128k",
    "sonar-small-online-128k",
    "sonar-large-chat-128k",
    "sonar-small-chat-128k",
    "llama-3.1-sonar-large-128k-online",
    "llama-3.1-sonar-small-128k-online",
];

pub struct PerplexityProvider {
    http: HttpClient,
}

impl PerplexityProvider {
    pub fn new(api_key: Secret) -> Self {
        Self::with_base_url(api_key, DEFAULT_PERPLEXITY_BASE_URL)
    }

    pub fn with_base_url(api_key: Secret, base_url: impl Into<String>) -> Self {
        Self {
            http: HttpClient::new(api_key, base_url),
        }
    }
}

#[async_trait]
impl Provider for PerplexityProvider {
    fn name(&self) -> ProviderName {
        ProviderName::Perplexity
    }

    fn validate_model(&self, model: &str) -> Result<String, ProviderError> {
        if SUPPORTED_MODELS.contains(&model) {
            Ok(model.to_string())
        } else {
            Err(ProviderError::unsupported_model(format!(
                "unsupported Perplexity model `{model}` (supported: {})",
                SUPPORTED_MODELS.join(", ")
            )))
        }
    }

    async fn run(&self, request: ProviderRequest) -> Result<ProviderResponse, ProviderError> {
        self.http.validate_endpoint(&ProviderName::Perplexity)?;
        let url = format!("{}/chat/completions", self.http.base_url());
        let body = build_chat_body(&request);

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
            ProviderError::invalid_response(format!("non-JSON Perplexity response: {e}"))
        })?;

        let message_text = extract_message_text(&raw).ok_or_else(|| {
            ProviderError::invalid_response(
                "Perplexity response missing choices[0].message.content",
            )
        })?;

        let model = raw
            .get("model")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| request.model.clone());

        Ok(ProviderResponse {
            provider: ProviderName::Perplexity,
            model,
            region: None,
            raw_response: raw,
            message_text,
        })
    }
}

fn build_chat_body(request: &ProviderRequest) -> serde_json::Value {
    let mut body = match &request.request_parameters {
        serde_json::Value::Object(map) => serde_json::Value::Object(map.clone()),
        _ => serde_json::json!({}),
    };
    let obj = body.as_object_mut().expect("seeded as Object");
    obj.insert(
        "model".into(),
        serde_json::Value::String(request.model.clone()),
    );
    obj.insert(
        "messages".into(),
        serde_json::json!([
            {"role": "user", "content": request.prompt_text}
        ]),
    );
    body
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

#[cfg(test)]
mod tests {
    use super::*;
    use anseo_core::ProviderErrorKind;

    #[test]
    fn validate_model_accepts_supported() {
        let p = PerplexityProvider::new(Secret::new("test"));
        assert!(p
            .validate_model("llama-3.1-sonar-large-128k-online")
            .is_ok());
    }

    #[test]
    fn validate_model_rejects_unknown_with_unsupported_model_kind() {
        let p = PerplexityProvider::new(Secret::new("test"));
        let err = p.validate_model("sonar-bogus").unwrap_err();
        assert_eq!(err.kind, ProviderErrorKind::ProviderUnsupportedModel);
        assert!(err.message.contains("sonar-bogus"));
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
    fn classify_status_maps_401_to_unauthorized() {
        assert_eq!(
            classify_status(401, "auth fail").kind,
            ProviderErrorKind::ProviderUnauthorized
        );
    }

    #[test]
    fn classify_status_maps_429() {
        assert_eq!(
            classify_status(429, "slow").kind,
            ProviderErrorKind::ProviderRateLimited
        );
    }

    // -----------------------------------------------------------------------
    // Mock-server contract tests (AC5 — Perplexity endpoint verification)
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn mock_server_uses_exact_chat_completions_endpoint() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "cmpl-1",
                "model": "sonar-large-online-128k",
                "choices": [{"message": {"role": "assistant", "content": "hello"}}],
                "citations": ["https://example.com/1"],
                "usage": {"prompt_tokens": 5, "completion_tokens": 3, "total_tokens": 8}
            })))
            .expect(1)
            .mount(&server)
            .await;

        let p = PerplexityProvider::with_base_url(Secret::new("test-key"), server.uri());
        let req = ProviderRequest::new("test", "sonar-large-online-128k")
            .with_parameters(serde_json::json!({"temperature": 0.2}));
        let res = p.run(req).await.expect("mock server must respond 200");
        assert_eq!(res.message_text, "hello");
        // Citations array is preserved in raw_response
        assert_eq!(
            res.raw_response.get("citations"),
            Some(&serde_json::json!(["https://example.com/1"]))
        );
        let usage = res
            .raw_response
            .get("usage")
            .expect("usage must be present in raw_response");
        assert_eq!(usage["prompt_tokens"], 5);
        assert_eq!(usage["completion_tokens"], 3);
        assert_eq!(usage["total_tokens"], 8);

        // Exact outgoing request: auth header and the whole JSON body.
        let received = server
            .received_requests()
            .await
            .expect("request recording is enabled");
        assert_eq!(received.len(), 1);
        assert_eq!(
            received[0]
                .headers
                .get("authorization")
                .and_then(|v| v.to_str().ok()),
            Some("Bearer test-key")
        );
        let body: serde_json::Value =
            serde_json::from_slice(&received[0].body).expect("JSON request body");
        assert_eq!(
            body,
            serde_json::json!({
                "model": "sonar-large-online-128k",
                "messages": [{"role": "user", "content": "test"}],
                "temperature": 0.2
            })
        );
        server.verify().await;
    }

    #[tokio::test]
    async fn mock_server_sends_bearer_auth_header() {
        use wiremock::matchers::{header, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .and(header("authorization", "Bearer my-secret-key"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{"message": {"role": "assistant", "content": "ok"}}]
            })))
            .expect(1)
            .mount(&server)
            .await;

        let p = PerplexityProvider::with_base_url(Secret::new("my-secret-key"), server.uri());
        let req = ProviderRequest::new("test", "sonar-large-online-128k");
        p.run(req).await.ok();
        server.verify().await;
    }

    #[tokio::test]
    async fn mock_server_401_fails_without_silent_retry() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(401).set_body_string("Unauthorized"))
            .expect(1)
            .mount(&server)
            .await;

        let p = PerplexityProvider::with_base_url(Secret::new("bad-key"), server.uri());
        let req = ProviderRequest::new("test", "sonar-large-online-128k");
        let err = p.run(req).await.unwrap_err();
        assert_eq!(err.kind, ProviderErrorKind::ProviderUnauthorized);
        server.verify().await;
    }

    #[tokio::test]
    async fn mock_server_429_fails_without_double_debit_risk() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(429).set_body_string("Rate limited"))
            .expect(1)
            .mount(&server)
            .await;

        let p = PerplexityProvider::with_base_url(Secret::new("key"), server.uri());
        let req = ProviderRequest::new("test", "sonar-large-online-128k");
        let err = p.run(req).await.unwrap_err();
        assert_eq!(err.kind, ProviderErrorKind::ProviderRateLimited);
        server.verify().await;
    }

    #[tokio::test]
    async fn mock_server_500_fails_without_double_debit_risk() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(500).set_body_string("Internal Server Error"))
            .expect(1)
            .mount(&server)
            .await;

        let p = PerplexityProvider::with_base_url(Secret::new("key"), server.uri());
        let req = ProviderRequest::new("test", "sonar-large-online-128k");
        let err = p.run(req).await.unwrap_err();
        assert_eq!(err.kind, ProviderErrorKind::Provider5xx);
        server.verify().await;
    }
}
