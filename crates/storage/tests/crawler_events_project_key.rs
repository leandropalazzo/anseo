//! Story 70.3 fix: `crawler_events` rows are unique per project.
//!
//! Migration `20261229036500` replaces `UNIQUE (source_adapter, raw_event_id)`
//! with `UNIQUE (project_id, source_adapter, raw_event_id)`. These tests run it
//! on an empty database, on a table that already holds rows, and on a table
//! where an operator built the new index beforehand.

use sqlx::migrate::Migrator;
use sqlx::{Executor, PgPool};
use uuid::Uuid;

const LAST_BEFORE: i64 = 20261229036000;
const OLD_KEY: &str = "crawler_events_source_raw_unique";
const NEW_KEY: &str = "crawler_events_project_source_raw_unique";
const NEW_KEY_DEFINITION: &str = "UNIQUE (project_id, source_adapter, raw_event_id)";
const GRANTEE: &str = "crawler_key_test_reader";

fn migrator_through(version: i64) -> Migrator {
    let mut migrator = sqlx::migrate!("./migrations");
    migrator.migrations = migrator
        .migrations
        .iter()
        .filter(|m| m.version <= version)
        .cloned()
        .collect::<Vec<_>>()
        .into();
    migrator
}

async fn new_project(pool: &PgPool) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO projects (id, name) VALUES ($1, $2)")
        .bind(id)
        .bind(format!("crawler-key-{id}"))
        .execute(pool)
        .await
        .expect("project");
    id
}

async fn insert(pool: &PgPool, project: Uuid, adapter: &str, raw: &str) -> Result<u64, String> {
    sqlx::query(
        "INSERT INTO crawler_events \
         (project_id, ts, bot_id, path, status, source_adapter, raw_event_id, privacy_mode) \
         VALUES ($1, now(), 'openai-gptbot', '/docs', 200, $2, $3, 'hashed')",
    )
    .bind(project)
    .bind(adapter)
    .bind(raw)
    .execute(pool)
    .await
    .map(|done| done.rows_affected())
    .map_err(|e| match e.as_database_error() {
        Some(db) => format!(
            "{} {}",
            db.code().unwrap_or_default(),
            db.constraint().unwrap_or_default()
        ),
        None => e.to_string(),
    })
}

/// The sink's statement: a row that is already there is skipped.
async fn insert_once(pool: &PgPool, project: Uuid, adapter: &str, raw: &str) -> u64 {
    sqlx::query(
        "INSERT INTO crawler_events \
         (project_id, ts, bot_id, path, status, source_adapter, raw_event_id, privacy_mode) \
         VALUES ($1, now(), 'openai-gptbot', '/docs', 200, $2, $3, 'hashed') \
         ON CONFLICT (project_id, source_adapter, raw_event_id) DO NOTHING",
    )
    .bind(project)
    .bind(adapter)
    .bind(raw)
    .execute(pool)
    .await
    .expect("insert with the new conflict target")
    .rows_affected()
}

async fn unique_keys(pool: &PgPool) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT conname::text, pg_get_constraintdef(oid) FROM pg_constraint \
         WHERE conrelid = 'public.crawler_events'::regclass AND contype = 'u' ORDER BY 1",
    )
    .fetch_all(pool)
    .await
    .expect("unique keys")
}

/// Owner, grants, row-security flags and policy count of the table, and the
/// grants on its id sequence.
async fn access_state(pool: &PgPool) -> (String, String, bool, bool, i64, String) {
    sqlx::query_as(
        "SELECT pg_get_userbyid(c.relowner)::text, COALESCE(c.relacl::text, ''), \
                c.relrowsecurity, c.relforcerowsecurity, \
                (SELECT count(*) FROM pg_policies \
                  WHERE schemaname = 'public' AND tablename = 'crawler_events'), \
                COALESCE((SELECT s.relacl::text FROM pg_class s \
                  WHERE s.oid = 'public.crawler_events_id_seq'::regclass), '') \
         FROM pg_class c WHERE c.oid = 'public.crawler_events'::regclass",
    )
    .fetch_one(pool)
    .await
    .expect("access state")
}

async fn rows(pool: &PgPool) -> Vec<(i64, Uuid, String, String, String)> {
    sqlx::query_as(
        "SELECT id, project_id, source_adapter, raw_event_id, inserted_at::text \
         FROM crawler_events ORDER BY id",
    )
    .fetch_all(pool)
    .await
    .expect("rows")
}

/// A table as it is before the migration: rows of two projects, and a grant to
/// an application role. Returns the two projects.
async fn table_before(pool: &PgPool) -> (Uuid, Uuid) {
    migrator_through(LAST_BEFORE)
        .run(pool)
        .await
        .expect("earlier migrations");
    pool.execute(
        format!(
            "DO $$ BEGIN CREATE ROLE {GRANTEE} NOLOGIN; \
             EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END $$; \
             GRANT SELECT, INSERT ON crawler_events TO {GRANTEE}; \
             GRANT USAGE ON SEQUENCE crawler_events_id_seq TO {GRANTEE}"
        )
        .as_str(),
    )
    .await
    .expect("grant");
    let (one, two) = (new_project(pool).await, new_project(pool).await);
    for (project, adapter, raw) in [
        (one, "api_ingest", "api_ingest:0"),
        (one, "api_ingest", "api_ingest:1"),
        (one, "cloudflare_logpush", "ray-1"),
        (two, "web_log", "api_ingest:0"),
        (two, "ga4", "1"),
    ] {
        assert_eq!(insert(pool, project, adapter, raw).await, Ok(1));
    }
    (one, two)
}

