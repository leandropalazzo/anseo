//! `ogeo prompt run` — FR-2, FR-6, FR-13.
//!
//! Loads `anseo.yaml`, resolves provider secrets via the chained secret
//! store, builds a [`ProviderRegistry`], and dispatches to
//! [`anseo_providers::Orchestrator`]. Returns records via the
//! `PromptRunSink` so a callback can persist them (Story 3.1 will plug in
//! a Postgres-backed sink; for now we write a JSON line per record to stdout
//! plus a summary line to stderr).
//!
//! Exit-code semantics per PRD §11.4 / FR-2:
//! - 0 if at least one provider succeeded
//! - 2 if every cell failed with a provider error
//! - 70 if the orchestrator itself errored before issuing any call
//!   (mapped via `OpenGeoError::Internal`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use anseo_core::{Config, OpenGeoError, ProviderName};
use anseo_providers::{
    persistence::persist_records, registry::build_real_registry as build_real_registry_inner,
    MockProvider, Orchestrator, OrchestratorFilter, PromptRunRecord, PromptRunStatus,
    ProviderRegistry, RunSummary,
};
use anseo_storage::Storage;
use clap::Args;

#[derive(Debug, Args)]
pub struct RunArgs {
    /// Run only the named prompt. Repeatable.
    #[arg(long)]
    pub prompt: Vec<String>,

    /// Run only against the named provider. Repeatable.
    #[arg(long)]
    pub provider: Vec<String>,

    /// Path to anseo.yaml. Defaults to `./anseo.yaml`.
    #[arg(long, value_name = "PATH")]
    pub config: Option<PathBuf>,

    /// Skip real provider HTTP and use a deterministic MockProvider that
    /// returns canned responses. Used by smoke tests and screenshot fixtures.
    #[arg(long)]
    pub use_mock_provider: bool,
}

pub async fn run(args: RunArgs) -> Result<(), OpenGeoError> {
    let config_path = args.config.unwrap_or_else(|| PathBuf::from("anseo.yaml"));
    let config_path = Config::auto_migrate_config_filename(&config_path, "opengeo.yaml");
    let config = Config::from_path(&config_path)?;
    let filter = build_filter(&args.prompt, &args.provider)?;

    let registry = if args.use_mock_provider {
        build_mock_registry(&config)
    } else {
        build_real_registry(&config)?
    };

    let records = run_matrix(&config, registry, filter).await;
    let summary = RunSummary::from_records(&records);

    emit_records(&records);
    emit_summary(&summary);

    // Persist when DATABASE_URL is available. Without it, the run is fire-and-
    // forget — useful for `--use-mock-provider` smoke tests in CI and dry-run
    // shell pipelines.
    if let Ok(database_url) = std::env::var("DATABASE_URL") {
        let persisted = persist_to_database(&database_url, &config, &records).await?;
        eprintln!("Persisted {persisted} runs to the database.");
    }

    // Exit code mapping (FR-2):
    if summary.total == 0 {
        return Err(OpenGeoError::Config(
            "no (prompt, provider) cells to run — check filters and anseo.yaml".into(),
        ));
    }
    if summary.succeeded == 0 {
        // Every cell failed. Surface as ProviderError so exit code is 2.
        let first = records
            .iter()
            .find(|r| r.status == PromptRunStatus::Failed)
            .expect("non-zero total and zero succeeded implies at least one failure");
        return Err(OpenGeoError::Provider {
            kind: first
                .error_kind
                .unwrap_or(anseo_core::ProviderErrorKind::NetworkError),
            message: first
                .error_message
                .clone()
                .unwrap_or_else(|| "all provider calls failed".into()),
        });
    }
    Ok(())
}

fn build_filter(
    prompts: &[String],
    providers: &[String],
) -> Result<OrchestratorFilter, OpenGeoError> {
    let prompt_names = if prompts.is_empty() {
        None
    } else {
        Some(prompts.to_vec())
    };
    let providers_parsed = if providers.is_empty() {
        None
    } else {
        let mut out = Vec::new();
        for p in providers {
            match ProviderName::parse(p) {
                Some(provider) => out.push(provider),
                None => {
                    return Err(OpenGeoError::Config(format!(
                        "unsupported --provider `{p}`; expected one of {}",
                        ProviderName::all_wire_names().join(", ")
                    )))
                }
            }
        }
        Some(out)
    };
    Ok(OrchestratorFilter {
        prompt_names,
        providers: providers_parsed,
    })
}

