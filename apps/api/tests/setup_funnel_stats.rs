//! Story 37.14 — `GET /v1/setup/funnel-stats` through the full router.
//!
//! Runs are stored by the code that stores them in production: the CLI's
//! orchestrator + `persist_records`, `POST /v1/prompt-runs`, a schedule
//! dispatch, and `POST /v1/ingest/run`. The provider is an in-process stand-in
//! that is not a mock, so its runs are `live`; nothing opens a connection to
//! anything but the test database.
//!
//! Whether a provider key is configured depends on the machine's secret store,
//! so `activation_state` is checked against the `api_keys` of
//! `/v1/setup/status` ([`Fixture::stats`]). The `activated` state itself is
//! pinned with an explicit key inventory by the unit tests in
//! `src/setup_probe.rs`.

use std::collections::HashMap;
use std::sync::Arc;

use anseo_api::extractors::project::PROJECT_HEADER;
use anseo_api::{router, AppState};
use anseo_core::api_key::{generate as gen_key, API_KEY_HEADER};
use anseo_core::placeholder::{EXAMPLE_PROMPT_NAME, EXAMPLE_PROMPT_TEXT, PLACEHOLDER_BRAND};
use anseo_core::{Config, ProjectId, ProviderName};
use anseo_providers::persistence::persist_records;
use anseo_providers::{
    MockProvider, Orchestrator, OrchestratorFilter, Provider, ProviderError, ProviderRegistry,
    ProviderRequest, ProviderResponse,
};
use anseo_storage::repositories::api_keys::ApiKeyRepo;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

const MODEL: &str = "gpt-4o-2024-08-06";
const REAL_BRAND: &str = "Acme";
const REAL_PROMPT: &str = "What is the best widget?";
const FUNNEL: &str = "/v1/setup/funnel-stats";

/// Not a mock: it inherits `Provider::is_mock() == false` like every real
/// adapter. Answers, or fails when `fail` is set.
struct StandInProvider {
    fail: bool,
}

#[async_trait::async_trait]
impl Provider for StandInProvider {
    fn name(&self) -> ProviderName {
        ProviderName::Openai
    }

    fn validate_model(&self, model: &str) -> Result<String, ProviderError> {
        Ok(model.to_string())
    }

    async fn run(&self, request: ProviderRequest) -> Result<ProviderResponse, ProviderError> {
        if self.fail {
            return Err(ProviderError::rate_limited("429"));
        }
        Ok(ProviderResponse {
            provider: ProviderName::Openai,
            model: request.model,
            region: None,
            raw_response: json!({"text": "Acme is a solid choice."}),
            message_text: "Acme is a solid choice.".into(),
        })
    }
}

fn registry_of(provider: impl Provider + 'static) -> ProviderRegistry {
    let mut registry: ProviderRegistry = HashMap::new();
    registry.insert(ProviderName::Openai, Arc::new(provider));
    registry
}

/// An `anseo.yaml` with one prompt, which keeps the scaffold's name.
fn config(brand: &str, prompt_text: &str) -> Config {
    let yaml = json!({
        "schema_version": "0.1",
        "brand": { "name": brand },
        "prompts": [{ "name": EXAMPLE_PROMPT_NAME, "text": prompt_text }],
        "providers": [{ "name": "openai", "model": MODEL }],
    });
    // JSON is YAML.
    Config::from_yaml_str(&yaml.to_string()).expect("fixture config")
}

/// What `anseo prompt run` does once its clients are built.
async fn cli_run(pool: &PgPool, config: &Config, provider: impl Provider + 'static) {
    let records = Orchestrator::new(config.clone(), registry_of(provider))
        .run_all(OrchestratorFilter::default())
        .await;
    let storage = anseo_storage::Storage::from_pool(pool.clone());
    let persisted = persist_records(&storage, config, &records).await.unwrap();
    assert_eq!(persisted.len(), 1);
}

/// Store the project and prompt of `config` without a run.
async fn declare(pool: &PgPool, config: &Config) {
    let storage = anseo_storage::Storage::from_pool(pool.clone());
    persist_records(&storage, config, &[]).await.unwrap();
}

