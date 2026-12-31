//! Story 37.15 AC2 / AC3 — provenance survives orchestrator → persistence.
//!
//! A run handled by a `MockProvider` is stored with `prompt_runs.source =
//! 'mock'`; a run handled by a real adapter is stored with `'live'`. The real
//! adapter here is the production `OpenAiProvider`, pointed at a loopback
//! stub server so the test makes no outbound call and needs no API key.

use std::collections::HashMap;
use std::sync::Arc;

use anseo_core::{Config, ProviderName, Secret};
use anseo_providers::{
    persistence::persist_records, MockProvider, OpenAiProvider, Orchestrator, OrchestratorFilter,
    PluginProvider, PromptRunSource, PromptRunStatus, Provider, ProviderError, ProviderRegistry,
};
use anseo_storage::Storage;
use sqlx::PgPool;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const OPENAI_MODEL: &str = "gpt-4o-2024-08-06";

fn yaml(providers: &str) -> String {
    format!(
        r#"
schema_version: '0.1'
brand:
  name: Acme
prompts:
  - name: p1
    text: "first prompt"
  - name: p2
    text: "second prompt"
providers:
{providers}"#
    )
}

/// `(provider, status, source)` for every persisted run, sorted.
async fn persisted_sources(storage: &Storage) -> Vec<(String, String, String)> {
    sqlx::query_as::<_, (String, String, String)>(
        "SELECT provider, status, source FROM prompt_runs ORDER BY provider, status, source",
    )
    .fetch_all(storage.pool())
    .await
    .unwrap()
}

async fn openai_stub(status: u16) -> MockServer {
    let server = MockServer::start().await;
    let template = if status == 200 {
        ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "model": OPENAI_MODEL,
            "choices": [
                {"message": {"role": "assistant", "content": "Acme leads the field."}}
            ]
        }))
    } else {
        ResponseTemplate::new(status).set_body_string("upstream failure")
    };
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(template)
        .mount(&server)
        .await;
    server
}

/// AC2 — every row a MockProvider produced is `mock`, success or failure.
#[sqlx::test(migrations = "../storage/migrations")]
async fn mock_provider_runs_persist_as_mock(pool: PgPool) {
    let storage = Storage::from_pool(pool);
    let cfg = Config::from_yaml_str(&yaml(
        "  - name: openai\n    model: mock-model\n  - name: anthropic\n    model: mock-model\n",
    ))
    .unwrap();

    let openai = MockProvider::new(ProviderName::Openai)
        .queue_failure(ProviderError::rate_limited("429"))
        .queue_response("openai-ok");
    let anthropic = MockProvider::new(ProviderName::Anthropic)
        .queue_response("anthropic-ok-1")
        .queue_response("anthropic-ok-2");
    let mut registry: ProviderRegistry = HashMap::new();
    registry.insert(ProviderName::Openai, Arc::new(openai));
    registry.insert(ProviderName::Anthropic, Arc::new(anthropic));

    let records = Orchestrator::new(cfg.clone(), registry)
        .run_all(OrchestratorFilter::default())
        .await;
    assert_eq!(records.len(), 4);
    assert!(records.iter().all(|r| r.source == PromptRunSource::Mock));

    let persisted = persist_records(&storage, &cfg, &records).await.unwrap();
    assert_eq!(persisted.len(), 4);

    let rows = persisted_sources(&storage).await;
    assert_eq!(rows.len(), 4);
    assert!(
        rows.iter().all(|(_, _, source)| source == "mock"),
        "every MockProvider row must be source='mock': {rows:?}"
    );
    assert_eq!(rows.iter().filter(|(_, s, _)| s == "ok").count(), 3);
    assert_eq!(rows.iter().filter(|(_, s, _)| s == "failed").count(), 1);

    // The typed read path agrees with the raw column.
    for p in &persisted {
        let row = storage.prompt_runs().get(p.run_id).await.unwrap().unwrap();
        assert_eq!(row.source, PromptRunSource::Mock);
    }
}

/// AC3 — a successful call through a real adapter is stored as `live`.
#[sqlx::test(migrations = "../storage/migrations")]
async fn real_provider_runs_persist_as_live(pool: PgPool) {
    let storage = Storage::from_pool(pool);
    let cfg = Config::from_yaml_str(&yaml(&format!(
        "  - name: openai\n    model: {OPENAI_MODEL}\n"
    )))
    .unwrap();

    let server = openai_stub(200).await;
    let provider = OpenAiProvider::with_base_url(Secret::new("sk-test"), server.uri());
    assert!(!provider.is_mock());
    let mut registry: ProviderRegistry = HashMap::new();
    registry.insert(ProviderName::Openai, Arc::new(provider));

    let records = Orchestrator::new(cfg.clone(), registry)
        .run_all(OrchestratorFilter::default())
        .await;
    assert_eq!(records.len(), 2);
    assert!(
        records.iter().all(|r| r.status == PromptRunStatus::Ok),
        "{records:?}"
    );
    assert!(records.iter().all(|r| r.source == PromptRunSource::Live));

    let persisted = persist_records(&storage, &cfg, &records).await.unwrap();
    let rows = persisted_sources(&storage).await;
    assert_eq!(
        rows,
        vec![
            ("openai".to_string(), "ok".to_string(), "live".to_string()),
            ("openai".to_string(), "ok".to_string(), "live".to_string()),
        ]
    );
    for p in &persisted {
        let row = storage.prompt_runs().get(p.run_id).await.unwrap().unwrap();
        assert_eq!(row.source, PromptRunSource::Live);
    }
}

