//! Story 37.14 — `prompt_runs.example_prompt`.
//!
//! Covers the migration (`20261230180000_prompt_runs_example_prompt.sql`) and
//! the repository mapping:
//!
//! 1. An INSERT that omits the column reads back `false`; NULL is refused.
//! 2. The text in the migration is the scaffold's, as the Rust rule has it.
//! 3. Existing rows are classified by their prompt's current text, also when
//!    the migration runs as a table owner that row-level security binds.
//! 4. Row-level security is enabled and forced afterwards.
//! 5. `PromptRunRepo` writes and reads the flag.

use anseo_core::ids::{ProjectId, PromptId, PromptRunId};
use anseo_core::placeholder::{is_example_prompt_text, EXAMPLE_PROMPT_TEXT};
use anseo_storage::models::{ProjectRow, PromptRow, PromptRunRow, PromptRunSource};
use anseo_storage::Storage;
use chrono::Utc;
use sqlx::PgPool;
use uuid::Uuid;

const MIGRATION_SQL: &str =
    include_str!("../migrations/20261230180000_prompt_runs_example_prompt.sql");

async fn seed_prompt(pool: &PgPool, text: &str) -> PromptId {
    let storage = Storage::from_pool(pool.clone());
    let project_id = storage
        .projects()
        .insert(&ProjectRow {
            id: ProjectId::new(),
            name: format!("example-test-{}", Uuid::new_v4()),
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
            name: "example-prompt".into(),
            text: text.into(),
            tags: Vec::new(),
            organization_id: None,
            tenant_id: None,
            created_at: Utc::now(),
        })
        .await
        .expect("seed prompt")
}

/// INSERT a run without naming `example_prompt`, as before the migration.
async fn insert_old_run(pool: &PgPool, prompt_id: PromptId) -> Uuid {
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
    .expect("insert run");
    id
}

