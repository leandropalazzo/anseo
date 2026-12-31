//! Story 70.5 — the worker boots and ticks as a LOGIN NOSUPERUSER NOBYPASSRLS
//! role, without running the migrator.

#[path = "../../../crates/storage/tests/support/restricted.rs"]
mod restricted;

use std::time::{Duration, Instant};

use anseo_storage::tenant::{inherit_scope, with_org};
use anseo_storage::Storage;
use anseo_worker::boot::{db_role_readiness, ensure_migrated, is_production};
use restricted::{migration_role, runtime_role, tenant, Binary, Role, Tenant};
use sqlx::PgPool;
use uuid::Uuid;

const WORKER: &str = env!("CARGO_BIN_EXE_anseo-worker");

/// A tick claimed an hour ago and never completed, for the reaper to roll on.
async fn stale_tick(pool: &PgPool, t: &Tenant) -> Uuid {
    let schedule = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO schedules (id, project_id, name, cron, prompts, providers, org_id) \
         VALUES ($1, $2, 'hourly-watch', 'hourly', '[\"p\"]', '[\"openai\"]', $3)",
    )
    .bind(schedule)
    .bind(t.project)
    .bind(t.org)
    .execute(pool)
    .await
    .expect("schedule");
    sqlx::query_scalar(
        "INSERT INTO schedule_ticks (id, schedule_id, tick_ts, status, claimed_at, claimed_by, org_id) \
         VALUES (gen_random_uuid(), $1, now() - interval '1 hour', 'claimed', \
         now() - interval '1 hour', 'gone', $2) RETURNING id",
    )
    .bind(schedule)
    .bind(t.org)
    .fetch_one(pool)
    .await
    .expect("tick")
}

/// Remove the newest ledger row, so one migration looks pending.
async fn unapply_latest(pool: &PgPool) -> i64 {
    sqlx::query_scalar(
        "DELETE FROM _sqlx_migrations WHERE version = \
         (SELECT max(version) FROM _sqlx_migrations) RETURNING version",
    )
    .fetch_one(pool)
    .await
    .expect("ledger")
}

