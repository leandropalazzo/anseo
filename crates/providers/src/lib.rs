//! Provider abstractions and Phase 1 LLM adapters (FR-7, FR-8, FR-9, FR-2).
//!
//! `crates/providers` owns:
//! - The [`Provider`] trait — the contract every LLM adapter implements so
//!   `apps/cli` and `apps/worker` can issue Prompt Runs without knowing whose
//!   API they're hitting.
//! - Phase 1 adapters: [`OpenAiProvider`], [`AnthropicProvider`]. Both use
//!   `reqwest` with a per-call timeout and map every failure mode into the
//!   closed [`anseo_core::ProviderErrorKind`] taxonomy.
//! - A pre-flight model allowlist used by `Provider::validate_model` so the
//!   CLI rejects unsupported model names *before* making any API call.
//! - A [`MockProvider`] for tests/CI — canned responses, configurable
//!   failures, no network.
//!
//! No HTTP details leak through the `Provider` trait: callers see only
//! [`ProviderRequest`] / [`ProviderResponse`] / [`ProviderError`].

pub mod anthropic;
pub mod cost;
pub mod egress;
pub mod gemini;
pub mod grok;
pub mod mistral;
pub mod mock;
pub mod openai;
pub mod openrouter;
pub mod orchestrator;
pub mod perplexity;
pub mod persistence;
pub mod plugin;
pub mod registry;
mod wire;

use async_trait::async_trait;
use std::sync::Arc;
use std::time::Duration;

use anseo_core::{ProviderErrorKind, ProviderName, RequestId, Secret};
use uuid::Uuid;

/// What the orchestrator sends to a provider for a single Prompt Run.
#[derive(Debug, Clone)]
pub struct ProviderRequest {
    pub prompt_text: String,
    /// Provider-specific model identifier. Already validated by
    /// [`Provider::validate_model`] before construction.
    pub model: String,
    /// Optional sampling parameters (temperature, max_tokens, top_p, …). Stored
    /// as opaque JSON so the schema remains stable across provider quirks.
    pub request_parameters: serde_json::Value,
    pub timeout: Duration,
    /// Correlation ID. Threaded into HTTP headers as `X-Anseo-Request-Id`.
    pub request_id: RequestId,
}

impl ProviderRequest {
    pub fn new(prompt_text: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            prompt_text: prompt_text.into(),
            model: model.into(),
            request_parameters: serde_json::json!({}),
            timeout: Duration::from_secs(60),
            request_id: RequestId::new(),
        }
    }

    pub fn with_parameters(mut self, params: serde_json::Value) -> Self {
        self.request_parameters = params;
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

/// What a provider returns on success.
#[derive(Debug, Clone)]
pub struct ProviderResponse {
    pub provider: ProviderName,
    pub model: String,
    /// Optional region hint (e.g. AWS region for Anthropic Bedrock proxy).
    /// `None` for the direct provider APIs we hit in Phase 1.
    pub region: Option<String>,
    /// Full raw response body, JSON-shaped. Persisted verbatim per NFR-1.
    pub raw_response: serde_json::Value,
    /// Best-effort flattened "what the model said" string used by extractors.
    /// Construction is provider-specific; see each adapter.
    pub message_text: String,
}

/// Structured provider failure. Maps cleanly into the
/// [`ProviderErrorKind`] taxonomy and into `error_kind` column rows.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{kind}: {message}")]
pub struct ProviderError {
    pub kind: ProviderErrorKind,
    pub message: String,
}

impl ProviderError {
    pub fn new(kind: ProviderErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(ProviderErrorKind::ProviderUnauthorized, message)
    }

    pub fn rate_limited(message: impl Into<String>) -> Self {
        Self::new(ProviderErrorKind::ProviderRateLimited, message)
    }

    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new(ProviderErrorKind::ProviderTimeout, message)
    }

    pub fn five_xx(message: impl Into<String>) -> Self {
        Self::new(ProviderErrorKind::Provider5xx, message)
    }

    pub fn invalid_response(message: impl Into<String>) -> Self {
        Self::new(ProviderErrorKind::ProviderInvalidResponse, message)
    }

    pub fn network(message: impl Into<String>) -> Self {
        Self::new(ProviderErrorKind::NetworkError, message)
    }

    /// Story 11.1: distinct "you asked for a model the adapter doesn't
    /// know" failure. Use instead of `invalid_response` for typo'd model
    /// strings so the operator can grep their config rather than
    /// hunting an opaque API response.
    pub fn unsupported_model(message: impl Into<String>) -> Self {
        Self::new(ProviderErrorKind::ProviderUnsupportedModel, message)
    }
}