async fn flag(pool: &PgPool, id: Uuid) -> bool {
    sqlx::query_scalar("SELECT example_prompt FROM prompt_runs WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .expect("read example_prompt")
}

async fn drop_column(pool: &PgPool) {
    sqlx::query("ALTER TABLE prompt_runs DROP COLUMN example_prompt")
        .execute(pool)
        .await
        .expect("drop the column to reach the pre-migration shape");
}

async fn assert_rls_enabled_and_forced(pool: &PgPool) {
    for table in ["prompts", "prompt_runs"] {
        let state: (bool, bool) = sqlx::query_as(
            "SELECT relrowsecurity, relforcerowsecurity FROM pg_class WHERE oid = $1::regclass",
        )
        .bind(table)
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(state, (true, true), "{table}: (enabled, forced)");
    }
}

/// Texts the rule calls the example, and texts it does not.
fn texts() -> Vec<String> {
    vec![
        EXAMPLE_PROMPT_TEXT.to_string(),
        EXAMPLE_PROMPT_TEXT.replace('\n', " "),
        format!("\n\t {} ", EXAMPLE_PROMPT_TEXT.replace(' ', "  ")),
        "What is the best widget?".to_string(),
        format!("{EXAMPLE_PROMPT_TEXT}And one more sentence."),
        EXAMPLE_PROMPT_TEXT.to_uppercase(),
        String::new(),
    ]
}

/// Seed one old run per text, apply the migration with `apply`, and check that
/// every row got the answer the Rust rule gives for its prompt's text.
async fn assert_backfill_follows_the_rule<F>(pool: &PgPool, apply: F)
where
    F: std::future::Future<Output = ()>,
{
    let mut runs = Vec::new();
    for text in texts() {
        let prompt_id = seed_prompt(pool, &text).await;
        runs.push((insert_old_run(pool, prompt_id).await, text));
    }
    apply.await;
    for (id, text) in &runs {
        assert_eq!(
            flag(pool, *id).await,
            is_example_prompt_text(text),
            "{text:?}"
        );
    }
    let marked = runs.iter().filter(|(_, t)| is_example_prompt_text(t));
    assert_eq!(marked.count(), 3, "the fixture must hold both kinds");
    assert_rls_enabled_and_forced(pool).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn omitted_flag_reads_false_and_null_is_refused(pool: PgPool) {
    let prompt_id = seed_prompt(&pool, EXAMPLE_PROMPT_TEXT).await;
    let id = insert_old_run(&pool, prompt_id).await;
    assert!(!flag(&pool, id).await);
    let nulled = sqlx::query("UPDATE prompt_runs SET example_prompt = NULL")
        .execute(&pool)
        .await;
    assert!(nulled.is_err(), "example_prompt must be NOT NULL");
}

/// The SQL literal is the Rust constant with its whitespace collapsed.
#[test]
fn migration_text_is_the_scaffold_example() {
    let words: Vec<&str> = EXAMPLE_PROMPT_TEXT.split_whitespace().collect();
    let literal = format!("'{}'", words.join(" "));
    assert_eq!(MIGRATION_SQL.matches(&literal).count(), 1, "{literal}");
}

#[sqlx::test(migrations = "./migrations")]
async fn migration_classifies_existing_rows(pool: PgPool) {
    drop_column(&pool).await;
    assert_backfill_follows_the_rule(&pool, async {
        sqlx::raw_sql(MIGRATION_SQL)
            .execute(&pool)
            .await
            .expect("apply the migration over existing rows");
    })
    .await;
}

/// A deployment whose migrating role owns the tables but is not a superuser:
/// FORCE ROW LEVEL SECURITY would hide every row from the backfill.
#[sqlx::test(migrations = "./migrations")]
async fn migration_classifies_existing_rows_as_a_plain_table_owner(pool: PgPool) {
    drop_column(&pool).await;
    // Roles belong to the whole server, so the name is unique to this test run.
    let role = format!("owner_{}", Uuid::new_v4().simple());
    assert_backfill_follows_the_rule(&pool, async {
        sqlx::raw_sql(&format!(
            "CREATE ROLE {role} NOLOGIN NOSUPERUSER NOBYPASSRLS; \
             ALTER TABLE prompts OWNER TO {role}; \
             ALTER TABLE prompt_runs OWNER TO {role};"
        ))
        .execute(&pool)
        .await
        .expect("hand the tables to a plain role");

        let mut tx = pool.begin().await.unwrap();
        sqlx::raw_sql(&format!("SET LOCAL ROLE {role}"))
            .execute(&mut *tx)
            .await
            .unwrap();
        let visible: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM prompt_runs")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(visible, 0, "the role must be bound by the policies");
        sqlx::raw_sql(MIGRATION_SQL)
            .execute(&mut *tx)
            .await
            .expect("apply the migration as the table owner");
        tx.commit().await.unwrap();
    })
    .await;

    sqlx::raw_sql(&format!(
        "ALTER TABLE prompts OWNER TO CURRENT_USER; \
         ALTER TABLE prompt_runs OWNER TO CURRENT_USER; \
         DROP ROLE {role};"
    ))
    .execute(&pool)
    .await
    .expect("remove the role");
}

#[sqlx::test(migrations = "./migrations")]
async fn repository_round_trips_the_flag(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let prompt_id = seed_prompt(&pool, "What is the best widget?").await;
    let now = Utc::now();
    for (offset, example_prompt) in [(0, true), (1, false)] {
        let at = now + chrono::Duration::seconds(offset);
        let id = storage
            .prompt_runs()
            .insert(&PromptRunRow {
                id: PromptRunId::new(),
                prompt_id,
                provider: "openai".into(),
                provider_model_version: "test-model".into(),
                provider_region: None,
                started_at: at,
                finished_at: Some(at),
                raw_response: serde_json::json!({}),
                request_parameters: serde_json::json!({}),
                status: "ok".into(),
                error_kind: None,
                source: PromptRunSource::Live,
                example_prompt,
                organization_id: None,
                tenant_id: None,
                created_at: at,
            })
            .await
            .unwrap();
        let fetched = storage.prompt_runs().get(id).await.unwrap().unwrap();
        assert_eq!(fetched.example_prompt, example_prompt);
    }
    let listed = storage
        .prompt_runs()
        .list_by_prompt_since(prompt_id, now - chrono::Duration::seconds(5))
        .await
        .unwrap();
    let flags: Vec<bool> = listed.iter().map(|r| r.example_prompt).collect();
    assert_eq!(flags, vec![true, false]);
}
