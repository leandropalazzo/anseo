//! Mistral provider adapter — Phase 2 Story 11.2.
//!
//! Mistral exposes an OpenAI-compatible `POST /v1/chat/completions` endpoint
//! at `api.mistral.ai`. Same wire shape as OpenAI; the model allowlist is
//! the Mistral-specific bit.

use async_trait::async_trait;

use anseo_core::{ProviderName, Secret, DEFAULT_MISTRAL_MODEL};

use crate::wire::WireRequest;
use crate::{
    map_reqwest_err, HttpClient, Provider, ProviderError, ProviderRequest, ProviderResponse,
};

pub const DEFAULT_MISTRAL_BASE_URL: &str = "https://api.mistral.ai";

/// Story 60.4: added "mistral-large" non-floating alias (Tier 1 exact allowlist).
pub const SUPPORTED_MODELS: &[&str] = &[
    DEFAULT_MISTRAL_MODEL, // "mistral-large-2411"
    "mistral-large",       // non-floating alias; Tier 1 exact allowlist
    "mistral-large-latest",
    "mistral-medium-latest",
    "mistral-small-latest",
    "open-mistral-7b",
    "open-mixtral-8x7b",
];

pub struct MistralProvider {
    http: HttpClient,
}

impl MistralProvider {
    pub fn new(api_key: Secret) -> Self {
        Self::with_base_url(api_key, DEFAULT_MISTRAL_BASE_URL)
    }

    pub fn with_base_url(api_key: Secret, base_url: impl Into<String>) -> Self {
        Self {
            http: HttpClient::new(api_key, base_url),
        }
    }
}

#[async_trait]
impl Provider for MistralProvider {
    fn name(&self) -> ProviderName {
        ProviderName::Mistral
    }

    fn supports_web_search(&self) -> bool {
        false
    }

    fn validate_model(&self, model: &str) -> Result<String, ProviderError> {
        if SUPPORTED_MODELS.contains(&model) {
            Ok(model.to_string())
        } else {
            Err(ProviderError::unsupported_model(format!(
                "unsupported Mistral model `{model}` (supported: {})",
                SUPPORTED_MODELS.join(", ")
            )))
        }
    }

    async fn run(&self, request: ProviderRequest) -> Result<ProviderResponse, ProviderError> {
        self.http.validate_endpoint(&ProviderName::Mistral)?;
        let url = format!("{}/v1/chat/completions", self.http.base_url());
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
            ProviderError::invalid_response(format!("non-JSON Mistral response: {e}"))
        })?;

        let message_text = extract_message_text(&raw).ok_or_else(|| {
            ProviderError::invalid_response("Mistral response missing choices[0].message.content")
        })?;

        let model = raw
            .get("model")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| request.model.clone());

        Ok(ProviderResponse {
            provider: ProviderName::Mistral,
            model,
            region: None,
            raw_response: raw,
            message_text,
        })
    }
}

fn build_chat_body(request: &ProviderRequest) -> serde_json::Value {
    let mut wire = WireRequest::new(request);
    wire.default_output_limit();
    let mut obj = wire.params;
    obj.remove("top_k");
    if let Some(seed) = obj.remove("seed") {
        obj.insert("random_seed".into(), seed);
    }
    obj.insert("model".into(), wire.model.into());
    obj.insert(
        "messages".into(),
        serde_json::json!([{"role": "user", "content": request.prompt_text}]),
    );
    serde_json::Value::Object(obj)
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
        let p = MistralProvider::new(Secret::new("test"));
        assert!(p.validate_model("mistral-large-latest").is_ok());
    }

    #[test]
    fn validate_model_rejects_unknown_with_unsupported_model_kind() {
        let p = MistralProvider::new(Secret::new("test"));
        let err = p.validate_model("mistral-99").unwrap_err();
        assert_eq!(err.kind, ProviderErrorKind::ProviderUnsupportedModel);
    }

    #[test]
    fn classify_status_maps_429() {
        assert_eq!(
            classify_status(429, "slow").kind,
            ProviderErrorKind::ProviderRateLimited
        );
    }

    #[test]
    fn build_chat_body_applies_default_max_tokens_cap() {
        let req = ProviderRequest::new("hello", DEFAULT_MISTRAL_MODEL);
        let body = build_chat_body(&req);
        assert_eq!(body["max_tokens"], serde_json::json!(1024));
        assert_eq!(body["model"], serde_json::json!(DEFAULT_MISTRAL_MODEL));
    }
}
