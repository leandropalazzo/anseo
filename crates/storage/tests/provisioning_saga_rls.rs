//! Story 57.18 — Row-level security on org_provisioning_sagas and
//! operator_notifications.
//!
//! Tests run against an isolated database provisioned by the sqlx test
//! harness with all current migrations applied. Behavioural assertions use a
//! NOSUPERUSER NOBYPASSRLS role (rls_saga_app) so the row-level security
//! policies actually fire. The superuser connection (the sqlx test pool) is
//! used only to seed rows and read catalog metadata; assertions about
//! visibility and isolation are made through the app-role pool.

use anseo_storage::Storage;
use chrono::{Duration, Utc};
use sqlx::postgres::PgPoolOptions;
use sqlx::{Connection, Executor, PgConnection, PgPool};
use uuid::Uuid;

const APP_ROLE: &str = "rls_saga_app";

const ROLLBACK_SQL: &str =
    include_str!("../rollback/20261225000000_enable_rls_provisioning_tables.sql");

// ---------------------------------------------------------------------------
// Setup helpers
// ---------------------------------------------------------------------------

async fn app_role_storage(pool: &PgPool) -> Storage {
    pool.execute(
        format!(
            "DO $$ BEGIN \
                CREATE ROLE {APP_ROLE} NOLOGIN NOSUPERUSER NOBYPASSRLS; \
             EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; \
             END $$"
        )
        .as_str(),
    )
    .await
    .expect("create app role");

    pool.execute(
        format!(
            "GRANT USAGE ON SCHEMA public TO {APP_ROLE}; \
             GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {APP_ROLE}; \
             GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO {APP_ROLE}"
        )
        .as_str(),
    )
    .await
    .expect("grant app role");

    let role_pool = PgPoolOptions::new()
        .max_connections(4)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                conn.execute(format!("SET ROLE {APP_ROLE}").as_str())
                    .await?;
                Ok(())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await
        .expect("connect role pool");

    let (user, superuser, bypass): (String, bool, bool) = sqlx::query_as(
        "SELECT current_user::text, rolsuper, rolbypassrls \
         FROM pg_roles WHERE rolname = current_user",
    )
    .fetch_one(&role_pool)
    .await
    .expect("check role");
    assert_eq!(user, APP_ROLE);
    assert!(!superuser, "must not be superuser");
    assert!(!bypass, "must not have BYPASSRLS");

    Storage::from_pool(role_pool)
}

async fn org(pool: &PgPool, suffix: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ($1, $1) RETURNING id")
        .bind(format!("{suffix}-{}", Uuid::new_v4().simple()))
        .fetch_one(pool)
        .await
        .expect("seed org")
}

async fn operator(pool: &PgPool, suffix: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO operators (login) VALUES ($1) RETURNING id")
        .bind(format!("{suffix}-{}", Uuid::new_v4().simple()))
        .fetch_one(pool)
        .await
        .expect("seed operator")
}

/// Insert a saga row directly (superuser, bypasses RLS).
async fn raw_saga(pool: &PgPool, op_id: Uuid, org_id: Uuid, step: &str) -> Uuid {
    let hash = format!("testhash-{}", Uuid::new_v4().simple());
    let expires = Utc::now() + Duration::hours(24);
    sqlx::query_scalar(
        "INSERT INTO org_provisioning_sagas \
         (operator_id, org_id, step, verify_token_hash, verify_expires_at) \
         VALUES ($1, $2, $3::saga_step, $4, $5) RETURNING id",
    )
    .bind(op_id)
    .bind(org_id)
    .bind(step)
    .bind(&hash)
    .bind(expires)
    .fetch_one(pool)
    .await
    .expect("seed saga")
}

/// Insert a notification row directly (superuser, bypasses RLS).
async fn raw_notification(pool: &PgPool, org_id: Uuid) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO operator_notifications \
         (org_id, kind, subject, body_text) \
         VALUES ($1, 'security_alert', 'Test', '') RETURNING id",
    )
    .bind(org_id)
    .fetch_one(pool)
    .await
    .expect("seed notification")
}

// ---------------------------------------------------------------------------
// AC4 — ENABLE + FORCE on both tables
// ---------------------------------------------------------------------------

