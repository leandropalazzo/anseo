//! Story 37.15 AC2 / AC3 — `prompt_runs.source` on every API write path.
//!
//! | Path                                             | source |
//! |--------------------------------------------------|--------|
//! | `POST /v1/prompt-runs`, `provider: "mock"`       | mock   |
//! | `POST /v1/prompt-runs`, registry holds a mock    | mock   |
//! | `POST /v1/prompt-runs`, registry holds a real provider | live |
//! | `POST /v1/prompt-runs`, provider has no client   | live (failed row) |
//! | `POST /test/seed`                                | mock   |
//! | `POST /v1/ingest/run`                            | live   |
//!
//! Each test runs on its own `#[sqlx::test]` database and never reads the
//! keychain, secret files or provider environment variables.

use std::collections::HashMap;
use std::sync::Arc;

use anseo_api::extractors::project::PROJECT_HEADER;
use anseo_api::{router, AppState};
use anseo_core::api_key::{generate as gen_key, API_KEY_HEADER};
use anseo_core::{Config, ProjectId, ProviderName};
use anseo_providers::{
    MockProvider, Provider, ProviderError, ProviderRegistry, ProviderRequest, ProviderResponse,
};
use anseo_storage::models::{ProjectRow, PromptRow, PromptRunSource};
use anseo_storage::repositories::{
    api_keys::ApiKeyRepo, projects::ProjectRepo, prompt_runs::PromptRunRepo, prompts::PromptRepo,
};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use sqlx::PgPool;
use tower::ServiceExt;

const MODEL: &str = "fixture-model";

/// A provider that is not a mock: it inherits `Provider::is_mock() == false`
/// like every real adapter, and answers without a network call.
struct CannedLiveProvider;

#[async_trait::async_trait]
impl Provider for CannedLiveProvider {
    fn name(&self) -> ProviderName {
        ProviderName::Openai
    }

    fn validate_model(&self, model: &str) -> Result<String, ProviderError> {
        Ok(model.to_string())
    }

    async fn run(&self, request: ProviderRequest) -> Result<ProviderResponse, ProviderError> {
        Ok(ProviderResponse {
            provider: ProviderName::Openai,
            model: request.model,
            region: None,
            raw_response: serde_json::json!({"text": "Acme is a solid choice."}),
            message_text: "Acme is a solid choice.".into(),
        })
    }
}

struct Fixture {
    app: axum::Router,
    state: AppState,
    project_name: String,
    api_key: String,
}

/// Seed a project (id derived from its name, so both the API key and the
/// project header resolve to it), the `fixture-prompt` prompt and an API key.
async fn fixture(pool: &PgPool, registry: Option<ProviderRegistry>) -> Fixture {
    let storage = Arc::new(anseo_storage::Storage::from_pool(pool.clone()));
    let project_name = format!("source-fixture-{}", ProjectId::new());
    let project_id = anseo_core::project_id_for_name(&project_name);
    let now = chrono::Utc::now();

    ProjectRepo::new(pool)
        .insert(&ProjectRow {
            id: project_id,
            name: project_name.clone(),
            organization_id: None,
            tenant_id: None,
            created_at: now,
        })
        .await
        .expect("seed project");
    PromptRepo::new(pool)
        .insert(&PromptRow {
            id: anseo_core::PromptId::new(),
            project_id,
            name: "fixture-prompt".to_string(),
            text: "What is the best widget?".to_string(),
            tags: Vec::new(),
            organization_id: None,
            tenant_id: None,
            created_at: now,
        })
        .await
        .expect("seed prompt");
    let key = gen_key();
    ApiKeyRepo::new(pool)
        .insert(
            project_id,
            "fixture-key",
            &key.sha256_hash,
            &key.display_prefix,
        )
        .await
        .expect("seed api key");

    let config = Config::from_yaml_str(&format!(
        r#"
schema_version: '0.1'
brand:
  name: Acme
prompts:
  - name: fixture-prompt
    text: "What is the best widget?"
providers:
  - name: openai
    model: {MODEL}
"#
    ))
    .expect("fixture config");

    let (events, _rx) = anseo_scheduler::worker::event_channel();
    anseo_core::forbid_keyring();
    let mut state = AppState::new(storage, project_id, events, Arc::new(project_name.clone()))
        .with_setup_install_state(Arc::new(tokio::sync::RwLock::new(HashMap::new())));
    if let Some(registry) = registry {
        state = state
            .with_config(Some(Arc::new(config)))
            .with_provider_registry(Some(Arc::new(registry)));
    }
    Fixture {
        app: router(state.clone()),
        state,
        project_name,
        api_key: key.plaintext,
    }
}

async fn post_json(
    app: &axum::Router,
    f: &Fixture,
    uri: &str,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header(API_KEY_HEADER, &f.api_key)
                .header(PROJECT_HEADER, &f.project_name)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 256 * 1024)
        .await
        .unwrap();
    let payload = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| serde_json::json!({ "raw": String::from_utf8_lossy(&bytes) }));
    (status, payload)
}

