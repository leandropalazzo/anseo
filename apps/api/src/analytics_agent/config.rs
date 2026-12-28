//! Operator-side configuration of the Analytics Agent. Keys are held in
//! [`Secret`]; nothing here implements `Serialize`, and `Debug` redacts.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anseo_analytics::semantic::EngineConfig;
use anseo_core::Secret;
use serde::Deserialize;
use uuid::Uuid;

use super::ssrf::{HostResolver, SystemResolver};

pub const BASE_URL_ENV: &str = "ANSEO_ANALYTICS_LLM_BASE_URL";
pub const API_KEY_ENV: &str = "ANSEO_ANALYTICS_LLM_API_KEY";
pub const MODEL_ENV: &str = "ANSEO_ANALYTICS_LLM_MODEL";
/// JSON object `{"<org uuid>": {"base_url": …, "api_key": …, "model": …}}`.
pub const ZERO_EGRESS_ENV: &str = "ANSEO_ANALYTICS_ZERO_EGRESS_TENANTS";
pub const HOURLY_LIMIT_ENV: &str = "ANSEO_ANALYTICS_FAIR_USE_PER_HOUR";
pub const DAILY_LIMIT_ENV: &str = "ANSEO_ANALYTICS_FAIR_USE_PER_DAY";

pub const DEFAULT_HOURLY_LIMIT: u32 = 60;
pub const DEFAULT_DAILY_LIMIT: u32 = 500;
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// One OpenAI-compatible endpoint. `base_url` is normalized (no trailing `/`)
/// and ends in `/v1`.
#[derive(Debug, Clone)]
pub struct LlmEndpoint {
    pub base_url: String,
    pub api_key: Secret,
    pub model: String,
}

impl LlmEndpoint {
    /// Validate an operator-supplied endpoint. Operators may point at private
    /// addresses (self-hosted vLLM); customer endpoints are checked by
    /// [`super::ssrf`] instead.
    pub fn operator(base_url: &str, api_key: &str, model: &str) -> Option<Self> {
        let base_url = base_url.trim().trim_end_matches('/');
        let url = reqwest::Url::parse(base_url).ok()?;
        let ok = matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && base_url.ends_with("/v1");
        let (api_key, model) = (api_key.trim(), model.trim());
        if !ok || model.is_empty() || api_key.is_empty() {
            return None;
        }
        if !api_key.chars().all(|c| c.is_ascii_graphic()) {
            return None;
        }
        Some(Self {
            base_url: base_url.to_string(),
            api_key: Secret::new(api_key),
            model: model.to_string(),
        })
    }

    pub fn chat_completions_url(&self) -> String {
        format!("{}/chat/completions", self.base_url)
    }
}

/// Dedicated private vLLM tenants. Anything wrong here fails closed.
#[derive(Debug, Clone)]
pub enum ZeroEgress {
    /// `None` for a listed tenant whose endpoint is missing or invalid.
    Tenants(HashMap<Uuid, Option<LlmEndpoint>>),
    /// The configuration could not be read, so no tenant can be told apart
    /// from a dedicated one: every question is refused.
    Invalid,
}

#[derive(Deserialize)]
struct TenantEntry {
    base_url: Option<String>,
    api_key: Option<Secret>,
    model: Option<String>,
}

#[derive(Clone)]
pub struct AnalyticsAgentConfig {
    pub default_endpoint: Option<LlmEndpoint>,
    pub zero_egress: ZeroEgress,
    pub hourly_limit: u32,
    pub daily_limit: u32,
    pub timeout: Duration,
    pub engine: EngineConfig,
    pub(crate) resolver: Arc<dyn HostResolver>,
    pub(crate) allow_test_loopback: bool,
}

impl std::fmt::Debug for AnalyticsAgentConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnalyticsAgentConfig")
            .field("default_endpoint", &self.default_endpoint)
            .field("zero_egress", &self.zero_egress)
            .field("hourly_limit", &self.hourly_limit)
            .field("daily_limit", &self.daily_limit)
            .field("timeout", &self.timeout)
            .field("engine", &self.engine)
            .finish_non_exhaustive()
    }
}

impl Default for AnalyticsAgentConfig {
    /// Unconfigured: `POST /v1/analytics/ask` answers 503.
    fn default() -> Self {
        Self {
            default_endpoint: None,
            zero_egress: ZeroEgress::Tenants(HashMap::new()),
            hourly_limit: DEFAULT_HOURLY_LIMIT,
            daily_limit: DEFAULT_DAILY_LIMIT,
            timeout: DEFAULT_TIMEOUT,
            engine: EngineConfig::default(),
            resolver: Arc::new(SystemResolver),
            allow_test_loopback: false,
        }
    }
}

