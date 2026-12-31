//! Concurrent `persist_records` calls for the same `anseo.yaml`.
//!
//! Two `anseo prompt run` processes started against one database (a cron
//! overlap, or the CLI smoke suite when `DATABASE_URL` is exported) upsert the
//! same deterministic project and prompt ids at the same moment. `prompts`
//! carries two unique indexes (the primary key and
//! `prompts_project_name_unique`), so the upsert has to tolerate a concurrent
//! writer on both; arbitrating on the primary key alone lets the loser fail
//! with `duplicate key value violates unique constraint
//! "prompts_project_name_unique"`.

use std::collections::HashMap;
use std::sync::Arc;

use anseo_core::{Config, ProviderName};
use anseo_providers::{
    persistence::persist_records, MockProvider, Orchestrator, OrchestratorFilter, ProviderRegistry,
};
use anseo_storage::Storage;
use sqlx::PgPool;

/// Enough distinct prompts that, without the fix, at least one first-insert
/// collision between the writers is near certain on every run.
const PROMPTS: usize = 60;
const WRITERS: usize = 6;

fn config(text: &str) -> Config {
    let mut yaml = String::from("schema_version: '0.1'\nbrand:\n  name: Acme\nprompts:\n");
    for i in 0..PROMPTS {
        yaml.push_str(&format!("  - name: prompt-{i}\n    text: \"{text} {i}\"\n"));
    }
    yaml.push_str("providers:\n  - name: openai\n    model: mock-model\n");
    Config::from_yaml_str(&yaml).unwrap()
}

async fn count(pool: &PgPool, sql: &str) -> i64 {
    sqlx::query_scalar::<_, i64>(sql)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Every writer succeeds, and the parents exist exactly once.
#[sqlx::test(migrations = "../storage/migrations")]
async fn concurrent_persist_of_the_same_config_never_conflicts(pool: PgPool) {
    let cfg = Arc::new(config("first text"));

    let mut writers = tokio::task::JoinSet::new();
    for _ in 0..WRITERS {
        let storage = Storage::from_pool(pool.clone());
        let cfg = Arc::clone(&cfg);
        writers.spawn(async move { persist_records(&storage, &cfg, &[]).await.map(|_| ()) });
    }
    while let Some(joined) = writers.join_next().await {
        joined
            .expect("writer task panicked")
            .expect("a concurrent persist of the same config must not fail");
    }

    assert_eq!(count(&pool, "SELECT COUNT(*) FROM projects").await, 1);
    assert_eq!(
        count(&pool, "SELECT COUNT(*) FROM prompts").await,
        PROMPTS as i64
    );
}

/// The upsert still does its two jobs when run one after another: a rerun
/// rewrites the prompt text in place, and runs attach to the existing prompt.
#[sqlx::test(migrations = "../storage/migrations")]
async fn rerun_updates_prompt_text_and_keeps_one_row_per_prompt(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());

    let first = config("first text");
    persist_records(&storage, &first, &[]).await.unwrap();

    let second = config("edited text");
    let mut provider = MockProvider::new(ProviderName::Openai);
    for _ in 0..PROMPTS {
        provider = provider.queue_response("ok");
    }
    let mut registry: ProviderRegistry = HashMap::new();
    registry.insert(ProviderName::Openai, Arc::new(provider));
    let records = Orchestrator::new(second.clone(), registry)
        .run_all(OrchestratorFilter::default())
        .await;
    assert_eq!(records.len(), PROMPTS);
    persist_records(&storage, &second, &records).await.unwrap();

    assert_eq!(
        count(&pool, "SELECT COUNT(*) FROM prompts").await,
        PROMPTS as i64
    );
    assert_eq!(
        count(
            &pool,
            "SELECT COUNT(*) FROM prompts WHERE text LIKE 'edited text %'"
        )
        .await,
        PROMPTS as i64
    );
    assert_eq!(
        count(&pool, "SELECT COUNT(*) FROM prompt_runs").await,
        PROMPTS as i64
    );
}

/// A prompt name already held under a different id (for example one created
/// through the API, whose ids are random) is reported, not silently skipped:
/// the runs about to be inserted reference the config-derived id. The error
/// is the same unique violation callers saw before the upsert was made
/// concurrency-safe.
#[sqlx::test(migrations = "../storage/migrations")]
async fn prompt_name_held_under_another_id_is_still_a_unique_violation(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let cfg = config("first text");

    sqlx::query("INSERT INTO projects (id, name) VALUES ($1, 'Acme')")
        .bind(cfg.project_id())
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO prompts (id, project_id, name, text) VALUES ($1, $2, 'prompt-0', 't')",
    )
    .bind(anseo_core::PromptId::new())
    .bind(cfg.project_id())
    .execute(&pool)
    .await
    .unwrap();

    let err = persist_records(&storage, &cfg, &[])
        .await
        .err()
        .expect("a name held under another id must be an error");
    let anseo_storage::Error::Sqlx(sqlx::Error::Database(db)) = &err else {
        panic!("expected a database error, got {err:?}");
    };
    assert_eq!(db.constraint(), Some("prompts_project_name_unique"));
    assert_eq!(
        count(
            &pool,
            "SELECT COUNT(*) FROM prompts WHERE name = 'prompt-0'"
        )
        .await,
        1,
        "the existing prompt must be left alone"
    );
}