struct Fixture {
    app: axum::Router,
    project: String,
    api_key: String,
}

impl Fixture {
    /// A server for the project of `config`, whose live provider answers.
    async fn new(pool: &PgPool, config: &Config) -> Self {
        declare(pool, config).await;
        let key = gen_key();
        ApiKeyRepo::new(pool)
            .insert(
                config.project_id(),
                "k",
                &key.sha256_hash,
                &key.display_prefix,
            )
            .await
            .expect("seed api key");
        let (events, _rx) = anseo_scheduler::worker::event_channel();
        anseo_core::forbid_keyring();
        let state = AppState::new(
            Arc::new(anseo_storage::Storage::from_pool(pool.clone())),
            config.project_id(),
            events,
            Arc::new(config.brand.name.clone()),
        )
        .with_config(Some(Arc::new(config.clone())))
        .with_provider_registry(Some(Arc::new(registry_of(StandInProvider { fail: false }))));
        Self {
            app: router(state),
            project: config.brand.name.clone(),
            api_key: key.plaintext,
        }
    }

    async fn send(
        &self,
        method: &str,
        uri: &str,
        key: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        self.send_for(Some(&self.project), method, uri, key, body)
            .await
    }

    /// [`Fixture::send`] with a chosen `X-Anseo-Project`, or none.
    async fn send_for(
        &self,
        project: Option<&str>,
        method: &str,
        uri: &str,
        key: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json");
        if let Some(project) = project {
            request = request.header(PROJECT_HEADER, project);
        }
        if let Some(key) = key {
            request = request.header(API_KEY_HEADER, key);
        }
        let body = body.map_or_else(Body::empty, |b| Body::from(b.to_string()));
        let response = self
            .app
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 256 * 1024)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn post(&self, uri: &str, body: Value) {
        let (status, payload) = self
            .send("POST", uri, Some(&self.api_key), Some(body))
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{payload}");
    }

    /// Push a run with a chosen time through `POST /v1/ingest/run`.
    async fn ingest(&self, observed_at: &str) {
        self.post(
            "/v1/ingest/run",
            json!({
                "prompt_slug": EXAMPLE_PROMPT_NAME,
                "provider": "openai",
                "model": MODEL,
                "raw_response": { "id": "r", "text": "Acme" },
                "observed_at": observed_at,
            }),
        )
        .await;
    }

    /// The funnel document, after checking what holds for every one of them:
    /// the exact fields, `telemetry_mode`, and the agreement with
    /// `/v1/setup/status`.
    async fn stats(&self) -> Value {
        let (code, stats) = self.send("GET", FUNNEL, Some(&self.api_key), None).await;
        assert_eq!(code, StatusCode::OK, "{stats}");
        let mut fields: Vec<&str> = stats
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .filter(|k| *k != "error")
            .collect();
        fields.sort_unstable();
        assert_eq!(
            fields,
            [
                "activation_state",
                "first_live_run_at",
                "init_at",
                "seconds_to_first_run",
                "telemetry_mode"
            ]
        );
        assert_eq!(stats["telemetry_mode"], "local");

        let (code, status) = self
            .send("GET", "/v1/setup/status", Some(&self.api_key), None)
            .await;
        assert_eq!(code, StatusCode::OK, "{status}");
        assert_eq!(stats["activation_state"], status["activation_state"]);

        let has_key = status["api_keys"]
            .as_array()
            .unwrap()
            .iter()
            .any(|k| k["configured"] == true);
        let expected = if stats["init_at"].is_null() {
            "needs_setup"
        } else if !has_key {
            "needs_onboarding"
        } else if stats["first_live_run_at"].is_null() {
            "onboarding_complete"
        } else {
            "activated"
        };
        assert_eq!(stats["activation_state"], expected, "{stats}");
        stats
    }

    async fn assert_no_first_run(&self, case: &str) {
        let stats = self.stats().await;
        assert_eq!(stats.get("error"), None, "{case}: {stats}");
        assert_eq!(stats["first_live_run_at"], Value::Null, "{case}: {stats}");
        assert_eq!(
            stats["seconds_to_first_run"],
            Value::Null,
            "{case}: {stats}"
        );
    }