async fn assert_new_key(pool: &PgPool) {
    assert_eq!(
        unique_keys(pool).await,
        vec![(NEW_KEY.to_string(), NEW_KEY_DEFINITION.to_string())]
    );
    let usable: bool = sqlx::query_scalar(
        "SELECT indisvalid AND indisunique AND indisready FROM pg_index \
         WHERE indexrelid = ('public.' || $1)::regclass",
    )
    .bind(NEW_KEY)
    .fetch_one(pool)
    .await
    .expect("index");
    assert!(usable);
}

#[sqlx::test(migrations = "./migrations")]
async fn an_empty_database_gets_the_project_key(pool: PgPool) {
    assert_new_key(&pool).await;
    let (_, _, row_security, forced, policies, _) = access_state(&pool).await;
    assert_eq!((row_security, forced, policies), (false, false, 0));

    let (one, two) = (new_project(&pool).await, new_project(&pool).await);
    assert_eq!(insert_once(&pool, one, "api_ingest", "same").await, 1);
    assert_eq!(insert_once(&pool, two, "api_ingest", "same").await, 1);
    assert_eq!(insert_once(&pool, one, "web_log", "same").await, 1);
    assert_eq!(insert_once(&pool, one, "api_ingest", "same").await, 0);
    assert_eq!(
        insert(&pool, two, "api_ingest", "same").await,
        Err(format!("23505 {NEW_KEY}"))
    );
}

#[sqlx::test(migrations = false)]
async fn existing_rows_survive_and_projects_stop_colliding(pool: PgPool) {
    let (one, two) = table_before(&pool).await;

    // The old key: one project's id blocks the same id of another project.
    assert_eq!(
        insert(&pool, two, "api_ingest", "api_ingest:0").await,
        Err(format!("23505 {OLD_KEY}"))
    );
    // Rows that are unique under the old key are unique under the wider key.
    let clashes: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM (SELECT 1 FROM crawler_events \
         GROUP BY project_id, source_adapter, raw_event_id HAVING count(*) > 1) d",
    )
    .fetch_one(&pool)
    .await
    .expect("clashes");
    assert_eq!(clashes, 0);

    let (rows_before, access_before) = (rows(&pool).await, access_state(&pool).await);
    assert!(access_before.1.contains(GRANTEE), "{access_before:?}");
    assert!(access_before.5.contains(GRANTEE), "{access_before:?}");

    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .expect("the migration on a table with rows");

    assert_eq!(rows(&pool).await, rows_before);
    assert_eq!(access_state(&pool).await, access_before);
    assert_new_key(&pool).await;

    // The row the old key refused is now stored, once.
    assert_eq!(
        insert_once(&pool, two, "api_ingest", "api_ingest:0").await,
        1
    );
    assert_eq!(
        insert_once(&pool, two, "api_ingest", "api_ingest:0").await,
        0
    );
    assert_eq!(insert_once(&pool, one, "ga4", "1").await, 1);
    assert_eq!(
        insert(&pool, one, "cloudflare_logpush", "ray-1").await,
        Err(format!("23505 {NEW_KEY}"))
    );
    assert_eq!(rows(&pool).await.len(), rows_before.len() + 2);
}

/// An operator with a large table may build the index beforehand without
/// blocking writes. The migration then adopts it.
#[sqlx::test(migrations = false)]
async fn an_index_built_beforehand_is_adopted(pool: PgPool) {
    let (_, two) = table_before(&pool).await;
    pool.execute(
        format!(
            "CREATE UNIQUE INDEX CONCURRENTLY {NEW_KEY} \
             ON crawler_events (project_id, source_adapter, raw_event_id)"
        )
        .as_str(),
    )
    .await
    .expect("index built by hand");
    let (rows_before, access_before) = (rows(&pool).await, access_state(&pool).await);

    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .expect("the migration with the index in place");

    assert_eq!(rows(&pool).await, rows_before);
    assert_eq!(access_state(&pool).await, access_before);
    assert_new_key(&pool).await;
    assert_eq!(
        insert_once(&pool, two, "api_ingest", "api_ingest:0").await,
        1
    );
}

/// An index of that name that is not the expected key stops the migration and
/// leaves the table as it was.
#[sqlx::test(migrations = false)]
async fn an_unusable_index_of_that_name_stops_the_migration(pool: PgPool) {
    table_before(&pool).await;
    for (what, statement) in [
        (
            "other columns",
            format!("CREATE UNIQUE INDEX {NEW_KEY} ON crawler_events (project_id, raw_event_id)"),
        ),
        (
            "not unique",
            format!(
                "CREATE INDEX {NEW_KEY} \
                 ON crawler_events (project_id, source_adapter, raw_event_id)"
            ),
        ),
        (
            "partial",
            format!(
                "CREATE UNIQUE INDEX {NEW_KEY} \
                 ON crawler_events (project_id, source_adapter, raw_event_id) \
                 WHERE status = 200"
            ),
        ),
    ] {
        pool.execute(statement.as_str()).await.expect(what);
        let failed = sqlx::migrate!("./migrations").run(&pool).await;
        assert!(failed.is_err(), "{what}: the migration must stop");
        let keys = unique_keys(&pool).await;
        assert_eq!(keys.len(), 1, "{what}: {keys:?}");
        assert_eq!(keys[0].0, OLD_KEY, "{what}");
        pool.execute(format!("DROP INDEX {NEW_KEY}").as_str())
            .await
            .expect("drop");
    }
    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .expect("the migration once the index is gone");
    assert_new_key(&pool).await;
}