impl AnalyticsAgentConfig {
    pub fn from_env() -> Self {
        Self {
            engine: EngineConfig::from_env(),
            ..Self::from_lookup(|name| std::env::var(name).ok())
        }
    }

    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Self {
        let get = |name: &str| get(name).filter(|v| !v.trim().is_empty());
        let default_endpoint = match (get(BASE_URL_ENV), get(API_KEY_ENV), get(MODEL_ENV)) {
            (Some(url), Some(key), Some(model)) => LlmEndpoint::operator(&url, &key, &model),
            _ => None,
        };
        let zero_egress = match get(ZERO_EGRESS_ENV) {
            None => ZeroEgress::Tenants(HashMap::new()),
            Some(raw) => match serde_json::from_str::<HashMap<Uuid, TenantEntry>>(&raw) {
                Ok(entries) => ZeroEgress::Tenants(
                    entries
                        .into_iter()
                        .map(|(org, e)| {
                            let endpoint = e.base_url.zip(e.api_key).zip(e.model).and_then(
                                |((url, key), model)| {
                                    LlmEndpoint::operator(&url, key.expose(), &model)
                                },
                            );
                            (org, endpoint)
                        })
                        .collect(),
                ),
                Err(_) => {
                    // The parse error could quote the key: never log it.
                    tracing::error!(
                        event = "analytics_agent.zero_egress_invalid",
                        "{ZERO_EGRESS_ENV} is not valid; all Analytics Agent questions are refused"
                    );
                    ZeroEgress::Invalid
                }
            },
        };
        let limit = |name: &str, default: u32| {
            get(name)
                .and_then(|v| v.trim().parse::<u32>().ok())
                .unwrap_or(default)
        };
        Self {
            default_endpoint,
            zero_egress,
            hourly_limit: limit(HOURLY_LIMIT_ENV, DEFAULT_HOURLY_LIMIT),
            daily_limit: limit(DAILY_LIMIT_ENV, DEFAULT_DAILY_LIMIT),
            ..Self::default()
        }
    }

    /// Replace the DNS resolver used to vet customer endpoints.
    pub fn with_resolver(mut self, resolver: Arc<dyn HostResolver>) -> Self {
        self.resolver = resolver;
        self
    }

    /// Test-only exception so local mock servers can stand in for customer
    /// endpoints. No environment variable can enable it.
    #[doc(hidden)]
    pub fn with_test_loopback_endpoints(mut self) -> Self {
        self.allow_test_loopback = true;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(pairs: &[(&str, &str)]) -> AnalyticsAgentConfig {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        AnalyticsAgentConfig::from_lookup(|n| map.get(n).cloned())
    }

    #[test]
    fn normalizes_and_requires_all_three_values() {
        let c = config(&[
            (BASE_URL_ENV, "https://llm.example.test/v1///"),
            (API_KEY_ENV, "sk-canary-config"),
            (MODEL_ENV, "open-weight"),
        ]);
        let e = c.default_endpoint.as_ref().unwrap();
        assert_eq!(
            e.chat_completions_url(),
            "https://llm.example.test/v1/chat/completions"
        );
        assert!(!format!("{c:?}").contains("sk-canary-config"));
        assert!(config(&[(BASE_URL_ENV, "https://llm.example.test/v1")])
            .default_endpoint
            .is_none());
    }

    #[test]
    fn rejects_invalid_base_urls() {
        for url in [
            "llm.example.test/v1",
            "ftp://x/v1",
            "https://x.test/v2",
            "https://user:pw@x.test/v1",
            "https://x.test/v1?k=1",
        ] {
            assert!(LlmEndpoint::operator(url, "key", "m").is_none(), "{url}");
        }
    }

    #[test]
    fn invalid_zero_egress_configuration_fails_closed() {
        let c = config(&[(ZERO_EGRESS_ENV, "{not json sk-canary-zero")]);
        assert!(matches!(c.zero_egress, ZeroEgress::Invalid));
        let org = Uuid::new_v4();
        let raw = format!("{{\"{org}\": {{\"model\": \"m\"}}}}");
        let c = config(&[(ZERO_EGRESS_ENV, &raw)]);
        let ZeroEgress::Tenants(t) = &c.zero_egress else {
            panic!("expected tenants");
        };
        assert!(t[&org].is_none(), "listed but incomplete stays listed");
    }
}