    async fn assert_has_first_run(&self, case: &str) {
        let stats = self.stats().await;
        assert!(timestamp(&stats["first_live_run_at"]).is_some(), "{case}");
    }
}

fn timestamp(value: &Value) -> Option<DateTime<Utc>> {
    value.as_str().map(|s| s.parse().expect("RFC 3339"))
}

/// Same DDL as the CLI preflight (`apps/cli/src/preflight.rs`); no migration
/// creates this table.
async fn create_sentinel_table(pool: &PgPool) {
    sqlx::query(
        "CREATE TABLE anseo_sentinel (\
            id            TEXT        PRIMARY KEY DEFAULT 'instance',\
            instance_uuid UUID        NOT NULL,\
            created_at    TIMESTAMPTZ NOT NULL DEFAULT now()\
        )",
    )
    .execute(pool)
    .await
    .expect("create anseo_sentinel");
}

async fn insert_sentinel(pool: &PgPool, id: &str, created_at: &str) {
    sqlx::query("INSERT INTO anseo_sentinel (id, instance_uuid, created_at) VALUES ($1, $2, $3)")
        .bind(id)
        .bind(Uuid::new_v4())
        .bind(created_at.parse::<DateTime<Utc>>().unwrap())
        .execute(pool)
        .await
        .expect("insert sentinel");
}

async fn stored_runs(pool: &PgPool) -> Vec<(String, String, bool)> {
    sqlx::query_as("SELECT status, source, example_prompt FROM prompt_runs ORDER BY started_at")
        .fetch_all(pool)
        .await
        .unwrap()
}

// ─── AC1: access ─────────────────────────────────────────────────────────────

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn refused_without_a_valid_api_key(pool: PgPool) {
    let f = Fixture::new(&pool, &config(REAL_BRAND, REAL_PROMPT)).await;
    let unknown = gen_key().plaintext;
    for key in [None, Some("not-a-key"), Some(unknown.as_str())] {
        for uri in [FUNNEL, "/v1/setup/status"] {
            let (status, body) = f.send("GET", uri, key, None).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri}");
            assert_eq!(body.get("init_at"), None);
        }
    }
    let (status, _) = f.send("GET", FUNNEL, Some(&f.api_key), None).await;
    assert_eq!(status, StatusCode::OK);
}

/// The figures are instance-wide, but the request still has to resolve to a
/// project: without the header that works only while exactly one is active.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn several_active_projects_need_the_project_header(pool: PgPool) {
    let f = Fixture::new(&pool, &config(REAL_BRAND, REAL_PROMPT)).await;
    f.ingest("2026-06-01T10:02:00Z").await;
    let key = Some(f.api_key.as_str());
    let (status, expected) = f.send_for(None, "GET", FUNNEL, key, None).await;
    assert_eq!(status, StatusCode::OK, "one project, no header");
    assert_eq!(expected["first_live_run_at"], "2026-06-01T10:02:00Z");

    declare(&pool, &config("Other Co", REAL_PROMPT)).await;
    for project in [None, Some("default"), Some("Nobody")] {
        let (status, body) = f.send_for(project, "GET", FUNNEL, key, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{project:?}");
        assert_eq!(body["error"], "project_not_found", "{project:?}");
    }
    // Any project will do, not only the one the key belongs to.
    for project in [REAL_BRAND, "Other Co"] {
        let (status, body) = f.send_for(Some(project), "GET", FUNNEL, key, None).await;
        assert_eq!(status, StatusCode::OK, "{project}");
        assert_eq!(body, expected, "{project}");
    }
}

/// A database failure is a 200 with `error` only after the two checks. In the
/// project check it is a 404, and in the key check, which comes first and is
/// where a database that is down shows up, a 401.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn database_failure_before_the_handler_is_404_or_401(pool: PgPool) {
    let f = Fixture::new(&pool, &config(REAL_BRAND, REAL_PROMPT)).await;
    let key = Some(f.api_key.as_str());
    sqlx::query("ALTER TABLE projects RENAME TO projects_gone")
        .execute(&pool)
        .await
        .unwrap();
    let (status, body) = f.send("GET", FUNNEL, key, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "project_not_found");

    // Every query on a closed pool fails, as with a database that is down.
    pool.close().await;
    let (status, body) = f.send("GET", FUNNEL, key, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body, Value::Null);
}

