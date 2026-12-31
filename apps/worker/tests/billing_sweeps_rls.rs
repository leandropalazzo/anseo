//! D9 — billing sweeps work under NOSUPERUSER NOBYPASSRLS
//!
//! Verifies that all three billing maintenance sweeps (`maybe_run_topup_expiry`,
//! `maybe_run_monthly_renewal`, `maybe_run_scheduled_cancellation_downgrade`)
//! function correctly when the Postgres role has neither SUPERUSER nor BYPASSRLS
//! privileges.
//!
//! The original bug: the sweep loops queried FORCE ROW SECURITY tables
//! (`org_entitlements`, `topup_allocations`) with no `app.org` GUC set,
//! so NOSUPERUSER NOBYPASSRLS connections saw zero rows and silently skipped
//! every org.
//!
//! The fix: each sweep queries `SELECT id FROM organizations` (no RLS) for the
//! full org list, then delegates per-org work to `begin_in_org`-scoped helpers
//! that set `app.org` themselves.

#[path = "../../../crates/storage/tests/support/restricted.rs"]
mod restricted;

use anseo_storage::Storage;
use sqlx::pool::PoolOptions;
use sqlx::{Executor, PgPool};
use std::time::Instant;
use uuid::Uuid;

const D9_SWEEP_ROLE: &str = "d9_billing_sweeps_rls";

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

async fn ensure_sweep_role(pool: &PgPool) {
    pool.execute(
        format!(
            "DO $$ BEGIN \
                CREATE ROLE {D9_SWEEP_ROLE} NOLOGIN NOSUPERUSER NOBYPASSRLS; \
             EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; \
             END $$"
        )
        .as_str(),
    )
    .await
    .expect("create sweep rls role");

    pool.execute(
        format!(
            "GRANT USAGE ON SCHEMA public TO {D9_SWEEP_ROLE}; \
             GRANT SELECT, INSERT, UPDATE, DELETE \
               ON ALL TABLES IN SCHEMA public TO {D9_SWEEP_ROLE}; \
             GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO {D9_SWEEP_ROLE}"
        )
        .as_str(),
    )
    .await
    .expect("grant sweep role privileges");
}