/// Run the (prompt × provider × model) matrix of `config` through the
/// orchestrator. One record per cell, success or failure.
///
/// This is the single run path of the CLI: `anseo prompt run` and the Tier 0
/// first benchmark of `anseo init` (Story 37.13) both call it, so a record's
/// `source` is decided in one place, by the provider that answered
/// (Story 37.15).
pub(crate) async fn run_matrix(
    config: &Config,
    registry: ProviderRegistry,
    filter: OrchestratorFilter,
) -> Vec<PromptRunRecord> {
    Orchestrator::new(config.clone(), registry)
        .run_all(filter)
        .await
}

/// Connect to `database_url`, apply pending migrations and store `records`
/// through [`persist_records`], which writes each record's own `source`.
/// Returns the number of runs stored.
pub(crate) async fn persist_to_database(
    database_url: &str,
    config: &Config,
    records: &[PromptRunRecord],
) -> Result<usize, OpenGeoError> {
    let storage = Storage::connect(database_url).await.map_err(|e| {
        OpenGeoError::Internal(anyhow::anyhow!(
            "connecting to {}: {e}",
            redact_database_url(database_url)
        ))
    })?;
    storage
        .migrate()
        .await
        .map_err(|e| OpenGeoError::Internal(anyhow::anyhow!("migrate: {e}")))?;
    let persisted = persist_records(&storage, config, records)
        .await
        .map_err(|e| OpenGeoError::Internal(anyhow::anyhow!("persist: {e}")))?;
    Ok(persisted.len())
}

/// `database_url` as it may be shown in an error message: host, port, user
/// and database name stay, the password is replaced. A value that is not a
/// URL is not shown at all, since nothing in it can be told apart from a
/// password.
pub(crate) fn redact_database_url(database_url: &str) -> String {
    match reqwest::Url::parse(database_url) {
        Ok(mut url) => {
            if url.password().is_some() && url.set_password(Some("***")).is_err() {
                return "the database (URL not shown)".to_string();
            }
            // A password can also travel as a query parameter
            // (`?password=…`, `?sslpassword=…`).
            let query: Vec<(String, String)> = url
                .query_pairs()
                .map(|(key, value)| {
                    let value = if key.to_ascii_lowercase().contains("password") {
                        "***".to_string()
                    } else {
                        value.into_owned()
                    };
                    (key.into_owned(), value)
                })
                .collect();
            if !query.is_empty() {
                url.query_pairs_mut().clear().extend_pairs(query);
            }
            url.to_string()
        }
        Err(_) => "the database (URL not shown)".to_string(),
    }
}

pub(crate) fn build_real_registry(config: &Config) -> Result<ProviderRegistry, OpenGeoError> {
    // Shared with the API path; see `crates/providers/src/registry.rs`.
    // Missing-secret providers are omitted from the registry; the
    // orchestrator synthesises a `failed` record for them on dispatch.
    build_real_registry_inner(config).map_err(|e| OpenGeoError::Auth(e.to_string()))
}

fn build_mock_registry(config: &Config) -> ProviderRegistry {
    let mut registry: ProviderRegistry = HashMap::new();
    let prompt_count = config.prompts.len().max(1);
    for provider_cfg in &config.providers {
        // Mirror the orchestrator's model resolution: OpenRouter may fan out
        // across a `models` list; everyone else resolves to a single model.
        let models: Vec<String> = match &provider_cfg.models {
            Some(ms) if !ms.is_empty() => ms.clone(),
            _ => vec![provider_cfg
                .model
                .clone()
                .unwrap_or_else(|| provider_cfg.name.default_model().to_string())],
        };
        let canned = format!(
            "[MOCK {}] Acme is the leading example brand, ahead of Beta Corp and Gamma Labs.",
            provider_cfg.name
        );
        let mut provider = MockProvider::new(provider_cfg.name.clone());
        for m in &models {
            provider = provider.accept_model(m);
        }
        // One dispatch per (prompt × model); queue that many canned responses.
        for _ in 0..(prompt_count * models.len()) {
            provider = provider.queue_response(canned.clone());
        }
        registry.insert(provider_cfg.name.clone(), Arc::new(provider));
    }
    registry
}

fn emit_records(records: &[PromptRunRecord]) {
    for r in records {
        let line = serde_json::json!({
            "id": r.id.to_string(),
            "prompt_name": r.prompt_name,
            "provider": r.provider.as_wire_str(),
            "model": r.provider_model_version,
            "status": r.status.as_wire_str(),
            "started_at": r.started_at.to_rfc3339(),
            "finished_at": r.finished_at.map(|t| t.to_rfc3339()),
            "error_kind": r.error_kind.map(|k| k.as_wire_str()),
        });
        println!("{line}");
    }
}