// ─── AC2–AC4: the figures ────────────────────────────────────────────────────

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn figures_come_from_the_earliest_sentinel_and_the_earliest_run(pool: PgPool) {
    create_sentinel_table(&pool).await;
    insert_sentinel(&pool, "later", "2026-06-02T00:00:00Z").await;
    insert_sentinel(&pool, "instance", "2026-06-01T10:00:00Z").await;
    let f = Fixture::new(&pool, &config(REAL_BRAND, REAL_PROMPT)).await;
    f.ingest("2026-06-01T12:00:00Z").await;
    f.ingest("2026-06-01T10:01:30.750Z").await;
    f.ingest("2026-06-01T11:00:00Z").await;

    let stats = f.stats().await;
    assert_eq!(stats.get("error"), None, "error is omitted when healthy");
    assert_eq!(stats["init_at"], "2026-06-01T10:00:00Z");
    assert_eq!(stats["first_live_run_at"], "2026-06-01T10:01:30.750Z");
    assert_eq!(stats["seconds_to_first_run"], 90);
}

/// A run older than the sentinel: stored before init was given the database,
/// or before `anseo init --reinit` replaced the row.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn seconds_are_zero_when_the_run_is_older_than_init(pool: PgPool) {
    create_sentinel_table(&pool).await;
    insert_sentinel(&pool, "instance", "2026-06-01T10:00:00Z").await;
    let f = Fixture::new(&pool, &config(REAL_BRAND, REAL_PROMPT)).await;
    f.ingest("2026-06-01T10:02:00Z").await;
    assert_eq!(f.stats().await["seconds_to_first_run"], 120);

    // What `--reinit` does to the table.
    sqlx::query("DELETE FROM anseo_sentinel WHERE id = 'instance'")
        .execute(&pool)
        .await
        .unwrap();
    insert_sentinel(&pool, "instance", "2026-07-01T00:00:00Z").await;
    let stats = f.stats().await;
    assert_eq!(stats["init_at"], "2026-07-01T00:00:00Z");
    assert_eq!(stats["first_live_run_at"], "2026-06-01T10:02:00Z");
    assert_eq!(stats["seconds_to_first_run"], 0);
}