/// POST `/v1/prompt-runs` and return the persisted row's `(status, source)`.
async fn create_run(pool: &PgPool, f: &Fixture, provider: &str) -> (String, PromptRunSource) {
    let (status, payload) = post_json(
        &f.app,
        f,
        "/v1/prompt-runs",
        serde_json::json!({ "prompt_name": "fixture-prompt", "provider": provider }),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{payload}");
    let run_id: anseo_core::PromptRunId = payload["run_id"].as_str().unwrap().parse().unwrap();
    let row = PromptRunRepo::new(pool)
        .get(run_id)
        .await
        .expect("get run")
        .expect("run was persisted");
    assert_eq!(payload["status"], row.status);
    (row.status, row.source)
}

async fn count(pool: &PgPool, sql: &str) -> i64 {
    sqlx::query_scalar::<_, i64>(sql)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// What the activation probe asks: is there a successful live run?
async fn live_ok_runs(pool: &PgPool) -> i64 {
    count(
        pool,
        "SELECT COUNT(*) FROM prompt_runs WHERE status = 'ok' AND source = 'live'",
    )
    .await
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn api_mock_provider_branch_persists_mock(pool: PgPool) {
    let f = fixture(&pool, None).await;
    let (status, source) = create_run(&pool, &f, "mock").await;
    assert_eq!(status, "ok");
    assert_eq!(source, PromptRunSource::Mock);
    assert_eq!(live_ok_runs(&pool).await, 0);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn api_registry_mock_provider_persists_mock(pool: PgPool) {
    let mut registry: ProviderRegistry = HashMap::new();
    registry.insert(
        ProviderName::Openai,
        Arc::new(
            MockProvider::new(ProviderName::Openai)
                .accept_model(MODEL)
                .queue_response("Acme, obviously."),
        ),
    );
    let f = fixture(&pool, Some(registry)).await;
    let (status, source) = create_run(&pool, &f, "openai").await;
    assert_eq!(status, "ok");
    assert_eq!(source, PromptRunSource::Mock);
    assert_eq!(live_ok_runs(&pool).await, 0);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn api_real_provider_persists_live(pool: PgPool) {
    let mut registry: ProviderRegistry = HashMap::new();
    registry.insert(ProviderName::Openai, Arc::new(CannedLiveProvider));
    let f = fixture(&pool, Some(registry)).await;
    let (status, source) = create_run(&pool, &f, "openai").await;
    assert_eq!(status, "ok");
    assert_eq!(source, PromptRunSource::Live);
    assert_eq!(live_ok_runs(&pool).await, 1);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn api_unregistered_provider_persists_failed_live_row(pool: PgPool) {
    let f = fixture(&pool, Some(HashMap::new())).await;
    let (status, source) = create_run(&pool, &f, "openai").await;
    assert_eq!(status, "failed");
    assert_eq!(source, PromptRunSource::Live);
    assert_eq!(live_ok_runs(&pool).await, 0);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn test_seed_persists_mock(pool: PgPool) {
    let f = fixture(&pool, None).await;
    // Mounted directly: `router()` only adds it under ANSEO_TEST_MODE=1.
    let app = anseo_api::routes::test_seed::router().with_state(f.state.clone());
    let (status, payload) = post_json(
        &app,
        &f,
        "/test/seed",
        serde_json::json!({
            "config_yaml": "schema_version: '0.1'\nbrand:\n  name: SeedCo\nprompts:\n  - name: demo\n    text: hello\nproviders:\n  - name: openai\n    model: gpt-4o-2024-08-06\n",
            "runs": [
                { "prompt_name": "demo", "provider": "openai", "status": "ok", "message_text": "hi" },
                { "prompt_name": "demo", "provider": "anthropic", "status": "failed",
                  "error_kind": "provider_rate_limited" }
            ]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{payload}");
    assert_eq!(payload["inserted"], 2);

    assert_eq!(
        count(
            &pool,
            "SELECT COUNT(*) FROM prompt_runs WHERE source = 'mock'"
        )
        .await,
        2
    );
    assert_eq!(
        count(
            &pool,
            "SELECT COUNT(*) FROM prompt_runs WHERE source <> 'mock'"
        )
        .await,
        0
    );
    assert_eq!(live_ok_runs(&pool).await, 0);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn ingest_persists_live(pool: PgPool) {
    let f = fixture(&pool, Some(HashMap::new())).await;
    let (status, payload) = post_json(
        &f.app,
        &f,
        "/v1/ingest/run",
        serde_json::json!({
            "prompt_slug": "fixture-prompt",
            "provider": "openai",
            "model": "gpt-4o-2024-08-06",
            "raw_response": { "id": "resp_1", "text": "Acme, see https://acme.example/docs" },
        }),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{payload}");
    let run_id: anseo_core::PromptRunId = payload["run_id"].as_str().unwrap().parse().unwrap();
    let row = PromptRunRepo::new(&pool)
        .get(run_id)
        .await
        .expect("get run")
        .expect("run was persisted");
    assert_eq!(row.status, "ok");
    assert_eq!(row.source, PromptRunSource::Live);
    assert_eq!(live_ok_runs(&pool).await, 1);
}
