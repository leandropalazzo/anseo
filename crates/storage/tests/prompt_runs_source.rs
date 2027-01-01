//! Story 37.15 AC1 — `prompt_runs.source` provenance column.
//!
//! Covers the migration (`20261230120000_prompt_runs_source.sql`) and the
//! repository mapping:
//!
//! 1. The column is `TEXT NOT NULL DEFAULT 'live'`.
//! 2. The CHECK accepts `live` / `mock` and rejects everything else, NULL
//!    included.
//! 3. An INSERT that omits `source` reads back `live`.
//! 4. Rows that existed before the migration are backfilled to `live`.
//! 5. `PromptRunRepo` writes and reads the discriminator for both variants.
//! 6. Row-level security on `prompt_runs` is still enabled and forced.

use anseo_core::ids::{ProjectId, PromptId, PromptRunId};
use anseo_storage::models::{ProjectRow, PromptRow, PromptRunRow, PromptRunSource};
use anseo_storage::Storage;
use chrono::{Duration, Utc};
use serde_json::json;
use sqlx::{PgPool, Row};
use uuid::Uuid;

const MIGRATION_SQL: &str = include_str!("../migrations/20261230120000_prompt_runs_source.sql");

async fn seed_prompt(pool: &PgPool) -> PromptId {
    let storage = Storage::from_pool(pool.clone());
    let project_id = storage
        .projects()
        .insert(&ProjectRow {
            id: ProjectId::new(),
            name: format!("source-test-{}", Uuid::new_v4()),
            organization_id: None,
            tenant_id: None,
            created_at: Utc::now(),
        })
        .await
        .expect("seed project");
    storage
        .prompts()
        .insert(&PromptRow {
            id: PromptId::new(),
            project_id,
            name: "p".into(),
            text: "t".into(),
            tags: Vec::new(),
            organization_id: None,
            tenant_id: None,
            created_at: Utc::now(),
        })
        .await
        .expect("seed prompt")
}

/// INSERT a run the way a writer unaware of `source` would: the column is not
/// named at all.
async fn insert_without_source(pool: &PgPool, prompt_id: PromptId) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO prompt_runs \
             (id, prompt_id, provider, provider_model_version, started_at, status) \
         VALUES ($1, $2, 'openai', 'test-model', now(), 'ok')",
    )
    .bind(id)
    .bind(prompt_id)
    .execute(pool)
    .await
    .expect("insert run without source");
    id
}

async fn insert_with_source(
    pool: &PgPool,
    prompt_id: PromptId,
    source: Option<&str>,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO prompt_runs \
             (id, prompt_id, provider, provider_model_version, started_at, status, source) \
         VALUES ($1, $2, 'openai', 'test-model', now(), 'ok', $3)",
    )
    .bind(id)
    .bind(prompt_id)
    .bind(source)
    .execute(pool)
    .await
    .map(|_| id)
}