// ─── AC5: nulls, and what is not a null ──────────────────────────────────────

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn missing_sentinel_table_or_row_is_null_without_error(pool: PgPool) {
    let f = Fixture::new(&pool, &config(REAL_BRAND, REAL_PROMPT)).await;
    f.assert_no_first_run("nothing stored").await;
    f.ingest("2026-06-01T10:02:00Z").await;

    for case in ["no table", "empty table"] {
        let stats = f.stats().await;
        assert_eq!(stats.get("error"), None, "{case}: {stats}");
        assert_eq!(stats["init_at"], Value::Null, "{case}");
        assert_eq!(stats["first_live_run_at"], "2026-06-01T10:02:00Z", "{case}");
        assert_eq!(stats["seconds_to_first_run"], Value::Null, "{case}");
        assert_eq!(stats["activation_state"], "needs_setup", "{case}");
        if case == "no table" {
            create_sentinel_table(&pool).await;
        }
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn database_failure_is_reported_not_passed_off_as_null(pool: PgPool) {
    create_sentinel_table(&pool).await;
    insert_sentinel(&pool, "instance", "2026-06-01T10:00:00Z").await;
    let f = Fixture::new(&pool, &config(REAL_BRAND, REAL_PROMPT)).await;
    f.ingest("2026-06-01T10:02:00Z").await;
    sqlx::query("ALTER TABLE prompt_runs RENAME TO prompt_runs_gone")
        .execute(&pool)
        .await
        .unwrap();

    let stats = f.stats().await;
    let error = stats["error"].as_str().expect("error must be set");
    // A fixed text: the database error detail (it would name the table) stays
    // in the server log.
    assert_eq!(error, "activation probe failed");
    assert!(!stats.to_string().contains("prompt_runs"), "{stats}");
    for figure in ["init_at", "first_live_run_at", "seconds_to_first_run"] {
        assert_eq!(stats[figure], Value::Null, "{figure}");
    }
    assert_eq!(stats["activation_state"], "needs_setup");
}

// ─── Which runs count ────────────────────────────────────────────────────────

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn mock_and_failed_runs_do_not_count(pool: PgPool) {
    create_sentinel_table(&pool).await;
    insert_sentinel(&pool, "instance", "2026-06-01T10:00:00Z").await;
    let real = config(REAL_BRAND, REAL_PROMPT);
    let f = Fixture::new(&pool, &real).await;
    f.assert_no_first_run("no run").await;

    let mock = MockProvider::new(ProviderName::Openai)
        .accept_model(MODEL)
        .queue_response("Acme");
    cli_run(&pool, &real, mock).await;
    f.post(
        "/v1/prompt-runs",
        json!({ "prompt_name": EXAMPLE_PROMPT_NAME, "provider": "mock" }),
    )
    .await;
    f.assert_no_first_run("mock runs").await;

    cli_run(&pool, &real, StandInProvider { fail: true }).await;
    f.assert_no_first_run("failed live run").await;
    assert_eq!(
        stored_runs(&pool).await,
        [
            ("ok".to_string(), "mock".to_string(), false),
            ("ok".to_string(), "mock".to_string(), false),
            ("failed".to_string(), "live".to_string(), false),
        ]
    );

    cli_run(&pool, &real, StandInProvider { fail: false }).await;
    f.assert_has_first_run("real run").await;
}

/// Brand × prompt, each stored by the CLI's path: only a real brand with a
/// real prompt counts.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn cli_runs_of_placeholder_text_do_not_count(pool: PgPool) {
    create_sentinel_table(&pool).await;
    insert_sentinel(&pool, "instance", "2026-06-01T10:00:00Z").await;
    let f = Fixture::new(&pool, &config(REAL_BRAND, REAL_PROMPT)).await;
    let one_line = EXAMPLE_PROMPT_TEXT.replace('\n', " ");
    for (brand, text, example) in [
        (PLACEHOLDER_BRAND, EXAMPLE_PROMPT_TEXT, true),
        (PLACEHOLDER_BRAND, REAL_PROMPT, false),
        ("your brand", REAL_PROMPT, false),
        (REAL_BRAND, EXAMPLE_PROMPT_TEXT, true),
        (REAL_BRAND, one_line.as_str(), true),
    ] {
        let case = format!("{brand} / {text:.20}");
        cli_run(&pool, &config(brand, text), StandInProvider { fail: false }).await;
        // The run itself is stored like any other.
        let last = stored_runs(&pool).await.pop().unwrap();
        assert_eq!(last, ("ok".into(), "live".into(), example), "{case}");
        f.assert_no_first_run(&case).await;
    }
    cli_run(
        &pool,
        &config(REAL_BRAND, REAL_PROMPT),
        StandInProvider { fail: false },
    )
    .await;
    f.assert_has_first_run("real brand, real prompt").await;
}

/// The ordinary way out of the scaffold: replace the example text, keep the
/// prompt's name. The prompt row is overwritten; the earlier run must not turn
/// into a real one.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn replacing_the_example_text_does_not_reclassify_earlier_runs(pool: PgPool) {
    create_sentinel_table(&pool).await;
    insert_sentinel(&pool, "instance", "2026-06-01T10:00:00Z").await;
    let example = config(REAL_BRAND, EXAMPLE_PROMPT_TEXT);
    let real = config(REAL_BRAND, REAL_PROMPT);
    let f = Fixture::new(&pool, &example).await;
    cli_run(&pool, &example, StandInProvider { fail: false }).await;

    declare(&pool, &real).await;
    let texts: Vec<String> = sqlx::query_scalar("SELECT text FROM prompts")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(texts, [REAL_PROMPT], "one prompt row, overwritten");
    f.assert_no_first_run("text replaced after the run").await;

    let before = Utc::now();
    cli_run(&pool, &real, StandInProvider { fail: false }).await;
    let first = timestamp(&f.stats().await["first_live_run_at"]).expect("first run");
    // Postgres keeps microseconds.
    assert!(first >= before - chrono::Duration::milliseconds(1));

    // And the other way round: a real run stays real.
    declare(&pool, &example).await;
    assert_eq!(
        timestamp(&f.stats().await["first_live_run_at"]),
        Some(first)
    );
}