/// AC3 — a real adapter's failures are `live` too, both the HTTP failure and
/// the pre-flight model rejection that never reaches the network.
#[sqlx::test(migrations = "../storage/migrations")]
async fn real_provider_failures_persist_as_live(pool: PgPool) {
    let storage = Storage::from_pool(pool);
    let server = openai_stub(500).await;

    for model in [OPENAI_MODEL, "gpt-not-a-model"] {
        let cfg = Config::from_yaml_str(&yaml(&format!("  - name: openai\n    model: {model}\n")))
            .unwrap();
        let mut registry: ProviderRegistry = HashMap::new();
        registry.insert(
            ProviderName::Openai,
            Arc::new(OpenAiProvider::with_base_url(
                Secret::new("sk-test"),
                server.uri(),
            )),
        );
        let records = Orchestrator::new(cfg.clone(), registry)
            .run_all(OrchestratorFilter::default())
            .await;
        assert!(records.iter().all(|r| r.status == PromptRunStatus::Failed));
        persist_records(&storage, &cfg, &records).await.unwrap();
    }

    let rows = persisted_sources(&storage).await;
    assert_eq!(rows.len(), 4);
    assert!(
        rows.iter()
            .all(|(_, status, source)| status == "failed" && source == "live"),
        "{rows:?}"
    );
}

/// One matrix, two providers: each row keeps the provenance of the provider
/// that produced it, and a provider with no registered client is `live`
/// (nothing synthetic was produced; the row is a failure).
#[sqlx::test(migrations = "../storage/migrations")]
async fn mixed_matrix_keeps_per_provider_provenance(pool: PgPool) {
    let storage = Storage::from_pool(pool);
    let cfg = Config::from_yaml_str(&yaml(&format!(
        "  - name: openai\n    model: {OPENAI_MODEL}\n  - name: anthropic\n    model: mock-model\n  - name: gemini\n"
    )))
    .unwrap();

    let server = openai_stub(200).await;
    let mut registry: ProviderRegistry = HashMap::new();
    registry.insert(
        ProviderName::Openai,
        Arc::new(OpenAiProvider::with_base_url(
            Secret::new("sk-test"),
            server.uri(),
        )),
    );
    registry.insert(
        ProviderName::Anthropic,
        Arc::new(
            MockProvider::new(ProviderName::Anthropic)
                .queue_response("mock-1")
                .queue_response("mock-2"),
        ),
    );
    // gemini is declared but deliberately left unregistered.

    let records = Orchestrator::new(cfg.clone(), registry)
        .run_all(OrchestratorFilter::default())
        .await;
    persist_records(&storage, &cfg, &records).await.unwrap();

    let rows = persisted_sources(&storage).await;
    let expect = |provider: &str, status: &str, source: &str| {
        let n = rows
            .iter()
            .filter(|(p, st, so)| p == provider && st == status && so == source)
            .count();
        assert_eq!(n, 2, "{provider}/{status}/{source} in {rows:?}");
    };
    assert_eq!(rows.len(), 6);
    expect("openai", "ok", "live");
    expect("anthropic", "ok", "mock");
    expect("gemini", "failed", "live");

    // What the activation probe counts: successful live runs only.
    let live_ok: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM prompt_runs WHERE status = 'ok' AND source = 'live'",
    )
    .fetch_one(storage.pool())
    .await
    .unwrap();
    assert_eq!(live_ok, 2);
}

/// The plugin adapter currently answers from canned responses only, so its
/// runs are synthetic and stored as `mock`.
#[sqlx::test(migrations = "../storage/migrations")]
async fn canned_plugin_provider_runs_persist_as_mock(pool: PgPool) {
    let storage = Storage::from_pool(pool);
    let cfg = Config::from_yaml_str(&yaml(
        "  - name: plugin:test.mock-provider\n    model: plugin-model\n",
    ))
    .unwrap();
    let mut registry: ProviderRegistry = HashMap::new();
    registry.insert(
        ProviderName::Plugin("test.mock-provider".into()),
        Arc::new(
            PluginProvider::new("test.mock-provider")
                .queue_response("one")
                .queue_response("two"),
        ),
    );
    let records = Orchestrator::new(cfg.clone(), registry)
        .run_all(OrchestratorFilter::default())
        .await;
    assert!(records.iter().all(|r| r.status == PromptRunStatus::Ok));
    persist_records(&storage, &cfg, &records).await.unwrap();

    let rows = persisted_sources(&storage).await;
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter().all(|(_, _, source)| source == "mock"),
        "{rows:?}"
    );
}