/// After all migrations both tables have relrowsecurity=true,
/// relforcerowsecurity=true, and at least one policy.
#[sqlx::test(migrations = "./migrations")]
async fn rls_enabled_and_forced_on_both_tables(pool: PgPool) {
    for table in ["org_provisioning_sagas", "operator_notifications"] {
        let (enabled, forced, policies): (bool, bool, i64) = sqlx::query_as(
            "SELECT c.relrowsecurity, c.relforcerowsecurity, \
                    (SELECT count(*) FROM pg_policies p \
                     WHERE p.schemaname = 'public' AND p.tablename = $1)::bigint \
             FROM pg_class c \
             WHERE c.relname = $1 AND c.relnamespace = 'public'::regnamespace",
        )
        .bind(table)
        .fetch_one(&pool)
        .await
        .unwrap_or_else(|e| panic!("pg_class query for '{table}': {e}"));

        assert!(
            enabled,
            "'{table}': relrowsecurity must be true (ENABLE ROW LEVEL SECURITY)"
        );
        assert!(
            forced,
            "'{table}': relforcerowsecurity must be true (FORCE ROW LEVEL SECURITY)"
        );
        assert!(
            policies >= 2,
            "'{table}': must have its row-security policies (got {policies})"
        );

        // The two organisation policies recreated by 20261225000000 must use the
        // NULLIF-safe expression in USING (and WITH CHECK where present).
        let rows: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT policyname::text, qual, with_check FROM pg_policies \
             WHERE schemaname = 'public' AND tablename = $1 ORDER BY policyname",
        )
        .bind(table)
        .fetch_all(&pool)
        .await
        .expect("pg_policies");
        let org_policies: Vec<_> = rows
            .iter()
            .filter(|(name, _, _)| name != "rls_token_lookup_provisioning_sagas")
            .collect();
        assert_eq!(
            org_policies.len(),
            2,
            "'{table}': expected its two organisation policies, got {rows:?}"
        );
        for (name, qual, with_check) in org_policies {
            for expr in [qual, with_check].into_iter().flatten() {
                assert!(
                    expr.contains("NULLIF(current_setting('app.org'::text, true), ''::text)")
                        || expr.contains("NULLIF(current_setting('app.org', true), '')"),
                    "'{table}' policy '{name}' must use NULLIF(current_setting('app.org', true), ''): {expr}"
                );
            }
            assert!(
                qual.is_some() || with_check.is_some(),
                "'{table}' policy '{name}' has no expression"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// AC2 — Idempotent create
// ---------------------------------------------------------------------------

/// A second create call for the same operator_id returns the existing row
/// (same id), bumps updated_at, and inserts no second row.
#[sqlx::test(migrations = "./migrations")]
async fn create_is_idempotent_for_same_operator(pool: PgPool) {
    let app = app_role_storage(&pool).await;
    let o_id = org(&pool, "idem-org").await;
    let op = operator(&pool, "idem-op").await;

    let hash = "idempotent-token-hash-57-18";
    let expires = Utc::now() + Duration::hours(24);

    let r1 = app
        .provisioning_sagas()
        .create(op, o_id, hash, expires)
        .await
        .expect("first create");

    // Record updated_at before the second call.
    let updated_before: (chrono::DateTime<Utc>,) =
        sqlx::query_as("SELECT updated_at FROM org_provisioning_sagas WHERE id = $1")
            .bind(r1.id)
            .fetch_one(&pool)
            .await
            .expect("read updated_at");

    // Brief pause so the clock can advance (Postgres timestamp precision is µs).
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;

    let r2 = app
        .provisioning_sagas()
        .create(op, o_id, "different-hash", expires)
        .await
        .expect("second create");

    // Same id — no second row inserted.
    assert_eq!(
        r1.id, r2.id,
        "idempotent create must return the same row id"
    );

    // updated_at must have advanced.
    assert!(
        r2.updated_at > updated_before.0,
        "second create must bump updated_at (before={}, after={})",
        updated_before.0,
        r2.updated_at
    );

    // Exactly one row for this operator.
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM org_provisioning_sagas WHERE operator_id = $1")
            .bind(op)
            .fetch_one(&pool)
            .await
            .expect("count sagas");
    assert_eq!(
        count, 1,
        "exactly one saga row must exist after two creates"
    );
}

// ---------------------------------------------------------------------------
// AC5 — Cross-org saga isolation
// ---------------------------------------------------------------------------

/// Org A's saga is not visible when querying under org B's scope, and vice
/// versa. The app-role pool enforces RLS; the superuser pool is used to seed
/// cross-org rows and verify their persistence.
#[sqlx::test(migrations = "./migrations")]
async fn saga_isolated_between_orgs(pool: PgPool) {
    let app = app_role_storage(&pool).await;
    let (a, b) = (org(&pool, "saga-a").await, org(&pool, "saga-b").await);
    let op_a = operator(&pool, "op-a").await;
    let op_b = operator(&pool, "op-b").await;

    let hash = "token-hash-isolation-test";
    let expires = Utc::now() + Duration::hours(24);

    // Create saga for org A via the app role.
    let saga_a = app
        .provisioning_sagas()
        .create(op_a, a, hash, expires)
        .await
        .expect("create saga for A");

    // Create saga for org B via superuser (seeds cross-org row).
    let _saga_b = raw_saga(&pool, op_b, b, "created").await;

    // Fetching from org A returns only org A's saga.
    let found_a = app
        .provisioning_sagas()
        .get_by_operator(op_a, a)
        .await
        .expect("get saga for A");
    assert_eq!(
        found_a.map(|r| r.id),
        Some(saga_a.id),
        "org A scope must return org A's saga"
    );

    // Fetching org B's operator from org A scope returns nothing.
    let found_b_in_a = app
        .provisioning_sagas()
        .get_by_operator(op_b, a)
        .await
        .expect("get org B's operator from A scope");
    assert!(
        found_b_in_a.is_none(),
        "org A scope must not expose org B's saga"
    );

    // Updates scoped to org A must not modify org B's saga.
    let saga_b = _saga_b;
    let step_b_before: String =
        sqlx::query_scalar("SELECT step::text FROM org_provisioning_sagas WHERE id = $1")
            .bind(saga_b)
            .fetch_one(&pool)
            .await
            .expect("step b before");
    app.provisioning_sagas()
        .advance_kms_done(saga_b, a)
        .await
        .expect("advance org B saga under org A scope is a no-op, not an error");
    let completed_b = app
        .provisioning_sagas()
        .complete(saga_b, "testhash", a)
        .await
        .expect("complete org B saga under org A scope");
    assert!(!completed_b, "org A scope must not complete org B's saga");
    let step_b_after: String =
        sqlx::query_scalar("SELECT step::text FROM org_provisioning_sagas WHERE id = $1")
            .bind(saga_b)
            .fetch_one(&pool)
            .await
            .expect("step b after");
    assert_eq!(step_b_before, "created");
    assert_eq!(
        step_b_after, step_b_before,
        "org B's saga must be untouched"
    );

    // The reverse direction: org B scope cannot see org A's saga.
    let found_a_in_b = app
        .provisioning_sagas()
        .get_by_operator(op_a, b)
        .await
        .expect("get org A operator from B scope");
    assert!(
        found_a_in_b.is_none(),
        "org B scope must not expose org A's saga"
    );

    // Positive control: org A can advance its own saga.
    app.provisioning_sagas()
        .advance_kms_done(saga_a.id, a)
        .await
        .expect("advance own saga");
    let step_a: String =
        sqlx::query_scalar("SELECT step::text FROM org_provisioning_sagas WHERE id = $1")
            .bind(saga_a.id)
            .fetch_one(&pool)
            .await
            .expect("step a");
    assert_eq!(
        step_a, "kms_done",
        "org A must be able to advance its own saga"
    );
}

// ---------------------------------------------------------------------------
// AC2 — concurrent creates for the same operator stay idempotent
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn concurrent_creates_for_same_operator_yield_one_row(pool: PgPool) {
    let app = std::sync::Arc::new(app_role_storage(&pool).await);
    let o_id = org(&pool, "conc-org").await;
    let op = operator(&pool, "conc-op").await;
    let expires = Utc::now() + Duration::hours(24);

    let mut handles = Vec::new();
    for i in 0..8 {
        let app = app.clone();
        handles.push(tokio::spawn(async move {
            app.provisioning_sagas()
                .create(op, o_id, &format!("conc-hash-{i}"), expires)
                .await
                .map(|r| r.id)
        }));
    }
    let mut ids = std::collections::BTreeSet::new();
    for h in handles {
        let id = h
            .await
            .expect("join")
            .expect("concurrent create must not error");
        ids.insert(id);
    }
    assert_eq!(
        ids.len(),
        1,
        "all concurrent creates must return the same saga"
    );
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM org_provisioning_sagas WHERE operator_id = $1")
            .bind(op)
            .fetch_one(&pool)
            .await
            .expect("count");
    assert_eq!(count, 1, "exactly one saga row after concurrent creates");
}

// ---------------------------------------------------------------------------
// AC3 — token lookup under the non-bypassing role
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn get_by_token_resolves_only_with_matching_token_under_app_role(pool: PgPool) {
    let app = app_role_storage(&pool).await;
    let a = org(&pool, "tok-a").await;
    let op = operator(&pool, "tok-op").await;
    let saga = raw_saga(&pool, op, a, "owner_set").await;
    let hash: String =
        sqlx::query_scalar("SELECT verify_token_hash FROM org_provisioning_sagas WHERE id = $1")
            .bind(saga)
            .fetch_one(&pool)
            .await
            .expect("hash");

    let found = app
        .provisioning_sagas()
        .get_by_token(saga, &hash)
        .await
        .expect("lookup with matching token");
    assert_eq!(
        found.map(|r| r.org_id),
        Some(a),
        "matching token resolves the saga and its org"
    );

    let wrong = app
        .provisioning_sagas()
        .get_by_token(saga, "not-the-hash")
        .await
        .expect("lookup with wrong token");
    assert!(wrong.is_none(), "wrong token must not resolve the saga");
}

// ---------------------------------------------------------------------------
// AC5 — Cross-org notification isolation
// ---------------------------------------------------------------------------

/// Notifications for org A are not visible under org B's scope.
#[sqlx::test(migrations = "./migrations")]
async fn notifications_isolated_between_orgs(pool: PgPool) {
    let app = app_role_storage(&pool).await;
    let (a, b) = (org(&pool, "notif-a").await, org(&pool, "notif-b").await);

    // Seed a notification for org B directly (superuser).
    let _notif_b = raw_notification(&pool, b).await;

    // Seed a notification for org A via the app role.
    let notif_a_id = app
        .notifications()
        .create(a, None, "security_alert", "Alert for A", "")
        .await
        .expect("create notification for A");

    // List from org A returns only org A's notification.
    let listed_a = app
        .notifications()
        .list_for_org(a, 50)
        .await
        .expect("list notifications for A");
    assert_eq!(
        listed_a.iter().map(|r| r.id).collect::<Vec<_>>(),
        vec![notif_a_id],
        "listing from org A must return only org A's notification"
    );

    // List from org B returns only org B's notification (1 row).
    let listed_b = app
        .notifications()
        .list_for_org(b, 50)
        .await
        .expect("list notifications for B");
    assert_eq!(
        listed_b.len(),
        1,
        "org B must have exactly one notification"
    );
    assert_ne!(
        listed_b[0].id, notif_a_id,
        "org B must not see org A's notification"
    );

    // mark_read on org A's notification from org B scope affects 0 rows.
    let marked = app
        .notifications()
        .mark_read(notif_a_id, b)
        .await
        .expect("mark_read from wrong org");
    assert!(
        !marked,
        "mark_read from org B must not affect org A's notification"
    );

    // Org A's notification is still unread.
    let still_unread: Option<Option<chrono::DateTime<Utc>>> =
        sqlx::query_scalar("SELECT read_at FROM operator_notifications WHERE id = $1")
            .bind(notif_a_id)
            .fetch_optional(&pool)
            .await
            .expect("check read_at");
    assert!(
        still_unread.flatten().is_none(),
        "org A's notification must still be unread after cross-org mark_read attempt"
    );
}

// ---------------------------------------------------------------------------
// AC5 — Fail closed: unset or empty app.org exposes no rows
// ---------------------------------------------------------------------------

/// When app.org is not set (or is the empty string), queries via the app role
/// return 0 rows and raise no error (fail-closed, no ''::uuid cast error).
#[sqlx::test(migrations = "./migrations")]
async fn unset_or_empty_app_org_fails_closed(pool: PgPool) {
    let a = org(&pool, "fail-closed-org").await;
    let op = operator(&pool, "fail-closed-op").await;
    // Seed rows directly so they exist in the DB.
    let _sid = raw_saga(&pool, op, a, "created").await;
    let _nid = raw_notification(&pool, a).await;

    // Open a direct connection as the app role (not from Storage, so we can
    // control the GUC state precisely).
    pool.execute(
        format!(
            "DO $$ BEGIN \
                CREATE ROLE {APP_ROLE} NOLOGIN NOSUPERUSER NOBYPASSRLS; \
             EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; \
             END $$; \
             GRANT USAGE ON SCHEMA public TO {APP_ROLE}; \
             GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {APP_ROLE}; \
             GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO {APP_ROLE}"
        )
        .as_str(),
    )
    .await
    .ok();

    let mut conn = PgConnection::connect_with(&pool.connect_options().clone())
        .await
        .expect("direct connection");
    conn.execute(format!("SET ROLE {APP_ROLE}").as_str())
        .await
        .expect("set role");

    // Case 1: app.org not set at all — queries return 0 rows, no error.
    let saga_count: i64 = sqlx::query_scalar("SELECT count(*) FROM org_provisioning_sagas")
        .fetch_one(&mut conn)
        .await
        .expect("saga count with unset app.org");
    assert_eq!(saga_count, 0, "unset app.org must yield 0 saga rows");

    let notif_count: i64 = sqlx::query_scalar("SELECT count(*) FROM operator_notifications")
        .fetch_one(&mut conn)
        .await
        .expect("notif count with unset app.org");
    assert_eq!(
        notif_count, 0,
        "unset app.org must yield 0 notification rows"
    );

    // Case 2: app.org set to '' (empty string, as left by a pooled connection
    // after a previous transaction's set_config). No cast error, still 0 rows.
    conn.execute("SELECT set_config('app.org', '', false)")
        .await
        .expect("set app.org to empty string");
    let current: String = sqlx::query_scalar("SELECT current_setting('app.org', true)")
        .fetch_one(&mut conn)
        .await
        .expect("read app.org");
    assert_eq!(
        current, "",
        "app.org must be the empty string for this case"
    );
    let saga_count_empty: i64 = sqlx::query_scalar("SELECT count(*) FROM org_provisioning_sagas")
        .fetch_one(&mut conn)
        .await
        .expect("saga count with empty app.org");
    assert_eq!(
        saga_count_empty, 0,
        "empty app.org must yield 0 saga rows without raising a cast error"
    );

    let notif_count_empty: i64 = sqlx::query_scalar("SELECT count(*) FROM operator_notifications")
        .fetch_one(&mut conn)
        .await
        .expect("notif count with empty app.org");
    assert_eq!(
        notif_count_empty, 0,
        "empty app.org must yield 0 notification rows without raising a cast error"
    );
}

// ---------------------------------------------------------------------------
// Rollback rehearsal — mirrors rls_org_scoped_tables.rs pattern
// ---------------------------------------------------------------------------

/// Applying the rollback SQL restores the state to what migration
/// 20261225000000 found (FORCE but no ENABLE, old policy expressions).
#[sqlx::test(migrations = "./migrations")]
async fn rollback_statements_restore_previous_state(pool: PgPool) {
    // Verify the post-migration state first.
    for table in ["org_provisioning_sagas", "operator_notifications"] {
        let (enabled, forced, policies): (bool, bool, i64) = sqlx::query_as(
            "SELECT c.relrowsecurity, c.relforcerowsecurity, \
                    (SELECT count(*) FROM pg_policies p \
                     WHERE p.schemaname = 'public' AND p.tablename = $1)::bigint \
             FROM pg_class c \
             WHERE c.relname = $1 AND c.relnamespace = 'public'::regnamespace",
        )
        .bind(table)
        .fetch_one(&pool)
        .await
        .unwrap_or_else(|e| panic!("pg_class for '{table}': {e}"));
        assert!(enabled, "pre-rollback: '{table}' must have ENABLE");
        assert!(forced, "pre-rollback: '{table}' must have FORCE");
        assert!(
            policies >= 1,
            "pre-rollback: '{table}' must have at least one policy"
        );
    }

    // Apply the rollback SQL (superuser).
    for stmt in ROLLBACK_SQL.split(';') {
        let stmt = stmt.trim();
        if !stmt.is_empty() {
            pool.execute(stmt)
                .await
                .unwrap_or_else(|e| panic!("rollback statement failed: {stmt}\nerror: {e}"));
        }
    }

    // After rollback: ENABLE must be gone, FORCE must remain, old policies present.
    for table in ["org_provisioning_sagas", "operator_notifications"] {
        let (enabled, forced, policies): (bool, bool, i64) = sqlx::query_as(
            "SELECT c.relrowsecurity, c.relforcerowsecurity, \
                    (SELECT count(*) FROM pg_policies p \
                     WHERE p.schemaname = 'public' AND p.tablename = $1)::bigint \
             FROM pg_class c \
             WHERE c.relname = $1 AND c.relnamespace = 'public'::regnamespace",
        )
        .bind(table)
        .fetch_one(&pool)
        .await
        .unwrap_or_else(|e| panic!("pg_class post-rollback for '{table}': {e}"));
        assert!(!enabled, "post-rollback: '{table}' must NOT have ENABLE");
        assert!(forced, "post-rollback: '{table}' must still have FORCE");
        assert!(
            policies >= 1,
            "post-rollback: '{table}' must have restored original policies (got {policies})"
        );
    }

    // The token-lookup policy must be gone after rollback.
    let token_policy: Option<String> = sqlx::query_scalar(
        "SELECT policyname::text FROM pg_policies \
         WHERE schemaname = 'public' \
           AND tablename = 'org_provisioning_sagas' \
           AND policyname = 'rls_token_lookup_provisioning_sagas'",
    )
    .fetch_optional(&pool)
    .await
    .expect("check token-lookup policy");
    assert!(
        token_policy.is_none(),
        "token-lookup policy must be removed by rollback"
    );
}