/// A pool on which every connection is NOSUPERUSER NOBYPASSRLS.
async fn restricted_pool(pool: &PgPool) -> PgPool {
    let options = PoolOptions::<sqlx::Postgres>::new().max_connections(4);
    if let Some(login) = restricted::app_login(pool) {
        return options.connect_with(login).await.expect("restricted login");
    }
    ensure_sweep_role(pool).await;
    options
        .after_connect(|conn, _| {
            Box::pin(async move {
                conn.execute(format!("SET ROLE {D9_SWEEP_ROLE}").as_str())
                    .await?;
                Ok(())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await
        .expect("build restricted pool")
}

async fn seed_org(pool: &PgPool, slug: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ($1, $1) RETURNING id")
        .bind(slug)
        .fetch_one(pool)
        .await
        .expect("seed org")
}

/// Seed Org 1: has an expired topup allocation (expires_at in the past).
async fn seed_org_expired_topup(pool: &PgPool) -> Uuid {
    let org_id = seed_org(pool, &format!("d9-topup-{}", Uuid::new_v4().simple())).await;

    // Insert an expired topup allocation.
    sqlx::query(
        "INSERT INTO topup_allocations \
         (org_id, sku, credits_qcr, remaining_qcr, expires_at) \
         VALUES ($1, 'agency_6800', 200, 200, now() - INTERVAL '1 day')",
    )
    .bind(org_id)
    .execute(pool)
    .await
    .expect("insert expired topup allocation");

    // Reflect that balance.
    sqlx::query(
        "INSERT INTO org_credit_balances \
         (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at, updated_at) \
         VALUES ($1, 0, 200, now() + INTERVAL '30 days', now())",
    )
    .bind(org_id)
    .execute(pool)
    .await
    .expect("seed topup balance");

    org_id
}

/// Seed Org 2: annual subscription with stale monthly_reset_at (renewal due).
async fn seed_org_annual_renewal(pool: &PgPool) -> Uuid {
    let org_id = seed_org(pool, &format!("d9-renewal-{}", Uuid::new_v4().simple())).await;

    sqlx::query(
        "INSERT INTO org_entitlements \
         (org_id, plan, seat_count, stripe_subscription_id, monthly_allowance_qcr, \
          cancel_at_period_end, billing_interval, synced_at) \
         VALUES ($1, 'pro', 1, 'sub_d9_renewal', 800, false, 'year', now())",
    )
    .bind(org_id)
    .execute(pool)
    .await
    .expect("seed annual renewal entitlements");

    sqlx::query(
        "INSERT INTO org_credit_balances \
         (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at, updated_at) \
         VALUES ($1, 0, 0, now() - INTERVAL '2 months', now())",
    )
    .bind(org_id)
    .execute(pool)
    .await
    .expect("seed stale balance for renewal org");

    org_id
}

/// Seed Org 3: cancel_at_period_end=true, current_period_end already elapsed.
async fn seed_org_overdue_cancellation(pool: &PgPool) -> Uuid {
    let org_id = seed_org(pool, &format!("d9-cancel-{}", Uuid::new_v4().simple())).await;

    sqlx::query(
        "INSERT INTO org_entitlements \
         (org_id, plan, seat_count, stripe_subscription_id, monthly_allowance_qcr, \
          cancel_at_period_end, current_period_end, billing_interval, synced_at) \
         VALUES ($1, 'pro', 1, 'sub_d9_cancel', 800, true, \
                 now() - INTERVAL '1 day', 'year', now())",
    )
    .bind(org_id)
    .execute(pool)
    .await
    .expect("seed overdue cancellation entitlements");

    sqlx::query(
        "INSERT INTO org_credit_balances \
         (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at, updated_at) \
         VALUES ($1, 400, 0, now() + INTERVAL '15 days', now())",
    )
    .bind(org_id)
    .execute(pool)
    .await
    .expect("seed balance for overdue cancellation org");

    org_id
}

// ---------------------------------------------------------------------------
// D9 — all three sweeps work under NOSUPERUSER NOBYPASSRLS
// ---------------------------------------------------------------------------

/// D9: Billing sweeps must correctly process all orgs when the worker connection
/// has NOSUPERUSER NOBYPASSRLS.  The fix queries `organizations` (no RLS) for
/// the org list, then delegates per-org work via `begin_in_org` which sets
/// the `app.org` GUC so FORCE ROW SECURITY tables work correctly.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d9_billing_sweeps_work_under_nosuperuser_nobypassrls(pool: PgPool) {
    let restricted_pool = restricted_pool(&pool).await;

    // Confirm the pool connections are neither superuser nor BYPASSRLS.
    let (is_super, bypassrls): (bool, bool) =
        sqlx::query_as("SELECT rolsuper, rolbypassrls FROM pg_roles WHERE rolname = current_user")
            .fetch_one(&restricted_pool)
            .await
            .expect("check role attributes");
    assert!(!is_super, "D9: sweep role must not be superuser");
    assert!(!bypassrls, "D9: sweep role must not have BYPASSRLS");

    // Seed all three test orgs via the superuser pool.
    let org1 = seed_org_expired_topup(&pool).await;
    let org2 = seed_org_annual_renewal(&pool).await;
    let org3 = seed_org_overdue_cancellation(&pool).await;

    let storage = Storage::from_pool(restricted_pool);

    // -----------------------------------------------------------------------
    // Verify the restricted pool's org visibility before invoking sweeps.
    // -----------------------------------------------------------------------

    // D9: `SELECT id FROM organizations` must return all orgs — no RLS on
    // `organizations`, so NOSUPERUSER NOBYPASSRLS sees all rows.
    let org_ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM organizations")
        .fetch_all(storage.pool())
        .await
        .expect("D9: organizations must be queryable under NOSUPERUSER NOBYPASSRLS");

    assert!(
        org_ids.contains(&org1),
        "D9: org1 must be visible from organizations under restricted role"
    );
    assert!(
        org_ids.contains(&org2),
        "D9: org2 must be visible from organizations under restricted role"
    );
    assert!(
        org_ids.contains(&org3),
        "D9: org3 must be visible from organizations under restricted role"
    );

    // -----------------------------------------------------------------------
    // Invoke the REAL production sweep functions (D9 fix).
    // Passing `None` as the timer triggers an immediate run on first call.
    // -----------------------------------------------------------------------

    let mut last_topup_expiry: Option<Instant> = None;
    let mut last_monthly_renewal: Option<Instant> = None;
    let mut last_cancellation_downgrade: Option<Instant> = None;

    // Sweep 1: Topup expiry — calls `expire_due_topups` per org under restricted role.
    anseo_worker::run::maybe_run_topup_expiry(&storage, &mut last_topup_expiry).await;

    // Sweep 2: Monthly credit renewal — calls `lazy_apply_monthly_renewal_in_tx` per org.
    anseo_worker::run::maybe_run_monthly_renewal(&storage, &mut last_monthly_renewal).await;

    // Sweep 3: Scheduled cancellation downgrade — applies Free downgrade for
    // orgs with cancel_at_period_end=true and current_period_end <= now().
    anseo_worker::run::maybe_run_scheduled_cancellation_downgrade(
        &storage,
        &mut last_cancellation_downgrade,
    )
    .await;

    // -----------------------------------------------------------------------
    // Assertions: all three timers must have fired (sweeps completed)
    // -----------------------------------------------------------------------
    assert!(
        last_topup_expiry.is_some(),
        "D9: topup expiry sweep must have run and set its timer"
    );
    assert!(
        last_monthly_renewal.is_some(),
        "D9: monthly renewal sweep must have run and set its timer"
    );
    assert!(
        last_cancellation_downgrade.is_some(),
        "D9: cancellation downgrade sweep must have run and set its timer"
    );

    // Verify second call with a fresh timer = None also runs (independent timers, D9).
    let mut second_topup: Option<Instant> = None;
    let mut second_renewal: Option<Instant> = None;
    let mut second_cancel: Option<Instant> = None;
    anseo_worker::run::maybe_run_topup_expiry(&storage, &mut second_topup).await;
    anseo_worker::run::maybe_run_monthly_renewal(&storage, &mut second_renewal).await;
    anseo_worker::run::maybe_run_scheduled_cancellation_downgrade(&storage, &mut second_cancel)
        .await;
    assert!(
        second_topup.is_some() && second_renewal.is_some() && second_cancel.is_some(),
        "D9: each sweep timer is independent — None always triggers a run"
    );

    // Org 1: expired topup must be zeroed.
    let topup_qcr: i32 =
        sqlx::query_scalar("SELECT topup_remaining_qcr FROM org_credit_balances WHERE org_id = $1")
            .bind(org1)
            .fetch_one(&pool)
            .await
            .expect("D9: balance row for org1");
    assert_eq!(topup_qcr, 0, "D9: org1 expired topup must be zeroed");

    // Org 2: annual renewal must have granted monthly credits.
    let monthly_qcr: i32 = sqlx::query_scalar(
        "SELECT monthly_remaining_qcr FROM org_credit_balances WHERE org_id = $1",
    )
    .bind(org2)
    .fetch_one(&pool)
    .await
    .expect("D9: balance row for org2");
    assert!(
        monthly_qcr > 0,
        "D9: org2 annual subscription must have monthly credits renewed by sweep"
    );

    // Org 3: overdue cancellation must be downgraded to free.
    let plan: String = sqlx::query_scalar("SELECT plan FROM org_entitlements WHERE org_id = $1")
        .bind(org3)
        .fetch_one(&pool)
        .await
        .expect("D9: entitlements row for org3");
    assert_eq!(
        plan, "free",
        "D9: org3 must be downgraded to free after overdue cancellation"
    );

    // Org 3: monthly balance must be zeroed after downgrade.
    let org3_monthly: i32 = sqlx::query_scalar(
        "SELECT monthly_remaining_qcr FROM org_credit_balances WHERE org_id = $1",
    )
    .bind(org3)
    .fetch_one(&pool)
    .await
    .expect("D9: balance row for org3");
    assert_eq!(
        org3_monthly, 0,
        "D9: org3 monthly credits must be zeroed after downgrade"
    );
}

/// Story 70.5: the pending-refund sweep restores each organization's own
/// credits, and leaves refunds that may still be in flight.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn pending_refunds_return_to_their_own_organization(pool: PgPool) {
    let admin = Storage::from_pool(pool.clone());
    let credits = admin.credits();
    let mut orgs = Vec::new();
    for (granted, debited) in [(100, 10), (200, 25)] {
        let org = seed_org(&pool, &format!("refund-{}", Uuid::new_v4().simple())).await;
        let reset_at = chrono::Utc::now() + chrono::Duration::days(30);
        credits
            .grant_monthly_credits(org, granted, reset_at, None)
            .await
            .expect("grant");
        for (ref_id, amount) in [
            (format!("stale-{org}"), debited),
            (format!("fresh-{org}"), 3),
        ] {
            let receipt = credits
                .debit_credits_atomic(org, amount, Some(&ref_id), Some("tier1standard"))
                .await
                .expect("debit");
            credits
                .upsert_pending_refund(org, &ref_id, receipt.monthly_qcr, receipt.topup_qcr)
                .await
                .expect("pending refund");
        }
        orgs.push((org, granted, debited));
    }
    sqlx::query(
        "UPDATE pending_refunds SET created_at = now() - interval '15 minutes' \
         WHERE ref_id LIKE 'stale-%'",
    )
    .execute(&pool)
    .await
    .expect("age");

    let runtime = Storage::from_pool(restricted_pool(&pool).await);
    // The second sweep finds nothing left to refund.
    for _ in 0..2 {
        anseo_worker::run::maybe_run_pending_refund_reconciliation(&runtime, &mut None).await;
        for (org, granted, debited) in &orgs {
            let balance: i32 = sqlx::query_scalar(
                "SELECT monthly_remaining_qcr FROM org_credit_balances WHERE org_id = $1",
            )
            .bind(org)
            .fetch_one(&pool)
            .await
            .expect("balance");
            assert_eq!(balance, granted - 3, "only the stale debit is refunded");
            let refunds: Vec<(i32, String)> = sqlx::query_as(
                "SELECT delta_qcr, ref_id FROM credit_ledger \
                 WHERE org_id = $1 AND reason = 'provider_error_refund'",
            )
            .bind(org)
            .fetch_all(&pool)
            .await
            .expect("ledger");
            assert_eq!(refunds, [(*debited, format!("stale-{org}"))]);
            let pending: Vec<String> =
                sqlx::query_scalar("SELECT ref_id FROM pending_refunds WHERE org_id = $1")
                    .bind(org)
                    .fetch_all(&pool)
                    .await
                    .expect("pending");
            assert_eq!(pending, [format!("fresh-{org}")]);
        }
    }
}