/// Map a `reqwest::Error` to the closed Phase 1 taxonomy.
pub fn map_reqwest_err(err: reqwest::Error) -> ProviderError {
    // Error messages are persisted and returned to clients, and Gemini carries
    // the API key in the URL.
    let err = err.without_url();
    if err.is_timeout() {
        ProviderError::timeout(err.to_string())
    } else if err.is_connect() || err.is_request() {
        ProviderError::network(err.to_string())
    } else if let Some(status) = err.status() {
        match status.as_u16() {
            401 | 403 => ProviderError::unauthorized(err.to_string()),
            429 => ProviderError::rate_limited(err.to_string()),
            500..=599 => ProviderError::five_xx(err.to_string()),
            _ => ProviderError::invalid_response(err.to_string()),
        }
    } else {
        ProviderError::network(err.to_string())
    }
}

/// Story 60.3 — decision returned by [`PreFlightHook::pre_flight`].
pub enum PreFlightDecision {
    /// Credits debited; the provider call may proceed. Carry the receipt to
    /// [`PreFlightHook::on_success`] / [`PreFlightHook::on_provider_error`].
    Proceed(anseo_storage::repositories::credits::DebitReceipt),
    /// Org has insufficient credits; pause the run, do NOT call the provider.
    PauseInsufficientCredits,
    /// Already debited for this ref_id; return immediately with 0 provider
    /// calls and 0 additional debit. Do NOT call post_flight.
    SkipDuplicate,
    /// Story 60.4 — model rejected before any debit or provider call.
    /// Used for `openrouter/auto`, frontier models without BYOK, and other
    /// unsupported managed models. Zero debits; zero provider calls.
    RejectedBeforeDebit { error_code: String, message: String },
}

/// Story 60.3 — error from a [`PreFlightHook`] call.
#[derive(Debug, thiserror::Error)]
pub enum PreFlightError {
    #[error("storage error: {0}")]
    Storage(String),
    #[error("vault/cipher error: {0}")]
    Vault(String),
    /// Plan does not allow BYOK (Free/Starter/Pro). Callers must NOT silently
    /// fall back to managed execution; they must surface `byok_requires_agency_or_enterprise`.
    #[error("byok_requires_agency_or_enterprise")]
    ByokIneligible,
    /// `credential_mode = "byo_key"` requested but no key is stored for
    /// (org, project, provider).
    #[error("no BYO key configured for this provider")]
    ByokKeyNotFound,
}

/// Story 60.3 — credit-gate hook wired into [`Orchestrator`] between model
/// validation and the provider network call.
///
/// The concrete implementation (`BillingCreditGate`) lives in `apps/worker`;
/// this trait keeps the dependency direction clean: providers depends on
/// storage but NOT on anseo-billing.
#[async_trait]
pub trait PreFlightHook: Send + Sync {
    /// Called BEFORE the provider network call. Atomically debits credits
    /// (committed transaction) and records a durable pending-refund entry.
    ///
    /// `is_byok` is `true` when the run uses a BYO key (drives
    /// `EngineCreditTier::ByoKey` pricing instead of managed-tier pricing).
    ///
    /// `request_params` are the opaque request parameters from the
    /// [`ProviderRequest`]. The billing gate uses these to determine whether
    /// web search or grounding is enabled, upgrading the tier accordingly.
    ///
    /// Returns `Proceed(receipt)` on success, `PauseInsufficientCredits`
    /// when the org's balance is exhausted, or `Err` on a hard failure.
    #[allow(clippy::too_many_arguments)]
    async fn pre_flight(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        ref_id: &str,
        provider: &str,
        model: &str,
        is_byok: bool,
        request_params: &serde_json::Value,
    ) -> Result<PreFlightDecision, PreFlightError>;