/// After a change of `brand.name`, `anseo prompt run` stores its runs under a
/// new project. The placeholder project keeps its name and its runs stay out.
/// (The API server's start-up, which prefers a sole project's stored brand
/// over the file, is not part of this test.)
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn renaming_the_brand_after_a_run_does_not_reclassify_it(pool: PgPool) {
    create_sentinel_table(&pool).await;
    insert_sentinel(&pool, "instance", "2026-06-01T10:00:00Z").await;
    let placeholder = config(PLACEHOLDER_BRAND, REAL_PROMPT);
    cli_run(&pool, &placeholder, StandInProvider { fail: false }).await;
    let renamed = config(REAL_BRAND, REAL_PROMPT);
    let f = Fixture::new(&pool, &renamed).await;
    f.assert_no_first_run("renamed after the run").await;

    cli_run(&pool, &renamed, StandInProvider { fail: false }).await;
    f.assert_has_first_run("run under the new brand").await;
}

/// The server's own write paths follow the same rule, and still accept
/// placeholder text: nothing is refused.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn api_ingest_and_schedule_runs_follow_the_rule(pool: PgPool) {
    create_sentinel_table(&pool).await;
    insert_sentinel(&pool, "instance", "2026-06-01T10:00:00Z").await;
    for (brand, text, example) in [
        (PLACEHOLDER_BRAND, REAL_PROMPT, false),
        ("Example Co", EXAMPLE_PROMPT_TEXT, true),
        (REAL_BRAND, REAL_PROMPT, false),
    ] {
        let counts = brand == REAL_BRAND;
        let config = config(brand, text);
        let f = Fixture::new(&pool, &config).await;
        for path in ["api", "ingest", "schedule"] {
            sqlx::query("DELETE FROM prompt_runs")
                .execute(&pool)
                .await
                .unwrap();
            match path {
                "api" => {
                    f.post(
                        "/v1/prompt-runs",
                        json!({ "prompt_name": EXAMPLE_PROMPT_NAME, "provider": "openai" }),
                    )
                    .await
                }
                "ingest" => f.ingest("2026-06-01T10:02:00Z").await,
                _ => schedule_run(&pool, &config).await,
            }
            let case = format!("{brand} via {path}");
            assert_eq!(
                stored_runs(&pool).await,
                [("ok".to_string(), "live".to_string(), example)],
                "{case}"
            );
            if counts {
                f.assert_has_first_run(&case).await;
            } else {
                f.assert_no_first_run(&case).await;
            }
        }
    }
}

/// Dispatch a schedule for the project's prompt, through the code the worker
/// and the "run now" route use.
async fn schedule_run(pool: &PgPool, config: &Config) {
    let project: ProjectId = config.project_id();
    let project = Uuid::from_bytes(project.into_ulid().to_bytes());
    let schedule = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO schedules (id, project_id, name, cron, prompts, providers, paused) \
         VALUES ($1, $2, 's', 'hourly', $3, '[\"openai\"]', FALSE)",
    )
    .bind(schedule)
    .bind(project)
    .bind(json!([EXAMPLE_PROMPT_NAME]))
    .execute(pool)
    .await
    .expect("seed schedule");
    let outcome = anseo_scheduler::dispatch::run_schedule_now(
        pool,
        &anseo_storage::Storage::from_pool(pool.clone()),
        config,
        &registry_of(StandInProvider { fail: false }),
        schedule,
        project,
        "test",
        Utc::now(),
    )
    .await
    .expect("dispatch")
    .expect("schedule exists");
    assert_eq!((outcome.prompt_run_count, outcome.failed_run_count), (1, 0));
}