fn assert_names_the_step_only(message: &str, version: i64, role: &Role) {
    assert!(message.contains(&version.to_string()), "{message}");
    assert!(message.contains("sqlx migrate run"), "{message}");
    for secret in [role.password(), role.url().as_str(), "permission denied"] {
        assert!(!message.contains(secret), "leaked {secret}: {message}");
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn migrator_is_skipped_or_explained(pool: PgPool) {
    let role = runtime_role(&pool).await;
    let storage = Storage::from_pool(role.pool().await);
    ensure_migrated(&storage).await.expect("nothing pending");

    let version = unapply_latest(&pool).await;
    let err = ensure_migrated(&storage).await.expect_err("pending");
    assert_names_the_step_only(&format!("{err:?}"), version, &role);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn binary_with_pending_migrations_exits_with_the_step(pool: PgPool) {
    let role = runtime_role(&pool).await;
    let version = unapply_latest(&pool).await;
    let mut worker = Binary::spawn(WORKER, &[], &[("DATABASE_URL", &role.url())]);
    let status = worker.wait();
    let log = worker.log();
    assert!(!status.success(), "{log}");
    assert_names_the_step_only(&log, version, &role);
}

/// A ledger that does not match this build is not a missing migration step.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn an_unknown_ledger_entry_is_reported_as_such(pool: PgPool) {
    let role = runtime_role(&pool).await;
    sqlx::query(
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) \
         VALUES (99991231000000, 'from a newer build', true, ''::bytea, 0)",
    )
    .execute(&pool)
    .await
    .expect("ledger");
    let storage = Storage::from_pool(role.pool().await);
    let err = ensure_migrated(&storage).await.expect_err("mismatch");
    let message = format!("{err:?}");
    assert!(message.contains("does not match this build"), "{message}");
    assert!(!message.contains("sqlx migrate run"), "{message}");
}

/// A migration role is NOSUPERUSER NOBYPASSRLS too. When one of its migrations
/// fails, the message names that migration and its cause, not a missing right.
#[sqlx::test(migrations = false)]
async fn a_failed_migration_names_its_cause_for_a_migration_role(pool: PgPool) {
    const VIEW_SECURITY: &str = "20261230170000";
    let role = migration_role(&pool).await;
    let owner = role.pool().await;
    let storage = Storage::from_pool(owner.clone());
    ensure_migrated(&storage).await.expect("applies them all");

    // Un-apply that migration and take away the view it changes.
    sqlx::raw_sql(&format!(
        "DELETE FROM _sqlx_migrations WHERE version >= {VIEW_SECURITY}; \
         ALTER VIEW brands RENAME TO brands_moved"
    ))
    .execute(&owner)
    .await
    .expect("break");
    let in_process = format!("{:?}", ensure_migrated(&storage).await.expect_err("fails"));
    // The failed attempt holds the migration lock until its connection closes.
    owner.close().await;
    let mut worker = Binary::spawn(WORKER, &[], &[("DATABASE_URL", &role.url())]);
    let status = worker.wait();
    let log = worker.log();
    assert!(!status.success(), "{log}");
    for message in [&in_process, &log] {
        for expected in [VIEW_SECURITY, "42P01", "brands"] {
            assert!(message.contains(expected), "no {expected}: {message}");
        }
        for wrong in ["cannot apply migrations", role.password(), &role.url()] {
            assert!(!message.contains(wrong), "{wrong}: {message}");
        }
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn binary_ticks_for_every_organization(pool: PgPool) {
    let a = tenant(&pool, "Acme").await;
    let b = tenant(&pool, "Initech").await;
    let ticks = [stale_tick(&pool, &a).await, stale_tick(&pool, &b).await];
    let role = runtime_role(&pool).await;

    let mut worker = Binary::spawn(
        WORKER,
        &[],
        &[("DATABASE_URL", &role.url()), ("ANSEO_ENV", "production")],
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let open: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM schedule_ticks WHERE id = ANY($1) AND status = 'claimed'",
        )
        .bind(&ticks[..])
        .fetch_one(&pool)
        .await
        .expect("ticks");
        if open == 0 {
            break;
        }
        assert!(worker.exit().is_none(), "exited:\n{}", worker.log());
        assert!(Instant::now() < deadline, "no tick:\n{}", worker.log());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // Let the rest of the first tick, and one more, run.
    tokio::time::sleep(Duration::from_secs(7)).await;
    assert!(worker.exit().is_none(), "exited:\n{}", worker.log());
    let log = worker.log();
    assert!(log.contains("worker.ready"), "{log}");
    assert!(log.contains("worker.reaper_swept"), "{log}");
    for failure in [
        "permission denied",
        "row-level security",
        "_failed",
        "_error",
        "service.db_role_bypasses_rls",
    ] {
        assert!(!log.contains(failure), "{failure}:\n{log}");
    }
    let orgs: Vec<(Uuid, Uuid)> =
        sqlx::query_as("SELECT id, org_id FROM schedule_ticks WHERE id = ANY($1)")
            .bind(&ticks[..])
            .fetch_all(&pool)
            .await
            .expect("owners");
    assert!(orgs.contains(&(ticks[0], a.org)) && orgs.contains(&(ticks[1], b.org)));
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn role_readiness_matches_the_api(pool: PgPool) {
    let role = runtime_role(&pool).await;
    let restricted = Storage::from_pool(role.pool().await);
    let bypassing = Storage::from_pool(pool.clone());
    assert_eq!(db_role_readiness(&restricted, true).await.unwrap(), None);
    assert_eq!(db_role_readiness(&bypassing, false).await.unwrap(), None);
    assert!(db_role_readiness(&bypassing, true).await.unwrap().is_some());
    assert!(is_production(Some("workos"), None));
    assert!(is_production(None, Some("production")));
    assert!(!is_production(Some("legacy"), None));
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_spawned_task_needs_the_inherited_scope(pool: PgPool) {
    let a = tenant(&pool, "Acme").await;
    tenant(&pool, "Initech").await;
    let role = runtime_role(&pool).await;
    let runtime = role.pool().await;

    let count = |runtime: PgPool| async move {
        let storage = Storage::from_pool(runtime);
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM projects")
            .fetch_one(storage.tenant_pool())
            .await
            .expect("count")
    };
    let (bare, scoped) = with_org(a.org, async {
        (
            tokio::spawn(count(runtime.clone())),
            tokio::spawn(inherit_scope(count(runtime.clone()))),
        )
    })
    .await;
    assert_eq!((bare.await.unwrap(), scoped.await.unwrap()), (0, 1));
}