async fn source_of(pool: &PgPool, id: Uuid) -> String {
    sqlx::query_scalar::<_, String>("SELECT source FROM prompt_runs WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .expect("read source")
}

/// SQLSTATE of a constraint failure, or a panic naming what came back instead.
fn sqlstate(result: Result<Uuid, sqlx::Error>, what: &str) -> String {
    match result {
        Err(sqlx::Error::Database(e)) => e.code().map(|c| c.into_owned()).unwrap_or_default(),
        other => panic!("{what}: expected a database error, got {other:?}"),
    }
}

fn run_row(prompt_id: PromptId, source: PromptRunSource, offset_secs: i64) -> PromptRunRow {
    // Whole seconds: Postgres keeps microseconds, `Utc::now()` has nanoseconds.
    let at = chrono::DateTime::from_timestamp(Utc::now().timestamp(), 0).unwrap()
        + Duration::seconds(offset_secs);
    PromptRunRow {
        id: PromptRunId::new(),
        prompt_id,
        provider: "openai".into(),
        provider_model_version: "test-model".into(),
        provider_region: None,
        started_at: at,
        finished_at: Some(at),
        raw_response: json!({}),
        request_parameters: json!({}),
        status: "ok".into(),
        error_kind: None,
        source,
        example_prompt: false,
        organization_id: None,
        tenant_id: None,
        created_at: at,
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn source_column_is_text_not_null_default_live(pool: PgPool) {
    let row = sqlx::query(
        "SELECT data_type, is_nullable, column_default \
         FROM information_schema.columns \
         WHERE table_schema = current_schema() \
           AND table_name = 'prompt_runs' AND column_name = 'source'",
    )
    .fetch_optional(&pool)
    .await
    .unwrap()
    .expect("prompt_runs.source must exist");
    assert_eq!(row.get::<String, _>("data_type"), "text");
    assert_eq!(row.get::<String, _>("is_nullable"), "NO");
    assert_eq!(
        row.get::<Option<String>, _>("column_default").as_deref(),
        Some("'live'::text")
    );

    let check: String = sqlx::query_scalar(
        "SELECT pg_get_constraintdef(c.oid) FROM pg_constraint c \
         WHERE c.conrelid = 'prompt_runs'::regclass \
           AND c.conname = 'prompt_runs_source_check' AND c.contype = 'c'",
    )
    .fetch_optional(&pool)
    .await
    .unwrap()
    .expect("prompt_runs_source_check must exist");
    assert!(
        check.contains("'live'") && check.contains("'mock'"),
        "{check}"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn insert_without_source_reads_live(pool: PgPool) {
    let prompt_id = seed_prompt(&pool).await;
    let id = insert_without_source(&pool, prompt_id).await;
    assert_eq!(source_of(&pool, id).await, "live");
}

#[sqlx::test(migrations = "./migrations")]
async fn check_accepts_live_and_mock_only(pool: PgPool) {
    let prompt_id = seed_prompt(&pool).await;

    for accepted in ["live", "mock"] {
        let id = insert_with_source(&pool, prompt_id, Some(accepted))
            .await
            .unwrap_or_else(|e| panic!("source={accepted} must be accepted: {e}"));
        assert_eq!(source_of(&pool, id).await, accepted);
    }

    // 23514 = check_violation.
    for rejected in ["synthetic", "LIVE", "Mock", "", " live", "test"] {
        let code = sqlstate(
            insert_with_source(&pool, prompt_id, Some(rejected)).await,
            rejected,
        );
        assert_eq!(code, "23514", "source={rejected:?} must fail the CHECK");
    }

    // 23502 = not_null_violation: an explicit NULL does not fall back to the
    // default, and must not slip past the CHECK as "unknown".
    let code = sqlstate(insert_with_source(&pool, prompt_id, None).await, "NULL");
    assert_eq!(code, "23502", "source=NULL must be rejected");

    let updated = sqlx::query("UPDATE prompt_runs SET source = 'replayed'")
        .execute(&pool)
        .await;
    assert!(updated.is_err(), "UPDATE to an unknown source must fail");
}

/// AC1 "existing rows get DEFAULT 'live'": take the schema back to its
/// pre-migration shape with rows present, then apply the migration file.
#[sqlx::test(migrations = "./migrations")]
async fn migration_backfills_existing_rows_to_live(pool: PgPool) {
    let prompt_id = seed_prompt(&pool).await;
    sqlx::query("ALTER TABLE prompt_runs DROP COLUMN source")
        .execute(&pool)
        .await
        .expect("drop source to reach the pre-migration shape");

    let mut existing = Vec::new();
    for status in ["ok", "failed", "ok"] {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO prompt_runs \
                 (id, prompt_id, provider, provider_model_version, started_at, status) \
             VALUES ($1, $2, 'openai', 'test-model', now(), $3)",
        )
        .bind(id)
        .bind(prompt_id)
        .bind(status)
        .execute(&pool)
        .await
        .expect("insert pre-migration run");
        existing.push(id);
    }

    sqlx::raw_sql(MIGRATION_SQL)
        .execute(&pool)
        .await
        .expect("apply the source migration over existing rows");

    for id in existing {
        assert_eq!(source_of(&pool, id).await, "live");
    }
    let not_live: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM prompt_runs WHERE source IS DISTINCT FROM 'live'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(not_live, 0);

    // The re-applied column behaves like the migrated one for new rows.
    let id = insert_without_source(&pool, prompt_id).await;
    assert_eq!(source_of(&pool, id).await, "live");
}

#[sqlx::test(migrations = "./migrations")]
async fn repository_round_trips_both_sources(pool: PgPool) {
    let prompt_id = seed_prompt(&pool).await;
    let storage = Storage::from_pool(pool.clone());

    let live = run_row(prompt_id, PromptRunSource::Live, 0);
    let mock = run_row(prompt_id, PromptRunSource::Mock, 1);
    for row in [&live, &mock] {
        let id = storage.prompt_runs().insert(row).await.unwrap();
        let fetched = storage
            .prompt_runs()
            .get(id)
            .await
            .unwrap()
            .expect("run must round-trip");
        assert_eq!(fetched.source, row.source);
        assert_eq!(fetched.id, row.id);
        assert_eq!(fetched.prompt_id, row.prompt_id);
        assert_eq!(fetched.status, row.status);
        assert_eq!(fetched.started_at, row.started_at);
        assert_eq!(
            source_of(&pool, Uuid::from_bytes(id.into_ulid().to_bytes())).await,
            row.source.as_wire_str()
        );
    }

    let listed = storage
        .prompt_runs()
        .list_by_prompt_since(prompt_id, live.started_at - Duration::seconds(1))
        .await
        .unwrap();
    let sources: Vec<PromptRunSource> = listed.iter().map(|r| r.source).collect();
    assert_eq!(
        sources,
        vec![PromptRunSource::Live, PromptRunSource::Mock],
        "ordered by started_at"
    );

    // The transactional variant writes the same column.
    let in_tx = run_row(prompt_id, PromptRunSource::Mock, 2);
    let mut tx = pool.begin().await.unwrap();
    storage
        .prompt_runs()
        .insert_in_tx(&mut tx, &in_tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let fetched = storage.prompt_runs().get(in_tx.id).await.unwrap().unwrap();
    assert_eq!(fetched.source, PromptRunSource::Mock);
}

#[sqlx::test(migrations = "./migrations")]
async fn row_level_security_on_prompt_runs_is_unchanged(pool: PgPool) {
    let (enabled, forced): (bool, bool) = sqlx::query_as(
        "SELECT relrowsecurity, relforcerowsecurity FROM pg_class \
         WHERE oid = 'prompt_runs'::regclass",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(enabled, "prompt_runs must keep ENABLE ROW LEVEL SECURITY");
    assert!(forced, "prompt_runs must keep FORCE ROW LEVEL SECURITY");

    let policies: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT policyname, qual, with_check FROM pg_policies \
         WHERE schemaname = current_schema() AND tablename = 'prompt_runs'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert!(!policies.is_empty(), "prompt_runs must keep its policies");
    for (name, qual, with_check) in &policies {
        let text = format!(
            "{} {}",
            qual.as_deref().unwrap_or(""),
            with_check.as_deref().unwrap_or("")
        );
        assert!(
            text.contains("org_id") && !text.contains("source"),
            "policy {name} must stay keyed on org_id only: {text}"
        );
    }
}

#[test]
fn wire_strings_round_trip() {
    for source in [PromptRunSource::Live, PromptRunSource::Mock] {
        assert_eq!(PromptRunSource::parse(source.as_wire_str()), Some(source));
        assert_eq!(
            PromptRunSource::try_from(source.as_wire_str().to_string()),
            Ok(source)
        );
        assert_eq!(source.to_string(), source.as_wire_str());
    }
    assert_eq!(PromptRunSource::Live.as_wire_str(), "live");
    assert_eq!(PromptRunSource::Mock.as_wire_str(), "mock");
    assert!(PromptRunSource::Mock.is_mock());
    assert!(!PromptRunSource::Live.is_mock());
    for unknown in ["", "LIVE", "synthetic", "mock "] {
        assert_eq!(PromptRunSource::parse(unknown), None);
        assert!(PromptRunSource::try_from(unknown.to_string()).is_err());
    }
}
