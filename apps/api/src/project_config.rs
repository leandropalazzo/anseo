//! The configuration a request runs with (Story 70.3).
//!
//! A self-hosted server runs with its boot `anseo.yaml`. A hosted server takes
//! only the deployment-wide settings from it: the brand, competitors and
//! prompts are those of the project the request acts on.

use std::sync::Arc;

use anseo_core::config::{Config, PromptConfig, ProviderConfig};
use anseo_core::{BrandConfig, ProjectId, ProviderName};
use anseo_storage::Error;

use crate::AppState;

/// The configuration for `project_id`. Self-host returns `base` unchanged.
/// Hosted fails when the project has no row rather than falling back to the
/// boot brand.
pub async fn project_config(
    state: &AppState,
    base: &Arc<Config>,
    project_id: ProjectId,
) -> Result<Arc<Config>, Error> {
    if !state.auth_provider.is_workos() {
        return Ok(Arc::clone(base));
    }
    let brand = state
        .storage
        .projects()
        .get_brand(project_id)
        .await?
        .ok_or(Error::NotFound)?;
    let prompts = state.storage.prompts().list_by_project(project_id).await?;

    let mut config = Config::clone(base);
    config.brand = BrandConfig {
        name: brand.name,
        variants: brand.variants,
        site_url: brand.site_url,
    };
    config.competitors = serde_json::from_value(brand.competitors).unwrap_or_else(|e| {
        tracing::warn!(error = %e, "unreadable competitor set; using none");
        Vec::new()
    });
    config.prompts = prompts
        .into_iter()
        .map(|p| PromptConfig {
            name: p.name,
            text: p.text,
            description: None,
        })
        .collect();
    config.schedules = Vec::new();
    Ok(Arc::new(config))
}

/// Makes sure `provider` is declared, so a hosted run reaches the orchestrator
/// even when the boot config does not list it. The orchestrator then uses the
/// registry entry, a BYO key, or records why the provider is unavailable.
pub fn with_provider(config: Arc<Config>, provider: ProviderName) -> Arc<Config> {
    if config.providers.iter().any(|p| p.name == provider) {
        return config;
    }
    let mut config = Arc::unwrap_or_clone(config);
    config.providers.push(ProviderConfig {
        name: provider,
        model: None,
        models: None,
        timeout_seconds: anseo_core::config::DEFAULT_PROVIDER_TIMEOUT_SECONDS,
    });
    Arc::new(config)
}