    /// Called when `credential_mode == "byo_key"` to resolve and decrypt the
    /// org's stored BYO key for `provider` and return a per-run provider
    /// override.
    ///
    /// - `Ok(Some(provider))` — eligible plan + key found; use this provider.
    /// - `Ok(None)` — no key stored for (org, project, provider).
    /// - `Err(ByokIneligible)` — plan does not permit BYOK; caller must NOT
    ///   fall back to managed.
    /// - `Err(_)` — storage/vault error.
    ///
    /// Default impl returns `Ok(None)` (no BYOK resolution) so existing
    /// implementors that don't need BYOK continue to compile unchanged.
    async fn try_resolve_byo(
        &self,
        _org_id: Uuid,
        _project_id: Uuid,
        _provider: &str,
    ) -> Result<Option<Arc<dyn crate::Provider>>, PreFlightError> {
        Ok(None)
    }

    /// Story 60.3 — check whether a BYO key exists for (org, project, provider)
    /// WITHOUT performing a plan eligibility check. Used by `"auto"` credential
    /// mode to decide whether BYO resolution should be attempted.
    ///
    /// Default returns `false` (no key) so existing implementors not requiring
    /// BYOK continue to compile unchanged.
    async fn has_byo_key_stored(
        &self,
        _org_id: Uuid,
        _project_id: Uuid,
        _provider: &str,
    ) -> Result<bool, PreFlightError> {
        Ok(false)
    }

    /// Called AFTER a successful provider call. Removes the durable
    /// pending-refund entry. Failure is non-fatal (logged).
    async fn on_success(&self, org_id: Uuid, ref_id: &str) -> Result<(), PreFlightError>;

    /// Called AFTER a provider error that warrants a compensating refund.
    /// Issues the refund and removes the pending-refund entry.
    async fn on_provider_error(
        &self,
        org_id: Uuid,
        ref_id: &str,
        receipt: &anseo_storage::repositories::credits::DebitReceipt,
    ) -> Result<(), PreFlightError>;
}

/// Provider abstraction. Each adapter is a thin async wrapper around the
/// remote API.
#[async_trait]
pub trait Provider: Send + Sync {
    /// Identity. Always matches the corresponding [`ProviderName`] variant.
    fn name(&self) -> ProviderName;

    /// Pre-flight check before the orchestrator builds a [`ProviderRequest`].
    /// Returns the canonical model string the provider expects. Implementations
    /// must reject unsupported models with [`ProviderErrorKind::ProviderUnsupportedModel`]
    /// so the orchestrator can short-circuit before the network call (FR-9 AC).
    fn validate_model(&self, model: &str) -> Result<String, ProviderError>;

    /// Story 60.4 — whether `run` performs a web search when the request asks
    /// for one. Adapters that cannot must return `false`, so the orchestrator
    /// rejects the run instead of charging for a search that never happens.
    fn supports_web_search(&self) -> bool {
        true
    }

    /// Story 60.4 — the identity the billing gate prices. An adapter that
    /// buys through another vendor returns that vendor, because the model id
    /// and the cost are that vendor's.
    fn billing_provider(&self) -> ProviderName {
        self.name()
    }

    /// Issue a Prompt Run. The future MUST honor `request.timeout`.
    async fn run(&self, request: ProviderRequest) -> Result<ProviderResponse, ProviderError>;
}

/// Shared HTTP client configuration. Both Phase 1 adapters consume this.
#[derive(Clone)]
pub struct HttpClient {
    inner: reqwest::Client,
    api_key: Secret,
    base_url: String,
}

impl HttpClient {
    pub fn new(api_key: Secret, base_url: impl Into<String>) -> Self {
        let inner = reqwest::Client::builder()
            // Per-request timeouts are applied via `Request::with_timeout`;
            // this is an upper bound across pool reuse / DNS resolution.
            .pool_idle_timeout(Some(Duration::from_secs(90)))
            .user_agent("anseo/0.1 (+https://anseo.ai)")
            .build()
            .expect("reqwest client builder always succeeds with default config");
        Self {
            inner,
            api_key,
            base_url: base_url.into(),
        }
    }

    pub fn inner(&self) -> &reqwest::Client {
        &self.inner
    }