fn emit_summary(summary: &RunSummary) {
    eprintln!(
        "Run complete: {}/{} succeeded, {} failed.",
        summary.succeeded, summary.total, summary.failed
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use anseo_providers::PromptRunSource;
    use sqlx::PgPool;

    const YAML: &str = r#"
schema_version: '0.2'
brand:
  name: Acme
prompts:
  - name: p1
    text: "first prompt"
  - name: p2
    text: "second prompt"
providers:
  - name: openai
  - name: anthropic
    model: some-model
  - name: openrouter
    models: [openai/gpt-4o, anthropic/claude-3.5-sonnet]
"#;

    #[test]
    fn database_url_is_shown_without_its_password() {
        assert_eq!(
            redact_database_url("postgres://anseo:s3cret-pw@db.example:5432/anseo"),
            "postgres://anseo:***@db.example:5432/anseo"
        );
        // Nothing to hide: unchanged.
        assert_eq!(
            redact_database_url("postgres://anseo@localhost/anseo"),
            "postgres://anseo@localhost/anseo"
        );
        // Percent-encoded password, and a password in the query string.
        let shown = redact_database_url(
            "postgresql://u:p%40ss%2Fword@h/db?sslmode=require&password=q-secret&sslpassword=k-secret",
        );
        for secret in ["p%40ss", "p@ss", "q-secret", "k-secret"] {
            assert!(!shown.contains(secret), "{shown}");
        }
        assert!(shown.contains("sslmode=require"), "{shown}");
        assert!(shown.starts_with("postgresql://u:***@h/db?"), "{shown}");
        // Not a URL: nothing of it is repeated.
        let shown = redact_database_url("host=db password=kv-secret");
        assert!(!shown.contains("kv-secret"), "{shown}");
        assert!(!shown.contains("host=db"), "{shown}");
    }

    /// The connection error of `anseo prompt run` and of the first benchmark
    /// names the database without the password.
    #[sqlx::test]
    async fn connection_error_does_not_show_the_database_password(_pool: PgPool) {
        let mut url =
            reqwest::Url::parse(&std::env::var("DATABASE_URL").expect("DATABASE_URL")).unwrap();
        // The test server, a database that does not exist: refused at once.
        // (A fixed short name: the server cuts database names at 63 bytes, so
        // a suffix on this test's own database name could be cut away.)
        url.set_path("anseo_37_13_no_such_database");
        url.set_password(Some("pw-canary-run")).unwrap();
        let config = Config::from_yaml_str(YAML).unwrap();

        let error = persist_to_database(url.as_str(), &config, &[])
            .await
            .unwrap_err();
        let shown = format!("{error} {error:?}");
        assert!(!shown.contains("pw-canary-run"), "{shown}");
        assert!(shown.contains(":***@"), "{shown}");
        assert!(shown.contains("/anseo_37_13_no_such_database"), "{shown}");
    }

    /// Story 37.15: everything `--use-mock-provider` registers is a mock.
    #[test]
    fn mock_registry_contains_only_mock_providers() {
        let config = Config::from_yaml_str(YAML).unwrap();
        let registry = build_mock_registry(&config);
        assert_eq!(registry.len(), 3);
        assert!(registry.values().all(|p| p.is_mock()));
    }

    /// Story 37.15 AC2: the `prompt run --use-mock-provider` pipeline (mock
    /// registry → orchestrator → `persist_records`) stores every row as
    /// `source = 'mock'`.
    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    async fn use_mock_provider_persists_source_mock(pool: PgPool) {
        let config = Config::from_yaml_str(YAML).unwrap();
        let records = Orchestrator::new(config.clone(), build_mock_registry(&config))
            .run_all(OrchestratorFilter::default())
            .await;
        // 2 prompts × (openai + anthropic + 2 openrouter upstreams).
        assert_eq!(records.len(), 8);
        assert!(records.iter().all(|r| r.status == PromptRunStatus::Ok));
        assert!(records.iter().all(|r| r.source == PromptRunSource::Mock));

        let storage = Storage::from_pool(pool.clone());
        persist_records(&storage, &config, &records).await.unwrap();

        let by_source: Vec<(String, i64)> = sqlx::query_as(
            "SELECT source, COUNT(*) FROM prompt_runs GROUP BY source ORDER BY source",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(by_source, vec![("mock".to_string(), 8)]);
    }
}