    pub fn api_key(&self) -> &Secret {
        &self.api_key
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn validate_endpoint(&self, provider: &ProviderName) -> Result<(), ProviderError> {
        egress::validate_provider_base_url(provider, &self.base_url)
    }
}

impl std::fmt::Debug for HttpClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Intentionally omit the Secret. Even though `Secret`'s own Debug
        // redacts, omitting is one fewer chance for a future change to leak.
        f.debug_struct("HttpClient")
            .field("base_url", &self.base_url)
            .finish()
    }
}

pub use anthropic::AnthropicProvider;
pub use mock::MockProvider;
pub use openai::OpenAiProvider;
pub use orchestrator::{
    Orchestrator, OrchestratorFilter, PromptRunRecord, PromptRunStatus, ProviderRegistry,
    RunSummary,
};
pub use plugin::PluginProvider;
pub use registry::build_byo_provider;

#[cfg(test)]
mod lib_tests {
    use super::*;

    #[test]
    fn error_constructors_set_the_right_taxonomy_kind() {
        // Each helper must map to its dedicated closed-taxonomy variant — the
        // orchestrator persists `kind` to the `error_kind` column, so a wrong
        // mapping silently mislabels failures.
        assert_eq!(
            ProviderError::unauthorized("x").kind,
            ProviderErrorKind::ProviderUnauthorized
        );
        assert_eq!(
            ProviderError::rate_limited("x").kind,
            ProviderErrorKind::ProviderRateLimited
        );
        assert_eq!(
            ProviderError::timeout("x").kind,
            ProviderErrorKind::ProviderTimeout
        );
        assert_eq!(
            ProviderError::five_xx("x").kind,
            ProviderErrorKind::Provider5xx
        );
        assert_eq!(
            ProviderError::invalid_response("x").kind,
            ProviderErrorKind::ProviderInvalidResponse
        );
        assert_eq!(
            ProviderError::network("x").kind,
            ProviderErrorKind::NetworkError
        );
        assert_eq!(
            ProviderError::unsupported_model("x").kind,
            ProviderErrorKind::ProviderUnsupportedModel
        );
    }

    #[test]
    fn error_display_includes_kind_and_message() {
        // `#[error("{kind}: {message}")]` — both halves must surface so logs are
        // greppable by kind AND carry the upstream detail.
        let err = ProviderError::rate_limited("slow down please");
        let rendered = err.to_string();
        assert!(rendered.contains("slow down please"), "{rendered}");
        // The kind's Display is the leading segment.
        assert!(
            rendered.starts_with(&ProviderErrorKind::ProviderRateLimited.to_string()),
            "{rendered}"
        );
    }

    #[test]
    fn request_new_sets_sane_defaults() {
        let req = ProviderRequest::new("hello", "gpt-4o");
        assert_eq!(req.prompt_text, "hello");
        assert_eq!(req.model, "gpt-4o");
        // Default timeout is 60s and parameters default to an empty object.
        assert_eq!(req.timeout, Duration::from_secs(60));
        assert_eq!(req.request_parameters, serde_json::json!({}));
    }

    #[test]
    fn request_builders_override_defaults() {
        let params = serde_json::json!({ "temperature": 0, "max_tokens": 256 });
        let req = ProviderRequest::new("hi", "m")
            .with_parameters(params.clone())
            .with_timeout(Duration::from_millis(250));
        assert_eq!(req.request_parameters, params);
        assert_eq!(req.timeout, Duration::from_millis(250));
        // Unrelated fields are untouched by the builders.
        assert_eq!(req.prompt_text, "hi");
        assert_eq!(req.model, "m");
    }

    #[test]
    fn http_client_exposes_config_and_redacts_secret_in_debug() {
        let client = HttpClient::new(Secret::new("sk-super-secret"), "https://api.example.com");
        assert_eq!(client.base_url(), "https://api.example.com");
        assert_eq!(client.api_key().expose(), "sk-super-secret");
        // Debug must NOT leak the API key (it's omitted from the struct entirely).
        let dbg = format!("{client:?}");
        assert!(!dbg.contains("sk-super-secret"), "secret leaked: {dbg}");
        assert!(dbg.contains("api.example.com"), "base_url missing: {dbg}");
    }
}
