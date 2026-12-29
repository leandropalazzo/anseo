//! Story 60.1 — Integration tests for the run-credit ledger.
//!
//! Covers AC2 (migration), AC3 (grants), AC4 (debits), AC5 (concurrency),
//! AC6 (refunds), and AC7 (Stripe event idempotency + RLS isolation).
//!
//! All tests use `#[sqlx::test(migrations = "./migrations")]` unless they
//! need to control the migration sequence (upgrade-path test).

use anseo_storage::{
    repositories::credits::{CreditError, DebitReceipt, RefundTarget, TopupPack},
    Storage,
};
use sqlx::{Connection, Executor, PgConnection, PgPool, Row};
use std::sync::Arc;
use tokio::sync::Barrier;
use uuid::Uuid;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

const CREDITS_APP_ROLE: &str = "credits_rls_app";
const CREDITS_OWNER_ROLE: &str = "credits_rls_owner";

async fn seed_org(pool: &PgPool) -> Uuid {
    let tag = Uuid::new_v4().simple().to_string();
    sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ($1, $1) RETURNING id")
        .bind(format!("credits-org-{tag}"))
        .fetch_one(pool)
        .await
        .expect("seed org")
}

async fn balance_row(pool: &PgPool, org_id: Uuid) -> Option<(i32, i32)> {
    let row = sqlx::query(
        "SELECT monthly_remaining_qcr, topup_remaining_qcr \
         FROM org_credit_balances WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_optional(pool)
    .await
    .expect("read balance");
    row.map(|r| (r.get(0), r.get(1)))
}

async fn balance_row_full(
    pool: &PgPool,
    org_id: Uuid,
) -> Option<(
    i32,
    i32,
    chrono::DateTime<chrono::Utc>,
    chrono::DateTime<chrono::Utc>,
)> {
    let row = sqlx::query(
        "SELECT monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at, updated_at \
         FROM org_credit_balances WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_optional(pool)
    .await
    .expect("read balance full");
    row.map(|r| (r.get(0), r.get(1), r.get(2), r.get(3)))
}

fn is_check_violation(err: &sqlx::Error) -> bool {
    match err {
        sqlx::Error::Database(db) => db.code().as_deref() == Some("23514"),
        _ => false,
    }
}

fn is_rls_violation(err: &sqlx::Error) -> bool {
    match err {
        sqlx::Error::Database(db) => db.code().as_deref() == Some("42501"),
        _ => false,
    }
}

/// Seed a consistent initial credit state: balance row + matching ledger rows.
async fn seed_credits(pool: &PgPool, org_id: Uuid, monthly: i32, topup: i32) {
    sqlx::query(
        "INSERT INTO org_credit_balances \
         (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at, updated_at) \
         VALUES ($1, $2, $3, now(), now())",
    )
    .bind(org_id)
    .bind(monthly)
    .bind(topup)
    .execute(pool)
    .await
    .expect("insert balance row");
    if monthly > 0 {
        sqlx::query(
            "INSERT INTO credit_ledger (org_id, delta_qcr, bucket, reason) \
             VALUES ($1, $2, 'monthly', 'monthly_grant')",
        )
        .bind(org_id)
        .bind(monthly)
        .execute(pool)
        .await
        .expect("insert monthly ledger row");
    }
    if topup > 0 {
        sqlx::query(
            "INSERT INTO credit_ledger (org_id, delta_qcr, bucket, reason, expires_at) \
             VALUES ($1, $2, 'topup', 'topup_purchase', now() + INTERVAL '90 days')",
        )
        .bind(org_id)
        .bind(topup)
        .execute(pool)
        .await
        .expect("insert topup ledger row");
    }
}

async fn ledger_rows(pool: &PgPool, org_id: Uuid) -> Vec<(String, i32, String)> {
    sqlx::query(
        "SELECT bucket, delta_qcr, reason FROM credit_ledger \
         WHERE org_id = $1 ORDER BY created_at, id",
    )
    .bind(org_id)
    .fetch_all(pool)
    .await
    .expect("read ledger")
    .into_iter()
    .map(|r| (r.get(0), r.get(1), r.get(2)))
    .collect()
}

// ---------------------------------------------------------------------------
// AC2 — Migration
// ---------------------------------------------------------------------------

/// Fresh-database migration applies cleanly and all expected structures exist.
#[sqlx::test(migrations = "./migrations")]
async fn migration_creates_tables_and_constraints(pool: PgPool) {
    // org_credit_balances exists with correct columns
    let cols: Vec<String> = sqlx::query_scalar(
        "SELECT column_name::text FROM information_schema.columns \
         WHERE table_schema = 'public' AND table_name = 'org_credit_balances' \
         ORDER BY ordinal_position",
    )
    .fetch_all(&pool)
    .await
    .expect("list org_credit_balances columns");
    for expected in [
        "org_id",
        "monthly_remaining_qcr",
        "topup_remaining_qcr",
        "monthly_reset_at",
        "updated_at",
    ] {
        assert!(
            cols.iter().any(|c| c == expected),
            "missing column: {expected}"
        );
    }

    // credit_ledger exists
    let cl_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM information_schema.tables \
         WHERE table_schema = 'public' AND table_name = 'credit_ledger')",
    )
    .fetch_one(&pool)
    .await
    .expect("check credit_ledger");
    assert!(cl_exists, "credit_ledger must exist");

    // stripe_events exists (no org_id column)
    let se_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM information_schema.tables \
         WHERE table_schema = 'public' AND table_name = 'stripe_events')",
    )
    .fetch_one(&pool)
    .await
    .expect("check stripe_events");
    assert!(se_exists, "stripe_events must exist");

    // org_entitlements accepts the two new plans
    let org_id = seed_org(&pool).await;
    for plan in ["starter", "agency"] {
        sqlx::query(
            "INSERT INTO org_entitlements \
             (org_id, plan, seat_count, synced_at) VALUES ($1, $2, 1, now()) \
             ON CONFLICT (org_id) DO UPDATE SET plan = EXCLUDED.plan",
        )
        .bind(org_id)
        .bind(plan)
        .execute(&pool)
        .await
        .unwrap_or_else(|e| panic!("plan '{plan}' must be accepted: {e}"));
    }

    // org_entitlements rejects unknown plans
    let err = sqlx::query(
        "INSERT INTO org_entitlements (org_id, plan, seat_count, synced_at) \
         VALUES ($1, 'unknown_plan', 1, now())",
    )
    .bind(seed_org(&pool).await)
    .execute(&pool)
    .await;
    assert!(
        err.is_err(),
        "unknown plan must be rejected by CHECK constraint"
    );

    // auto_topup_sku rejects unknown SKUs
    let err2 = sqlx::query(
        "INSERT INTO org_entitlements (org_id, plan, seat_count, synced_at, auto_topup_sku) \
         VALUES ($1, 'free', 1, now(), 'bad_sku')",
    )
    .bind(seed_org(&pool).await)
    .execute(&pool)
    .await;
    assert!(err2.is_err(), "unknown auto_topup_sku must be rejected");

    // Negative balances rejected
    let org2 = seed_org(&pool).await;
    let err3 = sqlx::query(
        "INSERT INTO org_credit_balances \
         (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at, updated_at) \
         VALUES ($1, -1, 0, now(), now())",
    )
    .bind(org2)
    .execute(&pool)
    .await;
    assert!(err3.is_err(), "negative monthly balance must be rejected");

    let err4 = sqlx::query(
        "INSERT INTO org_credit_balances \
         (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at, updated_at) \
         VALUES ($1, 0, -1, now(), now())",
    )
    .bind(org2)
    .execute(&pool)
    .await;
    assert!(err4.is_err(), "negative topup balance must be rejected");

    // RLS enabled + forced on tenant tables
    for table in ["org_credit_balances", "credit_ledger"] {
        let (enabled, forced): (bool, bool) = sqlx::query_as(
            "SELECT relrowsecurity, relforcerowsecurity FROM pg_class \
             WHERE relname = $1 AND relnamespace = 'public'::regnamespace",
        )
        .bind(table)
        .fetch_one(&pool)
        .await
        .expect("read pg_class");
        assert!(enabled, "{table}: relrowsecurity must be true");
        assert!(forced, "{table}: relforcerowsecurity must be true");
    }
}

/// Upgrade path: existing free/pro/enterprise entitlements survive the migration.
#[sqlx::test(migrations = false)]
async fn upgrade_from_previous_migrations_preserves_entitlements(pool: PgPool) {
    // Apply all migrations up to and including 20261214210000 (previous last).
    let all = sqlx::migrate!("./migrations");
    let prev: Vec<_> = all
        .migrations
        .iter()
        .filter(|&m| m.version <= 20261214210000)
        .cloned()
        .collect();
    let prev_migrator = sqlx::migrate::Migrator {
        migrations: std::borrow::Cow::Owned(prev),
        ignore_missing: false,
        locking: true,
        no_tx: false,
    };
    prev_migrator
        .run(&pool)
        .await
        .expect("apply previous migrations");

    // Seed free, pro, and enterprise entitlements.
    let org_free = seed_org(&pool).await;
    let org_pro = seed_org(&pool).await;
    let org_ent = seed_org(&pool).await;

    for (org, plan) in [
        (org_free, "free"),
        (org_pro, "pro"),
        (org_ent, "enterprise"),
    ] {
        sqlx::query(
            "INSERT INTO org_entitlements (org_id, plan, seat_count, synced_at) \
             VALUES ($1, $2, 5, now())",
        )
        .bind(org)
        .bind(plan)
        .execute(&pool)
        .await
        .expect("seed entitlement");
    }

    // Apply the new migration.
    let new_sql = include_str!("../migrations/20261227120000_run_credit_ledger.sql");
    pool.execute(sqlx::raw_sql(new_sql))
        .await
        .expect("apply new migration");

    // Verify entitlements preserved and new columns are NULL.
    for (org, expected_plan) in [
        (org_free, "free"),
        (org_pro, "pro"),
        (org_ent, "enterprise"),
    ] {
        let row = sqlx::query(
            "SELECT plan, current_period_end, trial_end, auto_topup_sku \
             FROM org_entitlements WHERE org_id = $1",
        )
        .bind(org)
        .fetch_one(&pool)
        .await
        .expect("read entitlement after upgrade");

        let plan: String = row.try_get(0).unwrap();
        let period_end: Option<chrono::DateTime<chrono::Utc>> = row.try_get(1).unwrap();
        let trial_end: Option<chrono::DateTime<chrono::Utc>> = row.try_get(2).unwrap();
        let topup_sku: Option<String> = row.try_get(3).unwrap();

        assert_eq!(
            plan, expected_plan,
            "plan must be preserved for {expected_plan}"
        );
        assert!(
            period_end.is_none(),
            "current_period_end must be NULL after upgrade"
        );
        assert!(trial_end.is_none(), "trial_end must be NULL after upgrade");
        assert!(
            topup_sku.is_none(),
            "auto_topup_sku must be NULL after upgrade"
        );
    }
}

/// Cascade delete removes balance and ledger rows when the org is deleted.
#[sqlx::test(migrations = "./migrations")]
async fn cascade_delete_on_organization_delete(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    // Create a balance and a ledger row via grant.
    storage
        .credits()
        .grant_monthly_credits(org_id, 100, chrono::Utc::now(), None)
        .await
        .expect("grant monthly");

    // Confirm rows exist.
    let balance = balance_row(&pool, org_id).await;
    assert!(balance.is_some());
    assert_eq!(ledger_rows(&pool, org_id).await.len(), 1);

    // Delete the organization.
    sqlx::query("DELETE FROM organizations WHERE id = $1")
        .bind(org_id)
        .execute(&pool)
        .await
        .expect("delete org");

    // All derived rows must be gone.
    assert!(balance_row(&pool, org_id).await.is_none());
    assert_eq!(ledger_rows(&pool, org_id).await.len(), 0);
}

// ---------------------------------------------------------------------------
// AC3 — Grants
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn grant_monthly_credits_sets_balance_and_writes_ledger(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;
    let reset_at = chrono::Utc::now();

    storage
        .credits()
        .grant_monthly_credits(org_id, 500, reset_at, Some("ref-m1"))
        .await
        .expect("first grant");

    let bal = balance_row(&pool, org_id).await.expect("balance row");
    assert_eq!(bal.0, 500, "monthly_remaining_qcr = 500");
    assert_eq!(bal.1, 0, "topup_remaining_qcr unchanged = 0");

    let rows = ledger_rows(&pool, org_id).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, "monthly");
    assert_eq!(rows[0].1, 500, "delta = new - 0 = 500");
    assert_eq!(rows[0].2, "monthly_grant");

    // Second grant: delta is new - old.
    storage
        .credits()
        .grant_monthly_credits(org_id, 200, reset_at, None)
        .await
        .expect("second grant");

    let bal2 = balance_row(&pool, org_id).await.unwrap();
    assert_eq!(bal2.0, 200);
    let rows2 = ledger_rows(&pool, org_id).await;
    assert_eq!(rows2.len(), 2);
    assert_eq!(rows2[1].1, -300, "delta = 200 - 500 = -300");
}

#[sqlx::test(migrations = "./migrations")]
async fn grant_monthly_zero_delta_still_writes_ledger_row(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;
    let reset_at = chrono::Utc::now();

    storage
        .credits()
        .grant_monthly_credits(org_id, 100, reset_at, None)
        .await
        .expect("first grant");
    // Same amount again → delta = 0 but row must still be written.
    storage
        .credits()
        .grant_monthly_credits(org_id, 100, reset_at, None)
        .await
        .expect("second grant same amount");

    let rows = ledger_rows(&pool, org_id).await;
    assert_eq!(rows.len(), 2, "two ledger rows even when delta is zero");
    assert_eq!(rows[1].1, 0, "delta = 0");
}

#[sqlx::test(migrations = "./migrations")]
async fn grant_monthly_preserves_topup(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    storage
        .credits()
        .grant_topup_credits(org_id, TopupPack::Boost750, None)
        .await
        .expect("topup first");
    storage
        .credits()
        .grant_monthly_credits(org_id, 400, chrono::Utc::now(), None)
        .await
        .expect("monthly grant after topup");

    let bal = balance_row(&pool, org_id).await.unwrap();
    assert_eq!(bal.0, 400, "monthly = new amount");
    assert_eq!(bal.1, 3_000, "topup preserved = Boost750 credits");
}

#[sqlx::test(migrations = "./migrations")]
async fn grant_topup_increases_topup_and_preserves_monthly(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    // Start with a monthly balance.
    storage
        .credits()
        .grant_monthly_credits(org_id, 200, chrono::Utc::now(), None)
        .await
        .expect("monthly grant");

    for pack in [
        TopupPack::Boost750,
        TopupPack::Growth2400,
        TopupPack::Agency6800,
    ] {
        storage
            .credits()
            .grant_topup_credits(org_id, pack, None)
            .await
            .expect("topup grant");
    }

    let bal = balance_row(&pool, org_id).await.unwrap();
    assert_eq!(bal.0, 200, "monthly unchanged");
    assert_eq!(
        bal.1,
        3_000 + 9_600 + 27_200,
        "topup = sum of all three packs"
    );

    // All three topup ledger rows present with 90-day expiry.
    let topup_rows: Vec<(String, chrono::DateTime<chrono::Utc>)> = sqlx::query_as(
        "SELECT reason, expires_at FROM credit_ledger \
         WHERE org_id = $1 AND bucket = 'topup' ORDER BY created_at",
    )
    .bind(org_id)
    .fetch_all(&pool)
    .await
    .expect("read topup ledger");
    assert_eq!(topup_rows.len(), 3);
    for (_, expires_at) in &topup_rows {
        let days = (*expires_at - chrono::Utc::now()).num_days();
        assert!(
            (89..=90).contains(&days),
            "expiry must be ~90 days; got {days}"
        );
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn grant_topup_creates_balance_row_if_missing(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    // No balance row yet.
    assert!(balance_row(&pool, org_id).await.is_none());

    storage
        .credits()
        .grant_topup_credits(org_id, TopupPack::Growth2400, None)
        .await
        .expect("topup for org without balance row");

    let bal = balance_row(&pool, org_id).await.unwrap();
    assert_eq!(bal.0, 0, "monthly starts at 0");
    assert_eq!(bal.1, 9_600, "topup = Growth2400 credits");
}

// ---------------------------------------------------------------------------
// AC4 — Debit order and insufficient credits
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn debit_drains_monthly_first_then_topup(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    storage
        .credits()
        .grant_monthly_credits(org_id, 6, chrono::Utc::now(), None)
        .await
        .unwrap();
    // Add topup directly (bypassing repo for setup speed).
    sqlx::query("UPDATE org_credit_balances SET topup_remaining_qcr = 20 WHERE org_id = $1")
        .bind(org_id)
        .execute(&pool)
        .await
        .unwrap();
    // Clear ledger from setup.
    sqlx::query("DELETE FROM credit_ledger WHERE org_id = $1")
        .bind(org_id)
        .execute(&pool)
        .await
        .unwrap();

    // First debit: 4 qcr — entirely from monthly.
    let r1 = storage
        .credits()
        .debit_credits_atomic(org_id, 4, None, None)
        .await
        .expect("first debit");
    assert_eq!(r1.monthly_qcr, 4);
    assert_eq!(r1.topup_qcr, 0);
    assert_eq!(r1.cost_qcr, 4);
    let bal = balance_row(&pool, org_id).await.unwrap();
    assert_eq!(bal.0, 2, "monthly = 2");
    assert_eq!(bal.1, 20, "topup unchanged");
    let rows = ledger_rows(&pool, org_id).await;
    assert_eq!(rows.len(), 1, "one ledger row (monthly only)");
    assert_eq!(rows[0], ("monthly".into(), -4, "debit".into()));

    // Second debit: 8 qcr — 2 from monthly, 6 from topup.
    let r2 = storage
        .credits()
        .debit_credits_atomic(org_id, 8, None, None)
        .await
        .expect("second debit");
    assert_eq!(r2.monthly_qcr, 2);
    assert_eq!(r2.topup_qcr, 6);
    assert_eq!(r2.cost_qcr, 8);
    let bal2 = balance_row(&pool, org_id).await.unwrap();
    assert_eq!(bal2.0, 0);
    assert_eq!(bal2.1, 14);
    let rows2 = ledger_rows(&pool, org_id).await;
    assert_eq!(rows2.len(), 3, "3 total ledger rows");
    // The two new rows are monthly -2 and topup -6.
    assert!(rows2
        .iter()
        .any(|(b, d, r)| b == "monthly" && *d == -2 && r == "debit"));
    assert!(rows2
        .iter()
        .any(|(b, d, r)| b == "topup" && *d == -6 && r == "debit"));
}

#[sqlx::test(migrations = "./migrations")]
async fn debit_zero_is_noop_even_without_balance_row(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    // No balance row.
    let r = storage
        .credits()
        .debit_credits_atomic(org_id, 0, None, None)
        .await
        .expect("zero debit");
    assert_eq!(r.cost_qcr, 0);
    assert!(r.ledger_ids.is_empty());
    assert!(balance_row(&pool, org_id).await.is_none(), "no row created");
}

#[sqlx::test(migrations = "./migrations")]
async fn debit_insufficient_returns_error_without_mutation(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    storage
        .credits()
        .grant_monthly_credits(org_id, 10, chrono::Utc::now(), None)
        .await
        .unwrap();
    // Clear setup ledger.
    sqlx::query("DELETE FROM credit_ledger WHERE org_id = $1")
        .bind(org_id)
        .execute(&pool)
        .await
        .unwrap();

    let err = storage
        .credits()
        .debit_credits_atomic(org_id, 11, None, None)
        .await
        .expect_err("should fail");

    match err {
        CreditError::InsufficientCredits {
            required_qcr,
            available_qcr,
        } => {
            assert_eq!(required_qcr, 11);
            assert_eq!(available_qcr, 10);
        }
        other => panic!("expected InsufficientCredits, got {other:?}"),
    }

    // Balance unchanged.
    let bal = balance_row(&pool, org_id).await.unwrap();
    assert_eq!(bal.0, 10);
    // No ledger rows from the failed debit.
    assert_eq!(ledger_rows(&pool, org_id).await.len(), 0);
}

#[sqlx::test(migrations = "./migrations")]
async fn debit_insufficient_with_no_balance_row(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    let err = storage
        .credits()
        .debit_credits_atomic(org_id, 1, None, None)
        .await
        .expect_err("should fail");
    match err {
        CreditError::InsufficientCredits {
            required_qcr,
            available_qcr,
        } => {
            assert_eq!(required_qcr, 1);
            assert_eq!(available_qcr, 0);
        }
        other => panic!("expected InsufficientCredits, got {other:?}"),
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn debit_exact_full_balance_succeeds_and_zeroes_buckets(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    storage
        .credits()
        .grant_monthly_credits(org_id, 5, chrono::Utc::now(), None)
        .await
        .unwrap();
    storage
        .credits()
        .grant_topup_credits(org_id, TopupPack::Boost750, None)
        .await
        .unwrap();
    // 5 monthly + 3000 topup = 3005 total.

    let r = storage
        .credits()
        .debit_credits_atomic(org_id, 3005, None, None)
        .await
        .expect("full debit must succeed");
    assert_eq!(r.monthly_qcr, 5);
    assert_eq!(r.topup_qcr, 3000);

    let bal = balance_row(&pool, org_id).await.unwrap();
    assert_eq!(bal.0, 0, "monthly = 0");
    assert_eq!(bal.1, 0, "topup = 0");
}

#[sqlx::test(migrations = "./migrations")]
async fn debit_negative_amount_rejected(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    let err = storage
        .credits()
        .debit_credits_atomic(org_id, -1, None, None)
        .await
        .expect_err("negative debit must be rejected");
    assert!(
        matches!(err, CreditError::InvalidAmount),
        "expected InvalidAmount, got {err:?}"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn debit_duplicate_caller_ref_id_rejected(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    storage
        .credits()
        .grant_monthly_credits(org_id, 100, chrono::Utc::now(), None)
        .await
        .unwrap();

    let ref_id = "run-idempotency-key";
    storage
        .credits()
        .debit_credits_atomic(org_id, 4, Some(ref_id), None)
        .await
        .expect("first debit");

    let err = storage
        .credits()
        .debit_credits_atomic(org_id, 4, Some(ref_id), None)
        .await
        .expect_err("duplicate ref_id must be rejected");
    assert!(
        matches!(err, CreditError::DuplicateDebitRefId(_)),
        "expected DuplicateDebitRefId, got {err:?}"
    );
    // Balance only debited once.
    let bal = balance_row(&pool, org_id).await.unwrap();
    assert_eq!(bal.0, 96, "only one debit applied");
}

/// A non-zero debit with an explicitly empty ref_id must be rejected before any
/// mutation, since such a debit can never be refunded.
#[sqlx::test(migrations = "./migrations")]
async fn debit_empty_ref_id_rejected_for_nonzero_cost(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    storage
        .credits()
        .grant_monthly_credits(org_id, 100, chrono::Utc::now(), None)
        .await
        .unwrap();

    let err = storage
        .credits()
        .debit_credits_atomic(org_id, 4, Some(""), None)
        .await
        .expect_err("empty ref_id must be rejected for non-zero debit");
    assert!(
        matches!(err, CreditError::EmptyRefId),
        "expected EmptyRefId, got {err:?}"
    );

    // Balance must be unchanged (no mutation occurred).
    let bal = balance_row(&pool, org_id).await.unwrap();
    assert_eq!(bal.0, 100, "balance unchanged after rejected debit");
    // No debit ledger rows must have been written.
    let debit_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM credit_ledger WHERE org_id = $1 AND reason = 'debit'",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(debit_count, 0, "no debit ledger rows from rejected debit");
}

// ---------------------------------------------------------------------------
// AC5 — Concurrent debits
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn concurrent_debits_serialize_correctly(pool: PgPool) {
    // Create a larger pool against the same test database to avoid deadlock.
    let large_pool = sqlx::pool::PoolOptions::<sqlx::Postgres>::new()
        .max_connections(16)
        .connect_with((*pool.connect_options()).clone())
        .await
        .expect("create large pool");

    let storage = Arc::new(Storage::from_pool(large_pool));
    let org_id = seed_org(&pool).await;

    // Seed consistent balance + ledger rows: monthly=12, topup=10 (22 total).
    seed_credits(&pool, org_id, 12, 10).await;

    const TASKS: usize = 16;
    const COST: i32 = 4;
    let barrier = Arc::new(Barrier::new(TASKS));

    let mut handles = Vec::new();
    for _ in 0..TASKS {
        let s = Arc::clone(&storage);
        let b = Arc::clone(&barrier);
        let handle = tokio::spawn(async move {
            b.wait().await;
            s.credits()
                .debit_credits_atomic(org_id, COST, None, None)
                .await
        });
        handles.push(handle);
    }

    let mut succeeded = 0usize;
    let mut insufficient = 0usize;
    for h in handles {
        match h.await.expect("task did not panic") {
            Ok(_) => succeeded += 1,
            Err(CreditError::InsufficientCredits { .. }) => insufficient += 1,
            Err(e) => panic!("unexpected error: {e:?}"),
        }
    }

    // 22 qcr / 4 qcr per debit = 5 full debits (5 * 4 = 20), leaving 2 qcr.
    assert_eq!(succeeded, 5, "exactly 5 debits must succeed");
    assert_eq!(
        insufficient, 11,
        "exactly 11 must return InsufficientCredits"
    );

    let bal = balance_row(&pool, org_id).await.unwrap();
    assert_eq!(bal.0, 0, "monthly bucket must be 0");
    assert_eq!(bal.1, 2, "topup bucket must be 2");
    assert!(bal.0 >= 0 && bal.1 >= 0, "no bucket below zero");

    // Per-bucket reconciliation: balance must equal sum of its ledger rows.
    let (monthly_sum, topup_sum): (i64, i64) = sqlx::query_as(
        "SELECT \
            COALESCE(SUM(delta_qcr) FILTER (WHERE bucket = 'monthly'), 0)::bigint, \
            COALESCE(SUM(delta_qcr) FILTER (WHERE bucket = 'topup'),   0)::bigint \
         FROM credit_ledger WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        monthly_sum,
        i64::from(bal.0),
        "monthly ledger sum == monthly balance"
    );
    assert_eq!(
        topup_sum,
        i64::from(bal.1),
        "topup ledger sum == topup balance"
    );

    // Total debit sum across both buckets = -20.
    let (debit_sum,): (i64,) = sqlx::query_as(
        "SELECT COALESCE(SUM(delta_qcr), 0)::bigint FROM credit_ledger \
         WHERE org_id = $1 AND reason = 'debit'",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(debit_sum, -20, "ledger debit sum must be -20 qcr");
}

/// Concurrent first grants for the same organization must not duplicate rows.
#[sqlx::test(migrations = "./migrations")]
async fn concurrent_first_grants_serialize(pool: PgPool) {
    let large_pool = sqlx::pool::PoolOptions::<sqlx::Postgres>::new()
        .max_connections(8)
        .connect_with((*pool.connect_options()).clone())
        .await
        .expect("create large pool");

    let storage = Arc::new(Storage::from_pool(large_pool));
    let org_id = seed_org(&pool).await;

    const TASKS: usize = 8;
    let barrier = Arc::new(Barrier::new(TASKS));
    let mut handles = Vec::new();
    for _ in 0..TASKS {
        let s = Arc::clone(&storage);
        let b = Arc::clone(&barrier);
        let handle = tokio::spawn(async move {
            b.wait().await;
            s.credits()
                .grant_monthly_credits(org_id, 100, chrono::Utc::now(), None)
                .await
        });
        handles.push(handle);
    }
    for h in handles {
        h.await.expect("task panicked").expect("grant failed");
    }

    // Exactly one balance row.
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM org_credit_balances WHERE org_id = $1")
            .bind(org_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count, 1, "exactly one balance row");

    // Per-bucket reconciliation.
    let bal = balance_row(&pool, org_id).await.unwrap();
    let (monthly_sum,): (i64,) = sqlx::query_as(
        "SELECT COALESCE(SUM(delta_qcr), 0)::bigint \
         FROM credit_ledger WHERE org_id = $1 AND bucket = 'monthly'",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        monthly_sum,
        i64::from(bal.0),
        "monthly ledger sum must equal balance after concurrent first grants"
    );
}

// ---------------------------------------------------------------------------
// AC6 — Refunds
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn refund_restores_buckets_and_appends_ledger_rows(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    storage
        .credits()
        .grant_monthly_credits(org_id, 6, chrono::Utc::now(), None)
        .await
        .unwrap();
    // Set topup to 20 directly.
    sqlx::query("UPDATE org_credit_balances SET topup_remaining_qcr = 20 WHERE org_id = $1")
        .bind(org_id)
        .execute(&pool)
        .await
        .unwrap();

    // Debit 8 qcr: 6 from monthly, 2 from topup.
    let receipt = storage
        .credits()
        .debit_credits_atomic(org_id, 8, None, None)
        .await
        .expect("debit");
    assert_eq!(receipt.monthly_qcr, 6);
    assert_eq!(receipt.topup_qcr, 2);

    // Refund via receipt.
    storage
        .credits()
        .refund_credits_atomic(org_id, RefundTarget::from(&receipt))
        .await
        .expect("refund");

    let bal = balance_row(&pool, org_id).await.unwrap();
    assert_eq!(bal.0, 6, "monthly restored");
    assert_eq!(bal.1, 20, "topup restored");

    let rows = ledger_rows(&pool, org_id).await;
    let refund_rows: Vec<_> = rows
        .iter()
        .filter(|(_, _, r)| r == "provider_error_refund")
        .collect();
    assert_eq!(refund_rows.len(), 2, "two compensating ledger rows");
    assert!(refund_rows
        .iter()
        .any(|(b, d, _)| b == "monthly" && *d == 6));
    assert!(refund_rows.iter().any(|(b, d, _)| b == "topup" && *d == 2));
}

#[sqlx::test(migrations = "./migrations")]
async fn refund_via_explicit_params_matches_receipt_form(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    storage
        .credits()
        .grant_monthly_credits(org_id, 100, chrono::Utc::now(), None)
        .await
        .unwrap();

    let ref_id = "explicit-refund-ref";
    storage
        .credits()
        .debit_credits_atomic(org_id, 4, Some(ref_id), None)
        .await
        .expect("debit");

    // Use explicit RefundTarget instead of from(&receipt).
    storage
        .credits()
        .refund_credits_atomic(
            org_id,
            RefundTarget {
                org_id,
                monthly_qcr: 4,
                topup_qcr: 0,
                ref_id: ref_id.to_string(),
            },
        )
        .await
        .expect("explicit refund");

    let bal = balance_row(&pool, org_id).await.unwrap();
    assert_eq!(bal.0, 100, "monthly fully restored");
}

#[sqlx::test(migrations = "./migrations")]
async fn refund_duplicate_returns_conflict_error(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    storage
        .credits()
        .grant_monthly_credits(org_id, 100, chrono::Utc::now(), None)
        .await
        .unwrap();

    let receipt = storage
        .credits()
        .debit_credits_atomic(org_id, 4, None, None)
        .await
        .expect("debit");

    storage
        .credits()
        .refund_credits_atomic(org_id, RefundTarget::from(&receipt))
        .await
        .expect("first refund");

    let err = storage
        .credits()
        .refund_credits_atomic(org_id, RefundTarget::from(&receipt))
        .await
        .expect_err("second refund must fail");
    assert!(
        matches!(err, CreditError::RefundConflict(_)),
        "expected RefundConflict, got {err:?}"
    );

    // Balance unchanged from first refund.
    let bal = balance_row(&pool, org_id).await.unwrap();
    assert_eq!(bal.0, 100, "balance not double-credited");
}

#[sqlx::test(migrations = "./migrations")]
async fn refund_mismatched_split_rejected(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    storage
        .credits()
        .grant_monthly_credits(org_id, 100, chrono::Utc::now(), None)
        .await
        .unwrap();

    let receipt = storage
        .credits()
        .debit_credits_atomic(org_id, 4, None, None)
        .await
        .expect("debit");
    let ref_id = receipt.ref_id.clone().unwrap();

    let err = storage
        .credits()
        .refund_credits_atomic(
            org_id,
            RefundTarget {
                org_id,
                monthly_qcr: 3, // wrong — should be 4
                topup_qcr: 0,
                ref_id,
            },
        )
        .await
        .expect_err("mismatched split must fail");
    assert!(
        matches!(err, CreditError::MismatchedSplit),
        "expected MismatchedSplit, got {err:?}"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn refund_cross_org_rejected(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_a = seed_org(&pool).await;
    let org_b = seed_org(&pool).await;

    storage
        .credits()
        .grant_monthly_credits(org_a, 100, chrono::Utc::now(), None)
        .await
        .unwrap();

    let receipt = storage
        .credits()
        .debit_credits_atomic(org_a, 4, None, None)
        .await
        .expect("debit org A");

    // Try to refund A's debit as if it were B's.
    let err = storage
        .credits()
        .refund_credits_atomic(
            org_b,
            RefundTarget {
                org_id: org_a, // org_id in target != org_b in first param
                monthly_qcr: receipt.monthly_qcr,
                topup_qcr: receipt.topup_qcr,
                ref_id: receipt.ref_id.clone().unwrap(),
            },
        )
        .await
        .expect_err("cross-org refund must fail");
    assert!(
        matches!(err, CreditError::CrossOrgRefund),
        "expected CrossOrgRefund, got {err:?}"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn refund_zero_receipt_is_noop(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    // A zero refund should not error.
    storage
        .credits()
        .refund_credits_atomic(
            org_id,
            RefundTarget {
                org_id,
                monthly_qcr: 0,
                topup_qcr: 0,
                ref_id: String::new(),
            },
        )
        .await
        .expect("zero refund is a no-op");
}

// ---------------------------------------------------------------------------
// AC7 — Stripe event idempotency
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn record_stripe_event_first_insert_returns_true(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let event_id = format!("evt_{}", Uuid::new_v4().simple());

    let inserted = storage
        .credits()
        .record_stripe_event_once(&event_id, "invoice.paid")
        .await
        .expect("first insert");
    assert!(inserted, "first insert must return true");
}

#[sqlx::test(migrations = "./migrations")]
async fn record_stripe_event_duplicate_returns_false(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let event_id = format!("evt_{}", Uuid::new_v4().simple());

    storage
        .credits()
        .record_stripe_event_once(&event_id, "invoice.paid")
        .await
        .unwrap();

    for _ in 0..3 {
        let dup = storage
            .credits()
            .record_stripe_event_once(&event_id, "invoice.paid")
            .await
            .expect("duplicate replay");
        assert!(!dup, "duplicate must return false");
    }

    // Exactly one row in the table.
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM stripe_events WHERE event_id = $1")
        .bind(&event_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn record_stripe_event_concurrent_inserts_exactly_one_true(pool: PgPool) {
    let large_pool = sqlx::pool::PoolOptions::<sqlx::Postgres>::new()
        .max_connections(8)
        .connect_with((*pool.connect_options()).clone())
        .await
        .expect("large pool");
    let storage = Arc::new(Storage::from_pool(large_pool));
    let event_id = Arc::new(format!("evt_{}", Uuid::new_v4().simple()));

    const TASKS: usize = 8;
    let barrier = Arc::new(Barrier::new(TASKS));
    let mut handles = Vec::new();
    for _ in 0..TASKS {
        let s = Arc::clone(&storage);
        let b = Arc::clone(&barrier);
        let eid = Arc::clone(&event_id);
        handles.push(tokio::spawn(async move {
            b.wait().await;
            s.credits()
                .record_stripe_event_once(&eid, "invoice.paid")
                .await
        }));
    }

    let mut trues = 0usize;
    for h in handles {
        if h.await.unwrap().unwrap() {
            trues += 1;
        }
    }
    assert_eq!(trues, 1, "exactly one concurrent insert must return true");
}

// ---------------------------------------------------------------------------
// AC7 — RLS isolation for org_credit_balances and credit_ledger
// ---------------------------------------------------------------------------

async fn ensure_credits_roles(pool: &PgPool) {
    for role in [CREDITS_APP_ROLE, CREDITS_OWNER_ROLE] {
        pool.execute(
            format!(
                "DO $$ BEGIN \
                    CREATE ROLE {role} NOLOGIN NOSUPERUSER NOBYPASSRLS; \
                 EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; \
                 END $$"
            )
            .as_str(),
        )
        .await
        .expect("create credits role");
        // The EXECUTE grant mirrors the provisioning step in
        // docs/runbooks/workos-legacy-auth-migration.md section 1.1 for a
        // runtime role created after the migrations.
        pool.execute(
            format!(
                "GRANT USAGE ON SCHEMA public TO {role}; \
                 GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {role}; \
                 GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO {role}; \
                 GRANT EXECUTE ON FUNCTION resolve_org_by_stripe_customer(TEXT) TO {role}"
            )
            .as_str(),
        )
        .await
        .expect("grant credits role privileges");
    }
}

async fn credits_conn_as(pool: &PgPool, role: &str) -> PgConnection {
    let mut conn = PgConnection::connect_with(&*pool.connect_options())
        .await
        .expect("credits dedicated connection");
    conn.execute(format!("SET ROLE {role}").as_str())
        .await
        .expect("set role");
    let (is_super, bypassrls): (bool, bool) =
        sqlx::query_as("SELECT rolsuper, rolbypassrls FROM pg_roles WHERE rolname = current_user")
            .fetch_one(&mut conn)
            .await
            .expect("check role attributes");
    assert!(!is_super, "{role} must not be superuser");
    assert!(!bypassrls, "{role} must not have BYPASSRLS");
    conn
}

async fn credits_visible_orgs(
    conn: &mut PgConnection,
    org: Option<Uuid>,
    table: &str,
) -> Vec<Uuid> {
    let mut tx = conn.begin().await.expect("begin");
    if let Some(o) = org {
        sqlx::query("SELECT set_config('app.org', $1, true)")
            .bind(o.to_string())
            .execute(&mut *tx)
            .await
            .expect("set app.org");
    }
    let rows: Vec<Uuid> = sqlx::query_scalar(&format!("SELECT org_id FROM {table} ORDER BY 1"))
        .fetch_all(&mut *tx)
        .await
        .expect("select visible");
    tx.commit().await.expect("commit");
    rows
}

async fn credits_exec_in_org(
    conn: &mut PgConnection,
    org: Option<Uuid>,
    sql: &str,
) -> Result<u64, sqlx::Error> {
    let mut tx = conn.begin().await.expect("begin");
    if let Some(o) = org {
        sqlx::query("SELECT set_config('app.org', $1, true)")
            .bind(o.to_string())
            .execute(&mut *tx)
            .await
            .expect("set app.org");
    }
    match tx.execute(sql).await {
        Ok(r) => {
            tx.commit().await.expect("commit");
            Ok(r.rows_affected())
        }
        Err(e) => {
            tx.rollback().await.expect("rollback");
            Err(e)
        }
    }
}

// ---------------------------------------------------------------------------
// get_balance
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn get_balance_returns_none_when_no_row(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;
    assert!(storage
        .credits()
        .get_balance(org_id)
        .await
        .expect("get")
        .is_none());
}

#[sqlx::test(migrations = "./migrations")]
async fn get_balance_returns_correct_values(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    storage
        .credits()
        .grant_monthly_credits(org_id, 500, chrono::Utc::now(), None)
        .await
        .unwrap();
    storage
        .credits()
        .grant_topup_credits(org_id, TopupPack::Boost750, None)
        .await
        .unwrap();

    let bal = storage
        .credits()
        .get_balance(org_id)
        .await
        .expect("get")
        .expect("row");
    assert_eq!(bal.monthly_remaining_qcr, 500);
    assert_eq!(bal.topup_remaining_qcr, 3_000);
}

// ---------------------------------------------------------------------------
// Ledger reconciliation
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn ledger_sum_equals_balance(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    storage
        .credits()
        .grant_monthly_credits(org_id, 100, chrono::Utc::now(), None)
        .await
        .unwrap();
    storage
        .credits()
        .grant_topup_credits(org_id, TopupPack::Boost750, None)
        .await
        .unwrap();
    let r = storage
        .credits()
        .debit_credits_atomic(org_id, 10, None, None)
        .await
        .unwrap();
    storage
        .credits()
        .refund_credits_atomic(org_id, RefundTarget::from(&r))
        .await
        .unwrap();

    let bal = balance_row(&pool, org_id).await.unwrap();

    let (monthly_sum, topup_sum): (i64, i64) = sqlx::query_as(
        "SELECT \
            COALESCE(SUM(delta_qcr) FILTER (WHERE bucket = 'monthly'), 0)::bigint, \
            COALESCE(SUM(delta_qcr) FILTER (WHERE bucket = 'topup'),   0)::bigint \
         FROM credit_ledger WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .unwrap();

    assert_eq!(
        monthly_sum,
        i64::from(bal.0),
        "monthly ledger sum == monthly balance"
    );
    assert_eq!(
        topup_sum,
        i64::from(bal.1),
        "topup ledger sum == topup balance"
    );
}

// ---------------------------------------------------------------------------
// AC2 — Migration (extended: indexes, all five plans, error codes, upgrade)
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn migration_creates_indexes(pool: PgPool) {
    let indexes: Vec<String> = sqlx::query_scalar(
        "SELECT indexname::text FROM pg_indexes \
         WHERE schemaname = 'public' AND tablename = 'credit_ledger' \
         ORDER BY indexname",
    )
    .fetch_all(&pool)
    .await
    .expect("list indexes");
    for expected in [
        "credit_ledger_org_created_idx",
        "credit_ledger_topup_expiry_idx",
        "credit_ledger_org_ref_idx",
    ] {
        assert!(
            indexes.iter().any(|i| i == expected),
            "missing index: {expected}"
        );
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn migration_org_entitlements_accepts_all_five_plans(pool: PgPool) {
    let org_id = seed_org(&pool).await;
    for plan in ["free", "starter", "pro", "agency", "enterprise"] {
        sqlx::query(
            "INSERT INTO org_entitlements (org_id, plan, seat_count, synced_at) \
             VALUES ($1, $2, 1, now()) \
             ON CONFLICT (org_id) DO UPDATE SET plan = EXCLUDED.plan",
        )
        .bind(org_id)
        .bind(plan)
        .execute(&pool)
        .await
        .unwrap_or_else(|e| panic!("plan '{plan}' must be accepted: {e}"));
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn migration_plan_check_violation_has_correct_sqlstate(pool: PgPool) {
    let org_id = seed_org(&pool).await;
    let err = sqlx::query(
        "INSERT INTO org_entitlements (org_id, plan, seat_count, synced_at) \
         VALUES ($1, 'diamond', 1, now())",
    )
    .bind(org_id)
    .execute(&pool)
    .await
    .expect_err("unknown plan must be rejected");
    assert!(
        is_check_violation(&err),
        "expected CHECK violation (23514), got: {err:?}"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn migration_negative_balance_check_violation_has_correct_sqlstate(pool: PgPool) {
    let org_id = seed_org(&pool).await;
    let err = sqlx::query(
        "INSERT INTO org_credit_balances \
         (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at, updated_at) \
         VALUES ($1, -5, 0, now(), now())",
    )
    .bind(org_id)
    .execute(&pool)
    .await
    .expect_err("negative monthly must be rejected");
    assert!(
        is_check_violation(&err),
        "expected CHECK violation (23514), got: {err:?}"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn migration_new_nullable_columns_exist_with_correct_types(pool: PgPool) {
    let cols: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT column_name::text, data_type::text, is_nullable::text \
         FROM information_schema.columns \
         WHERE table_schema = 'public' AND table_name = 'org_entitlements' \
         AND column_name IN ('current_period_end', 'trial_end', 'auto_topup_sku') \
         ORDER BY column_name",
    )
    .fetch_all(&pool)
    .await
    .expect("list new columns");
    assert_eq!(cols.len(), 3, "three new columns must exist");
    for (name, dtype, nullable) in &cols {
        assert_eq!(nullable, "YES", "column {name} must be nullable");
        match name.as_str() {
            "current_period_end" | "trial_end" => assert!(
                dtype.contains("timestamp"),
                "{name} must be a timestamp type, got {dtype}"
            ),
            "auto_topup_sku" => assert!(
                dtype.contains("text") || dtype.contains("character"),
                "{name} must be a text type, got {dtype}"
            ),
            _ => {}
        }
    }
}

/// Upgrade test: apply full migrator after seeding dev notes, verify data,
/// and verify OrgEntitlementsRepo::upsert/get preserve the new columns.
#[sqlx::test(migrations = false)]
async fn upgrade_full_migrator_preserves_data_and_new_columns(pool: PgPool) {
    // Apply all migrations.
    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .expect("full migration run");

    // Seed an org with an entitlement.
    let org_id = seed_org(&pool).await;
    sqlx::query(
        "INSERT INTO org_entitlements (org_id, plan, seat_count, synced_at) \
         VALUES ($1, 'pro', 3, now())",
    )
    .bind(org_id)
    .execute(&pool)
    .await
    .expect("seed entitlement after full migration");

    // Verify new columns are NULL.
    let (period_end, trial_end, topup_sku): (
        Option<chrono::DateTime<chrono::Utc>>,
        Option<chrono::DateTime<chrono::Utc>>,
        Option<String>,
    ) = sqlx::query_as(
        "SELECT current_period_end, trial_end, auto_topup_sku \
         FROM org_entitlements WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("read entitlement new cols");
    assert!(period_end.is_none());
    assert!(trial_end.is_none());
    assert!(topup_sku.is_none());

    // OrgEntitlementsRepo::upsert must not clear the new columns.
    let storage = Storage::from_pool(pool.clone());
    storage
        .org_entitlements()
        .upsert(org_id, "agency", 5, None, None)
        .await
        .expect("upsert after migration");

    let (after_period_end, after_trial_end, after_topup_sku): (
        Option<chrono::DateTime<chrono::Utc>>,
        Option<chrono::DateTime<chrono::Utc>>,
        Option<String>,
    ) = sqlx::query_as(
        "SELECT current_period_end, trial_end, auto_topup_sku \
         FROM org_entitlements WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("read after upsert");
    assert!(after_period_end.is_none(), "upsert must not set period_end");
    assert!(after_trial_end.is_none(), "upsert must not set trial_end");
    assert!(after_topup_sku.is_none(), "upsert must not set topup_sku");
}

// ---------------------------------------------------------------------------
// AC3 — Grants (extended: monthly_reset_at, exact 90-day expiry, overflow, negative)
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn grant_monthly_stores_and_preserves_reset_at(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;
    let reset_at = chrono::DateTime::parse_from_rfc3339("2027-02-01T00:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);

    storage
        .credits()
        .grant_monthly_credits(org_id, 100, reset_at, None)
        .await
        .expect("grant");

    let (monthly_reset_at,): (chrono::DateTime<chrono::Utc>,) =
        sqlx::query_as("SELECT monthly_reset_at FROM org_credit_balances WHERE org_id = $1")
            .bind(org_id)
            .fetch_one(&pool)
            .await
            .expect("read reset_at");
    assert_eq!(
        monthly_reset_at.timestamp(),
        reset_at.timestamp(),
        "monthly_reset_at must equal the supplied value"
    );

    // A second grant with a different reset_at must update it.
    let reset_at2 = chrono::DateTime::parse_from_rfc3339("2027-03-01T00:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    storage
        .credits()
        .grant_monthly_credits(org_id, 200, reset_at2, None)
        .await
        .expect("second grant");
    let (after_reset_at,): (chrono::DateTime<chrono::Utc>,) =
        sqlx::query_as("SELECT monthly_reset_at FROM org_credit_balances WHERE org_id = $1")
            .bind(org_id)
            .fetch_one(&pool)
            .await
            .expect("read reset_at after second grant");
    assert_eq!(after_reset_at.timestamp(), reset_at2.timestamp());
}

#[sqlx::test(migrations = "./migrations")]
async fn grant_topup_exact_90_day_expiry(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    for pack in [
        TopupPack::Boost750,
        TopupPack::Growth2400,
        TopupPack::Agency6800,
    ] {
        storage
            .credits()
            .grant_topup_credits(org_id, pack, None)
            .await
            .expect("topup grant");
    }

    // Each ledger row must have expires_at = created_at + 90 days (within 1s).
    let rows: Vec<(
        chrono::DateTime<chrono::Utc>,
        chrono::DateTime<chrono::Utc>,
        i32,
    )> = sqlx::query_as(
        "SELECT created_at, expires_at, delta_qcr \
             FROM credit_ledger \
             WHERE org_id = $1 AND bucket = 'topup' \
             ORDER BY created_at",
    )
    .bind(org_id)
    .fetch_all(&pool)
    .await
    .expect("read topup ledger rows");

    assert_eq!(rows.len(), 3, "three topup ledger rows");
    for (created_at, expires_at, delta) in &rows {
        let diff_secs = (*expires_at - *created_at).num_seconds();
        // 90 days = 7_776_000 seconds; allow ±2s for clock skew.
        assert!(
            (7_775_998..=7_776_002).contains(&diff_secs),
            "delta={delta}: expires_at - created_at must be 90 days, got {diff_secs}s"
        );
    }

    // Verify correct deltas.
    let deltas: Vec<i32> = rows.iter().map(|(_, _, d)| *d).collect();
    assert!(deltas.contains(&3_000), "Boost750 delta must be 3000");
    assert!(deltas.contains(&9_600), "Growth2400 delta must be 9600");
    assert!(deltas.contains(&27_200), "Agency6800 delta must be 27200");
}

#[sqlx::test(migrations = "./migrations")]
async fn grant_topup_overflow_returns_error(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    // Set topup balance close to i32::MAX.
    sqlx::query(
        "INSERT INTO org_credit_balances \
         (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at, updated_at) \
         VALUES ($1, 0, $2, now(), now())",
    )
    .bind(org_id)
    .bind(i32::MAX - 10)
    .execute(&pool)
    .await
    .expect("seed near-max balance");

    // Adding Boost750 (3000) would overflow.
    let err = storage
        .credits()
        .grant_topup_credits(org_id, TopupPack::Boost750, None)
        .await
        .expect_err("overflow must be rejected");
    assert!(
        matches!(err, CreditError::Overflow),
        "expected Overflow, got {err:?}"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn grant_monthly_negative_amount_rejected(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    let err = storage
        .credits()
        .grant_monthly_credits(org_id, -1, chrono::Utc::now(), None)
        .await
        .expect_err("negative grant must be rejected");
    assert!(
        matches!(err, CreditError::InvalidAmount),
        "expected InvalidAmount, got {err:?}"
    );
    // No balance row should have been created.
    assert!(balance_row(&pool, org_id).await.is_none());
}

// ---------------------------------------------------------------------------
// AC4 — Debit (extended: updated_at unchanged on failure, zero leaves unchanged)
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn debit_insufficient_credits_leaves_updated_at_unchanged(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    storage
        .credits()
        .grant_monthly_credits(org_id, 10, chrono::Utc::now(), None)
        .await
        .unwrap();

    let before = balance_row_full(&pool, org_id).await.unwrap();

    // Allow a tiny time gap so a mutation would be detectable.
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;

    let _ = storage
        .credits()
        .debit_credits_atomic(org_id, 100, None, None)
        .await
        .expect_err("must fail");

    let after = balance_row_full(&pool, org_id).await.unwrap();
    assert_eq!(
        before.3.timestamp_millis(),
        after.3.timestamp_millis(),
        "updated_at must be unchanged after failed debit"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn debit_zero_with_existing_balance_leaves_balance_unchanged(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    storage
        .credits()
        .grant_monthly_credits(org_id, 50, chrono::Utc::now(), None)
        .await
        .unwrap();

    let before = balance_row_full(&pool, org_id).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;

    let r = storage
        .credits()
        .debit_credits_atomic(org_id, 0, None, None)
        .await
        .expect("zero debit");
    assert_eq!(r.cost_qcr, 0);

    let after = balance_row_full(&pool, org_id).await.unwrap();
    assert_eq!(before.0, after.0, "monthly unchanged");
    assert_eq!(before.1, after.1, "topup unchanged");
    // Zero debit must NOT update updated_at.
    assert_eq!(
        before.3.timestamp_millis(),
        after.3.timestamp_millis(),
        "updated_at must be unchanged after zero debit"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn concurrent_mixed_first_grants_monthly_and_topup(pool: PgPool) {
    let large_pool = sqlx::pool::PoolOptions::<sqlx::Postgres>::new()
        .max_connections(8)
        .connect_with((*pool.connect_options()).clone())
        .await
        .expect("create large pool");

    let storage = Arc::new(Storage::from_pool(large_pool));
    let org_id = seed_org(&pool).await;

    const TASKS: usize = 8;
    let barrier = Arc::new(Barrier::new(TASKS));
    let mut handles = Vec::new();
    for i in 0..TASKS {
        let s = Arc::clone(&storage);
        let b = Arc::clone(&barrier);
        let handle = tokio::spawn(async move {
            b.wait().await;
            if i % 2 == 0 {
                s.credits()
                    .grant_monthly_credits(org_id, 100, chrono::Utc::now(), None)
                    .await
                    .map(|_| "monthly")
            } else {
                s.credits()
                    .grant_topup_credits(org_id, TopupPack::Boost750, None)
                    .await
                    .map(|_| "topup")
            }
        });
        handles.push(handle);
    }
    for h in handles {
        h.await.expect("task panicked").expect("grant failed");
    }

    // Exactly one balance row.
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM org_credit_balances WHERE org_id = $1")
            .bind(org_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count, 1, "exactly one balance row");

    // Per-bucket reconciliation.
    let bal = balance_row(&pool, org_id).await.unwrap();
    let (monthly_sum, topup_sum): (i64, i64) = sqlx::query_as(
        "SELECT \
            COALESCE(SUM(delta_qcr) FILTER (WHERE bucket = 'monthly'), 0)::bigint, \
            COALESCE(SUM(delta_qcr) FILTER (WHERE bucket = 'topup'),   0)::bigint \
         FROM credit_ledger WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(monthly_sum, i64::from(bal.0));
    assert_eq!(topup_sum, i64::from(bal.1));
}

// ---------------------------------------------------------------------------
// AC5 — Concurrent duplicate ref_id: only one debit must succeed
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn concurrent_duplicate_ref_id_only_one_succeeds(pool: PgPool) {
    let large_pool = sqlx::pool::PoolOptions::<sqlx::Postgres>::new()
        .max_connections(8)
        .connect_with((*pool.connect_options()).clone())
        .await
        .expect("create large pool");

    let storage = Arc::new(Storage::from_pool(large_pool));
    let org_id = seed_org(&pool).await;
    seed_credits(&pool, org_id, 100, 0).await;

    let ref_id = "dedup-ref-concurrent";
    const TASKS: usize = 8;
    let barrier = Arc::new(Barrier::new(TASKS));
    let mut handles = Vec::new();
    for _ in 0..TASKS {
        let s = Arc::clone(&storage);
        let b = Arc::clone(&barrier);
        let handle = tokio::spawn(async move {
            b.wait().await;
            s.credits()
                .debit_credits_atomic(org_id, 4, Some(ref_id), None)
                .await
        });
        handles.push(handle);
    }

    let mut ok_count = 0usize;
    let mut dup_count = 0usize;
    for h in handles {
        match h.await.expect("task did not panic") {
            Ok(_) => ok_count += 1,
            Err(CreditError::DuplicateDebitRefId(_)) => dup_count += 1,
            Err(e) => panic!("unexpected error: {e:?}"),
        }
    }
    assert_eq!(
        ok_count, 1,
        "exactly one concurrent debit with same ref_id must succeed"
    );
    assert_eq!(dup_count, TASKS - 1);

    // Balance debited exactly once.
    let bal = balance_row(&pool, org_id).await.unwrap();
    assert_eq!(bal.0, 96, "balance debited exactly once");
}

// ---------------------------------------------------------------------------
// AC6 — Refunds (extended: concurrent, engine_tier, failed=no-op, after reset)
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn refund_ledger_has_correct_ref_id_and_engine_tier(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    storage
        .credits()
        .grant_monthly_credits(org_id, 100, chrono::Utc::now(), None)
        .await
        .unwrap();

    let ref_id = "tier-refund-ref";
    let receipt = storage
        .credits()
        .debit_credits_atomic(org_id, 8, Some(ref_id), Some("tier1_standard"))
        .await
        .expect("debit with engine_tier");

    storage
        .credits()
        .refund_credits_atomic(org_id, RefundTarget::from(&receipt))
        .await
        .expect("refund via RefundTarget");

    let refund_rows = sqlx::query(
        "SELECT ref_id, engine_tier FROM credit_ledger \
         WHERE org_id = $1 AND reason = 'provider_error_refund'",
    )
    .bind(org_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert!(!refund_rows.is_empty(), "refund ledger rows must exist");
    for row in &refund_rows {
        let r: String = row.try_get(0).unwrap();
        let tier: Option<String> = row.try_get(1).unwrap();
        assert_eq!(r, ref_id, "refund ref_id must match");
        assert_eq!(
            tier.as_deref(),
            Some("tier1_standard"),
            "refund engine_tier must be copied from original debit"
        );
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn refund_from_receipt_carries_engine_tier(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    storage
        .credits()
        .grant_monthly_credits(org_id, 100, chrono::Utc::now(), None)
        .await
        .unwrap();

    let receipt = storage
        .credits()
        .debit_credits_atomic(org_id, 4, None, Some("tier2_fast_search"))
        .await
        .expect("debit");

    storage
        .credits()
        .refund_credits_atomic(org_id, &receipt)
        .await
        .expect("refund via receipt");

    let refund_tier: Option<String> = sqlx::query_scalar(
        "SELECT engine_tier FROM credit_ledger \
         WHERE org_id = $1 AND reason = 'provider_error_refund' LIMIT 1",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        refund_tier.as_deref(),
        Some("tier2_fast_search"),
        "refund ledger must carry engine_tier from original debit"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn refund_from_receipt_tampered_ledger_ids_rejected(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    storage
        .credits()
        .grant_monthly_credits(org_id, 100, chrono::Utc::now(), None)
        .await
        .unwrap();

    let receipt = storage
        .credits()
        .debit_credits_atomic(org_id, 4, None, None)
        .await
        .expect("debit");

    // Tamper: replace ledger IDs with random UUIDs.
    let tampered = DebitReceipt {
        ledger_ids: vec![Uuid::new_v4()],
        ..receipt.clone()
    };

    let err = storage
        .credits()
        .refund_credits_atomic(org_id, tampered)
        .await
        .expect_err("tampered receipt must be rejected");
    assert!(
        matches!(err, CreditError::MismatchedSplit),
        "expected MismatchedSplit, got {err:?}"
    );
    // Balance unchanged.
    let bal = balance_row(&pool, org_id).await.unwrap();
    assert_eq!(bal.0, 96);
}

/// A `DebitReceipt` whose `cost_qcr` has been tampered must be rejected with
/// `InvalidAmount` and must not mutate the balance or ledger.
#[sqlx::test(migrations = "./migrations")]
async fn refund_from_receipt_tampered_cost_qcr_rejected(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    storage
        .credits()
        .grant_monthly_credits(org_id, 100, chrono::Utc::now(), None)
        .await
        .unwrap();

    let receipt = storage
        .credits()
        .debit_credits_atomic(org_id, 4, None, None)
        .await
        .expect("debit");
    // receipt: monthly_qcr=4, topup_qcr=0, cost_qcr=4

    let bal_before = balance_row(&pool, org_id).await.unwrap();
    let ledger_count_before = ledger_rows(&pool, org_id).await.len();

    // Case 1: tampered positive — cost_qcr does not equal monthly + topup.
    let err1 = storage
        .credits()
        .refund_credits_atomic(
            org_id,
            DebitReceipt {
                cost_qcr: receipt.cost_qcr + 10,
                ..receipt.clone()
            },
        )
        .await
        .expect_err("tampered positive cost_qcr must be rejected");
    assert!(
        matches!(err1, CreditError::InvalidAmount),
        "expected InvalidAmount for tampered positive cost_qcr, got {err1:?}"
    );

    // Case 2: tampered zero cost_qcr while monthly_qcr is non-zero (sum mismatch).
    let err2 = storage
        .credits()
        .refund_credits_atomic(
            org_id,
            DebitReceipt {
                cost_qcr: 0,
                ..receipt.clone()
            },
        )
        .await
        .expect_err("tampered zero cost_qcr must be rejected");
    assert!(
        matches!(err2, CreditError::InvalidAmount),
        "expected InvalidAmount for tampered zero cost_qcr, got {err2:?}"
    );

    // Case 3: negative cost_qcr.
    let err3 = storage
        .credits()
        .refund_credits_atomic(
            org_id,
            DebitReceipt {
                cost_qcr: -1,
                ..receipt.clone()
            },
        )
        .await
        .expect_err("negative cost_qcr must be rejected");
    assert!(
        matches!(err3, CreditError::InvalidAmount),
        "expected InvalidAmount for negative cost_qcr, got {err3:?}"
    );

    // Balance and ledger must be unchanged after all rejected refunds.
    let bal_after = balance_row(&pool, org_id).await.unwrap();
    assert_eq!(
        bal_before, bal_after,
        "balance must be unchanged after rejected refunds"
    );
    let ledger_count_after = ledger_rows(&pool, org_id).await.len();
    assert_eq!(
        ledger_count_before, ledger_count_after,
        "ledger must be unchanged after rejected refunds"
    );

    // A valid refund must still succeed after the rejected attempts.
    storage
        .credits()
        .refund_credits_atomic(org_id, &receipt)
        .await
        .expect("valid refund must succeed after rejected tampered refunds");
    let bal_refunded = balance_row(&pool, org_id).await.unwrap();
    assert_eq!(bal_refunded.0, 100, "monthly restored by valid refund");
    assert_eq!(bal_refunded.1, 0, "topup unchanged");
}

#[sqlx::test(migrations = "./migrations")]
async fn refund_failed_does_not_change_balance(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    storage
        .credits()
        .grant_monthly_credits(org_id, 100, chrono::Utc::now(), None)
        .await
        .unwrap();
    let receipt = storage
        .credits()
        .debit_credits_atomic(org_id, 4, None, None)
        .await
        .expect("debit");

    let before = balance_row_full(&pool, org_id).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;

    // Mismatched split → must fail without mutation.
    let ref_id = receipt.ref_id.clone().unwrap();
    let _ = storage
        .credits()
        .refund_credits_atomic(
            org_id,
            RefundTarget {
                org_id,
                monthly_qcr: receipt.monthly_qcr + 1,
                topup_qcr: receipt.topup_qcr,
                ref_id,
            },
        )
        .await
        .expect_err("mismatched refund must fail");

    let after = balance_row_full(&pool, org_id).await.unwrap();
    assert_eq!(before.0, after.0, "monthly unchanged after failed refund");
    assert_eq!(before.1, after.1, "topup unchanged after failed refund");
    assert_eq!(
        before.3.timestamp_millis(),
        after.3.timestamp_millis(),
        "updated_at must be unchanged after failed refund"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn refund_after_monthly_reset_restores_original_buckets(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    // Initial state: monthly=10, topup=5.
    storage
        .credits()
        .grant_monthly_credits(org_id, 10, chrono::Utc::now(), None)
        .await
        .unwrap();
    storage
        .credits()
        .grant_topup_credits(org_id, TopupPack::Boost750, None)
        .await
        .unwrap();
    // Set topup to exactly 5.
    sqlx::query("UPDATE org_credit_balances SET topup_remaining_qcr = 5 WHERE org_id = $1")
        .bind(org_id)
        .execute(&pool)
        .await
        .unwrap();

    // Debit 12 qcr: 10 from monthly, 2 from topup.
    let receipt = storage
        .credits()
        .debit_credits_atomic(org_id, 12, None, None)
        .await
        .expect("debit");
    assert_eq!(receipt.monthly_qcr, 10);
    assert_eq!(receipt.topup_qcr, 2);

    // Simulate a monthly reset: set monthly=200.
    storage
        .credits()
        .grant_monthly_credits(org_id, 200, chrono::Utc::now(), None)
        .await
        .unwrap();

    // Refund must restore the original buckets even after the reset.
    storage
        .credits()
        .refund_credits_atomic(org_id, RefundTarget::from(&receipt))
        .await
        .expect("refund after monthly reset");

    let bal = balance_row(&pool, org_id).await.unwrap();
    assert_eq!(bal.0, 210, "monthly = 200 (reset) + 10 (refund)");
    assert_eq!(bal.1, 5, "topup = 3 + 2 (refund)");
}

#[sqlx::test(migrations = "./migrations")]
async fn concurrent_refunds_only_one_succeeds(pool: PgPool) {
    let large_pool = sqlx::pool::PoolOptions::<sqlx::Postgres>::new()
        .max_connections(8)
        .connect_with((*pool.connect_options()).clone())
        .await
        .expect("large pool");

    let storage = Arc::new(Storage::from_pool(large_pool));
    let org_id = seed_org(&pool).await;

    storage
        .credits()
        .grant_monthly_credits(org_id, 100, chrono::Utc::now(), None)
        .await
        .unwrap();

    let receipt = storage
        .credits()
        .debit_credits_atomic(org_id, 4, None, None)
        .await
        .expect("debit");

    let receipt = Arc::new(receipt);
    const TASKS: usize = 8;
    let barrier = Arc::new(Barrier::new(TASKS));
    let mut handles = Vec::new();
    for _ in 0..TASKS {
        let s = Arc::clone(&storage);
        let b = Arc::clone(&barrier);
        let r = Arc::clone(&receipt);
        handles.push(tokio::spawn(async move {
            b.wait().await;
            s.credits()
                .refund_credits_atomic(org_id, RefundTarget::from(&*r))
                .await
        }));
    }

    let mut ok_count = 0usize;
    let mut conflict_count = 0usize;
    for h in handles {
        match h.await.unwrap() {
            Ok(()) => ok_count += 1,
            Err(CreditError::RefundConflict(_)) => conflict_count += 1,
            Err(e) => panic!("unexpected error: {e:?}"),
        }
    }
    assert_eq!(ok_count, 1, "exactly one concurrent refund must succeed");
    assert_eq!(conflict_count, TASKS - 1);

    let bal = balance_row(&pool, org_id).await.unwrap();
    assert_eq!(bal.0, 100, "balance credited exactly once");
}

#[sqlx::test(migrations = "./migrations")]
async fn refund_zero_cross_org_is_rejected(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_a = seed_org(&pool).await;
    let org_b = seed_org(&pool).await;

    // A zero-amount refund whose org_id targets a different org must be rejected.
    let err = storage
        .credits()
        .refund_credits_atomic(
            org_b,
            RefundTarget {
                org_id: org_a,
                monthly_qcr: 0,
                topup_qcr: 0,
                ref_id: String::new(),
            },
        )
        .await
        .expect_err("zero cross-org refund must fail");
    assert!(
        matches!(err, CreditError::CrossOrgRefund),
        "expected CrossOrgRefund, got {err:?}"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn refund_zero_amounts_with_real_nonzero_debit_is_mismatched(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    storage
        .credits()
        .grant_monthly_credits(org_id, 100, chrono::Utc::now(), None)
        .await
        .unwrap();

    let receipt = storage
        .credits()
        .debit_credits_atomic(org_id, 4, None, None)
        .await
        .expect("debit");

    // A zero-amount refund targeting the real debit's ref_id must fail as mismatch.
    let err = storage
        .credits()
        .refund_credits_atomic(
            org_id,
            RefundTarget {
                org_id,
                monthly_qcr: 0,
                topup_qcr: 0,
                ref_id: receipt.ref_id.unwrap(),
            },
        )
        .await
        .expect_err("zero amounts against real debit must fail");
    assert!(
        matches!(err, CreditError::MismatchedSplit),
        "expected MismatchedSplit, got {err:?}"
    );
}

// ---------------------------------------------------------------------------
// AC7 — Stripe event idempotency (extended: different event_type, row unchanged)
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn record_stripe_event_duplicate_different_type_returns_false_and_row_unchanged(
    pool: PgPool,
) {
    let storage = Storage::from_pool(pool.clone());
    let event_id = format!("evt_{}", Uuid::new_v4().simple());

    let inserted = storage
        .credits()
        .record_stripe_event_once(&event_id, "invoice.paid")
        .await
        .unwrap();
    assert!(inserted, "first insert must return true");

    // Read the original row.
    let (orig_event_type, orig_processed_at): (String, chrono::DateTime<chrono::Utc>) =
        sqlx::query_as("SELECT event_type, processed_at FROM stripe_events WHERE event_id = $1")
            .bind(&event_id)
            .fetch_one(&pool)
            .await
            .unwrap();

    // Replay with a different event_type must return false.
    let dup = storage
        .credits()
        .record_stripe_event_once(&event_id, "invoice.payment_failed")
        .await
        .unwrap();
    assert!(!dup, "duplicate replay must return false");

    // Original row unchanged.
    let (after_type, after_processed_at): (String, chrono::DateTime<chrono::Utc>) =
        sqlx::query_as("SELECT event_type, processed_at FROM stripe_events WHERE event_id = $1")
            .bind(&event_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(orig_event_type, after_type, "event_type must be unchanged");
    assert_eq!(
        orig_processed_at.timestamp_millis(),
        after_processed_at.timestamp_millis(),
        "processed_at must be unchanged"
    );
}

// ---------------------------------------------------------------------------
// AC7 — RLS isolation (extended: UPDATE/DELETE/move + error code 42501)
// ---------------------------------------------------------------------------

/// Full CRUD isolation for both `org_credit_balances` and `credit_ledger`.
///
/// For each of the NOSUPERUSER NOBYPASSRLS app role and the table-owner role,
/// loops over both tables and proves:
/// - A can read and write (insert + update) its own rows.
/// - A cannot read B's rows.
/// - A cannot UPDATE or DELETE B's rows.
/// - A cannot INSERT rows for B (42501).
/// - A cannot move A's row to C (42501; org_c has no row so the failure is
///   purely RLS, not a PK conflict).
/// - Unset app.org returns zero rows from both tables.
/// - Explicitly empty app.org returns zero rows from both tables.
/// - B's rows are unchanged throughout.
#[sqlx::test(migrations = "./migrations")]
async fn credits_rls_full_crud_isolation(pool: PgPool) {
    ensure_credits_roles(&pool).await;

    for role in [CREDITS_APP_ROLE, CREDITS_OWNER_ROLE] {
        // Fresh orgs per role to avoid cross-role state contamination.
        let org_a = seed_org(&pool).await;
        let org_b = seed_org(&pool).await;
        let org_c = seed_org(&pool).await; // move-test destination: no existing row

        // Seed rows for A and B as superuser.
        for org in [org_a, org_b] {
            sqlx::query(
                "INSERT INTO org_credit_balances \
                 (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at, updated_at) \
                 VALUES ($1, 100, 50, now(), now())",
            )
            .bind(org)
            .execute(&pool)
            .await
            .expect("seed balance");
            sqlx::query(
                "INSERT INTO credit_ledger (org_id, delta_qcr, bucket, reason) \
                 VALUES ($1, 100, 'monthly', 'monthly_grant')",
            )
            .bind(org)
            .execute(&pool)
            .await
            .expect("seed ledger");
        }

        if role == CREDITS_OWNER_ROLE {
            for table in ["org_credit_balances", "credit_ledger"] {
                pool.execute(format!("ALTER TABLE {table} OWNER TO {CREDITS_OWNER_ROLE}").as_str())
                    .await
                    .expect("transfer ownership");
            }
        }

        let mut conn = credits_conn_as(&pool, role).await;

        // 0a. Fresh connection: app.org must never have been set (NULL).
        let setting: Option<String> = sqlx::query_scalar("SELECT current_setting('app.org', true)")
            .fetch_one(&mut conn)
            .await
            .unwrap();
        assert!(
            setting.is_none(),
            "{role}: fresh conn app.org must be NULL (never set), got {setting:?}"
        );

        // 0b. Both tables must return zero rows on a fresh connection,
        //     before app.org is ever set.
        for table in ["org_credit_balances", "credit_ledger"] {
            let rows: Vec<Uuid> =
                sqlx::query_scalar(&format!("SELECT org_id FROM {table} ORDER BY 1"))
                    .fetch_all(&mut conn)
                    .await
                    .expect("select from table without app.org");
            assert!(
                rows.is_empty(),
                "{role}/{table}: fresh conn (no app.org) must see zero rows"
            );
        }

        for table in ["org_credit_balances", "credit_ledger"] {
            // 1. A can read its own rows.
            let visible_a = credits_visible_orgs(&mut conn, Some(org_a), table).await;
            assert!(
                visible_a.contains(&org_a),
                "{role}/{table}: A must see its own row"
            );

            // 2. A's scope does not reveal B's rows.
            assert!(
                !visible_a.contains(&org_b),
                "{role}/{table}: A scope must not see B's rows"
            );

            // 3. A can UPDATE its own rows.
            let own_upd_sql = match table {
                "org_credit_balances" => format!(
                    "UPDATE org_credit_balances SET monthly_remaining_qcr = 90 \
                     WHERE org_id = '{org_a}'"
                ),
                _ => format!("UPDATE credit_ledger SET delta_qcr = 90 WHERE org_id = '{org_a}'"),
            };
            let own_upd = credits_exec_in_org(&mut conn, Some(org_a), &own_upd_sql).await;
            assert!(
                own_upd.is_ok() && own_upd.unwrap() >= 1,
                "{role}/{table}: A must be able to update its own rows"
            );

            // 4. A can INSERT its own rows (tested on credit_ledger; org_credit_balances
            //    has a PK on org_id and A already has a row, so INSERT is not applicable).
            if table == "credit_ledger" {
                let own_ins_sql = format!(
                    "INSERT INTO credit_ledger (org_id, delta_qcr, bucket, reason) \
                     VALUES ('{org_a}', 10, 'monthly', 'monthly_grant')"
                );
                let own_ins = credits_exec_in_org(&mut conn, Some(org_a), &own_ins_sql).await;
                assert!(
                    own_ins.is_ok() && own_ins.unwrap() == 1,
                    "{role}/credit_ledger: A must be able to insert its own rows"
                );
            }

            // 5. A cannot UPDATE B's rows (0 rows or 42501).
            let upd_b_sql = match table {
                "org_credit_balances" => format!(
                    "UPDATE org_credit_balances SET monthly_remaining_qcr = 0 \
                     WHERE org_id = '{org_b}'"
                ),
                _ => format!("UPDATE credit_ledger SET delta_qcr = 0 WHERE org_id = '{org_b}'"),
            };
            match credits_exec_in_org(&mut conn, Some(org_a), &upd_b_sql).await {
                Ok(0) => {}
                Ok(n) => panic!("{role}/{table}: UPDATE B while scoped to A affected {n} rows"),
                Err(ref e) => assert!(
                    is_rls_violation(e),
                    "{role}/{table}: expected 42501 on cross-org UPDATE, got {e:?}"
                ),
            }

            // 6. A cannot DELETE B's rows (0 rows or 42501).
            match credits_exec_in_org(
                &mut conn,
                Some(org_a),
                &format!("DELETE FROM {table} WHERE org_id = '{org_b}'"),
            )
            .await
            {
                Ok(0) => {}
                Ok(n) => panic!("{role}/{table}: DELETE B affected {n} rows"),
                Err(ref e) => assert!(
                    is_rls_violation(e),
                    "{role}/{table}: expected 42501 on cross-org DELETE, got {e:?}"
                ),
            }

            // 7. A cannot INSERT rows for B while scoped to A (must get 42501).
            let ins_b_sql = match table {
                "org_credit_balances" => format!(
                    "INSERT INTO org_credit_balances \
                     (org_id, monthly_remaining_qcr, topup_remaining_qcr, \
                      monthly_reset_at, updated_at) \
                     VALUES ('{org_b}', 0, 0, now(), now())"
                ),
                _ => format!(
                    "INSERT INTO credit_ledger (org_id, delta_qcr, bucket, reason) \
                     VALUES ('{org_b}', 1, 'monthly', 'monthly_grant')"
                ),
            };
            let ins_b = credits_exec_in_org(&mut conn, Some(org_a), &ins_b_sql).await;
            assert!(
                ins_b.is_err(),
                "{role}/{table}: inserting for B while scoped to A must fail"
            );
            assert!(
                is_rls_violation(ins_b.as_ref().unwrap_err()),
                "{role}/{table}: expected 42501 on cross-org INSERT, got {:?}",
                ins_b.unwrap_err()
            );

            // 8. A cannot move A's row to C (use org_c so failure is RLS not PK conflict).
            let move_sql =
                format!("UPDATE {table} SET org_id = '{org_c}' WHERE org_id = '{org_a}'");
            let move_res = credits_exec_in_org(&mut conn, Some(org_a), &move_sql).await;
            assert!(
                move_res.is_err(),
                "{role}/{table}: moving A's row to C must fail with 42501"
            );
            assert!(
                is_rls_violation(move_res.as_ref().unwrap_err()),
                "{role}/{table}: expected 42501 on org_id move to C, got {:?}",
                move_res.unwrap_err()
            );

            // 9. Unset app.org: neither table returns rows.
            assert!(
                credits_visible_orgs(&mut conn, None, table)
                    .await
                    .is_empty(),
                "{role}/{table}: unset app.org must see zero rows"
            );

            // 10. Explicitly empty app.org: neither table returns rows.
            {
                let mut tx = conn.begin().await.unwrap();
                sqlx::query("SELECT set_config('app.org', '', true)")
                    .execute(&mut *tx)
                    .await
                    .unwrap();
                let rows: Vec<Uuid> =
                    sqlx::query_scalar(&format!("SELECT org_id FROM {table} ORDER BY 1"))
                        .fetch_all(&mut *tx)
                        .await
                        .unwrap();
                tx.commit().await.unwrap();
                assert!(
                    rows.is_empty(),
                    "{role}/{table}: empty string app.org must see zero rows"
                );
            }
        }

        // D. Restricted role must be able to INSERT its own org_credit_balances row
        //    for a fresh org scoped to that org.
        let org_d = seed_org(&pool).await;
        let ins_d_sql = format!(
            "INSERT INTO org_credit_balances \
             (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at, updated_at) \
             VALUES ('{org_d}', 0, 0, now(), now())"
        );
        let ins_d = credits_exec_in_org(&mut conn, Some(org_d), &ins_d_sql).await;
        assert!(
            ins_d.is_ok() && ins_d.unwrap() == 1,
            "{role}/org_credit_balances: restricted role must be able to INSERT its own row for a fresh org"
        );

        // B's rows must remain unchanged throughout all operations above.
        let b_balance = balance_row(&pool, org_b).await;
        assert!(
            b_balance.is_some(),
            "{role}: B's balance row must still exist"
        );
        let (b_monthly, b_topup) = b_balance.unwrap();
        assert_eq!(
            b_monthly, 100,
            "{role}: B's monthly balance must be unchanged"
        );
        assert_eq!(b_topup, 50, "{role}: B's topup balance must be unchanged");
        let b_ledger = ledger_rows(&pool, org_b).await;
        assert_eq!(
            b_ledger.len(),
            1,
            "{role}: B's ledger row count must be intact"
        );
        assert_eq!(
            b_ledger[0].0, "monthly",
            "{role}: B's ledger bucket must be unchanged"
        );
        assert_eq!(
            b_ledger[0].1, 100,
            "{role}: B's ledger delta_qcr must be unchanged"
        );
        assert_eq!(
            b_ledger[0].2, "monthly_grant",
            "{role}: B's ledger reason must be unchanged"
        );
    }
}

/// Run the full CreditsRepo lifecycle through a pool whose connections are
/// restricted to `credits_rls_app` (NOSUPERUSER NOBYPASSRLS).
///
/// Creates a PgPool with an `after_connect` hook that executes `SET ROLE`, then
/// exercises every CreditsRepo method and verifies a second organisation's data
/// is unaffected.
#[sqlx::test(migrations = "./migrations")]
async fn credits_repo_works_under_restricted_role(pool: PgPool) {
    ensure_credits_roles(&pool).await;

    // Build a pool whose every connection immediately switches to the restricted role.
    let opts = (*pool.connect_options()).clone();
    let restricted_pool = sqlx::pool::PoolOptions::<sqlx::Postgres>::new()
        .max_connections(4)
        .after_connect(|conn, _| {
            Box::pin(async move {
                conn.execute(format!("SET ROLE {CREDITS_APP_ROLE}").as_str())
                    .await?;
                Ok(())
            })
        })
        .connect_with(opts)
        .await
        .expect("build restricted pool");

    // Confirm the pool's connections are neither superuser nor BYPASSRLS.
    let (is_super, bypassrls): (bool, bool) =
        sqlx::query_as("SELECT rolsuper, rolbypassrls FROM pg_roles WHERE rolname = current_user")
            .fetch_one(&restricted_pool)
            .await
            .expect("check role attributes");
    assert!(!is_super, "restricted pool must not be superuser");
    assert!(!bypassrls, "restricted pool must not have BYPASSRLS");

    // Seed two orgs via the superuser pool; org_b's data must remain untouched.
    let org_a = seed_org(&pool).await;
    let org_b = seed_org(&pool).await;
    seed_credits(&pool, org_b, 50, 10).await;

    let storage = Storage::from_pool(restricted_pool);

    // — monthly grant —
    storage
        .credits()
        .grant_monthly_credits(org_a, 1_000, chrono::Utc::now(), None)
        .await
        .expect("monthly grant under restricted role");

    // — topup grant —
    storage
        .credits()
        .grant_topup_credits(org_a, TopupPack::Boost750, None)
        .await
        .expect("topup grant under restricted role");

    // — split debit (cost > monthly to force a split across both buckets) —
    let receipt = storage
        .credits()
        .debit_credits_atomic(org_a, 1_500, None, Some("tier1_standard"))
        .await
        .expect("split debit under restricted role");
    assert_eq!(receipt.monthly_qcr, 1_000, "split: 1000 from monthly");
    assert_eq!(receipt.topup_qcr, 500, "split: 500 from topup");

    // — refund via receipt —
    storage
        .credits()
        .refund_credits_atomic(org_a, RefundTarget::from(&receipt))
        .await
        .expect("refund under restricted role");

    // — get_balance —
    let bal = storage
        .credits()
        .get_balance(org_a)
        .await
        .expect("get_balance")
        .expect("balance row must exist");
    assert_eq!(
        bal.monthly_remaining_qcr, 1_000,
        "monthly restored after refund"
    );
    assert_eq!(
        bal.topup_remaining_qcr,
        TopupPack::Boost750.credits_qcr(),
        "topup restored after refund"
    );

    // — receipt-based refund directly through the restricted pool —
    let receipt2 = storage
        .credits()
        .debit_credits_atomic(org_a, 200, None, Some("tier2_fast_search"))
        .await
        .expect("second debit under restricted role");
    storage
        .credits()
        .refund_credits_atomic(org_a, &receipt2)
        .await
        .expect("receipt-based refund under restricted role");
    let bal2 = storage
        .credits()
        .get_balance(org_a)
        .await
        .expect("get_balance after receipt-based refund")
        .expect("balance row must exist");
    assert_eq!(
        bal2.monthly_remaining_qcr, 1_000,
        "monthly restored after receipt-based refund"
    );
    assert_eq!(
        bal2.topup_remaining_qcr,
        TopupPack::Boost750.credits_qcr(),
        "topup restored after receipt-based refund"
    );

    // — record_stripe_event_once —
    let event_id = format!("evt_restricted_{}", uuid::Uuid::new_v4().simple());
    let first = storage
        .credits()
        .record_stripe_event_once(&event_id, "invoice.paid")
        .await
        .expect("first event insert");
    assert!(first, "first insert must return true");
    let dup = storage
        .credits()
        .record_stripe_event_once(&event_id, "invoice.paid")
        .await
        .expect("duplicate replay");
    assert!(!dup, "duplicate must return false");

    // org_b's data must be completely unaffected.
    let b_bal = balance_row(&pool, org_b).await;
    assert_eq!(b_bal, Some((50, 10)), "org_b balance must be unchanged");
    let b_rows = ledger_rows(&pool, org_b).await;
    assert_eq!(b_rows.len(), 2, "org_b ledger rows must be unchanged");
}

// ---------------------------------------------------------------------------
// AC6/AC7 — Transaction-level grant + Stripe event in same transaction
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn stripe_event_and_grant_commit_together_in_same_tx(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;
    let event_id = format!("evt_{}", Uuid::new_v4().simple());
    let reset_at = chrono::Utc::now();

    // Begin a transaction, record the event and apply the grant atomically.
    let mut tx = pool.begin().await.unwrap();
    let inserted = storage
        .credits()
        .record_stripe_event_once_in_tx(&mut tx, &event_id, "invoice.paid")
        .await
        .unwrap();
    assert!(inserted);
    storage
        .credits()
        .grant_monthly_credits_in_tx(&mut tx, org_id, 500, reset_at, Some(&event_id))
        .await
        .unwrap();
    tx.commit().await.unwrap();

    // Both rows must exist.
    let ev_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM stripe_events WHERE event_id = $1")
            .bind(&event_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(ev_count, 1, "stripe event must be persisted");

    let bal = balance_row(&pool, org_id).await.unwrap();
    assert_eq!(bal.0, 500, "grant must be persisted");
}

#[sqlx::test(migrations = "./migrations")]
async fn stripe_event_and_grant_rollback_together_in_same_tx(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;
    let event_id = format!("evt_{}", Uuid::new_v4().simple());

    let mut tx = pool.begin().await.unwrap();
    let inserted = storage
        .credits()
        .record_stripe_event_once_in_tx(&mut tx, &event_id, "invoice.paid")
        .await
        .unwrap();
    assert!(inserted);
    // Intentionally skip the grant and roll back.
    tx.rollback().await.unwrap();

    // Neither row should exist.
    let ev_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM stripe_events WHERE event_id = $1")
            .bind(&event_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(ev_count, 0, "rolled-back event must not be persisted");
    assert!(
        balance_row(&pool, org_id).await.is_none(),
        "rolled-back grant must not create balance row"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn savepoint_isolates_failed_grant_in_caller_tx(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;
    let event_id = format!("evt_{}", Uuid::new_v4().simple());

    let mut tx = pool.begin().await.unwrap();

    // Record the stripe event successfully.
    storage
        .credits()
        .record_stripe_event_once_in_tx(&mut tx, &event_id, "invoice.paid")
        .await
        .unwrap();

    // Attempt a negative grant (must fail), which the savepoint rolls back.
    let grant_err = storage
        .credits()
        .grant_monthly_credits_in_tx(&mut tx, org_id, -1, chrono::Utc::now(), None)
        .await
        .expect_err("negative grant must fail");
    assert!(matches!(grant_err, CreditError::InvalidAmount));

    // The outer transaction must still be usable: commit it.
    tx.commit()
        .await
        .expect("outer tx must remain valid after savepoint rollback");

    // The event must have been committed (the savepoint only rolled back the grant).
    let ev_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM stripe_events WHERE event_id = $1")
            .bind(&event_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(ev_count, 1, "event committed despite failed grant");
    // The balance row must not exist since the grant failed.
    assert!(balance_row(&pool, org_id).await.is_none());
}

// ---------------------------------------------------------------------------
// New Story 60.2 tests: topup_allocations lifecycle
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn topup_expiry_prevents_spending_and_writes_ledger_row(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    // Grant a topup pack.
    storage
        .credits()
        .grant_topup_credits(org_id, TopupPack::Boost750, Some("expiry-test-ref"))
        .await
        .expect("grant topup");

    // Artificially expire the allocation by setting expires_at to the past.
    sqlx::query(
        "UPDATE topup_allocations SET expires_at = now() - INTERVAL '1 second' WHERE org_id = $1",
    )
    .bind(org_id)
    .execute(&pool)
    .await
    .expect("expire allocation");

    // Attempting to debit should trigger lazy expiry and then fail with insufficient credits.
    let result = storage
        .credits()
        .debit_credits_atomic(org_id, 100, Some("debit-after-expiry"), None)
        .await;
    assert!(
        matches!(result, Err(CreditError::InsufficientCredits { .. })),
        "debit after expiry must fail: {result:?}"
    );

    // The balance topup bucket should be zero.
    let bal = balance_row(&pool, org_id).await;
    assert_eq!(bal, Some((0, 0)), "topup balance must be zero after expiry");

    // A topup_expiry ledger row must exist.
    let expiry_rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM credit_ledger WHERE org_id = $1 AND reason = 'topup_expiry'",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("count expiry rows");
    assert_eq!(
        expiry_rows, 1,
        "one topup_expiry ledger row must be written"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn topup_debit_consumes_earliest_expiring_pack_first(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    // Grant two separate top-up packs.
    storage
        .credits()
        .grant_topup_credits(org_id, TopupPack::Boost750, Some("pack-early"))
        .await
        .expect("grant pack early");
    storage
        .credits()
        .grant_topup_credits(org_id, TopupPack::Boost750, Some("pack-late"))
        .await
        .expect("grant pack late");

    // Adjust expiry: pack-early expires in 10 days, pack-late in 60 days.
    sqlx::query(
        "UPDATE topup_allocations SET expires_at = now() + INTERVAL '10 days' \
         WHERE org_id = $1 AND stripe_session_id = 'pack-early'",
    )
    .bind(org_id)
    .execute(&pool)
    .await
    .expect("shorten pack-early expiry");

    sqlx::query(
        "UPDATE topup_allocations SET expires_at = now() + INTERVAL '60 days' \
         WHERE org_id = $1 AND stripe_session_id = 'pack-late'",
    )
    .bind(org_id)
    .execute(&pool)
    .await
    .expect("lengthen pack-late expiry");

    // Debit 1000 qcr — less than one pack's 3000 qcr.
    let receipt = storage
        .credits()
        .debit_credits_atomic(org_id, 1000, Some("fifo-debit"), None)
        .await
        .expect("debit must succeed");
    assert_eq!(receipt.topup_qcr, 1000);

    // pack-early (earlier expiry) must be partially consumed.
    let early_remaining: i32 = sqlx::query_scalar(
        "SELECT remaining_qcr FROM topup_allocations \
         WHERE org_id = $1 AND stripe_session_id = 'pack-early'",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("read pack-early remaining");
    assert_eq!(
        early_remaining, 2000,
        "FIFO: pack-early must be consumed first (3000 - 1000 = 2000)"
    );

    // pack-late must be untouched.
    let late_remaining: i32 = sqlx::query_scalar(
        "SELECT remaining_qcr FROM topup_allocations \
         WHERE org_id = $1 AND stripe_session_id = 'pack-late'",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("read pack-late remaining");
    assert_eq!(late_remaining, 3000, "pack-late must not be consumed");
}

#[sqlx::test(migrations = "./migrations")]
async fn refund_of_expired_topup_pack_does_not_revive_credits(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    // Grant a topup pack and also some monthly credits.
    storage
        .credits()
        .grant_monthly_credits(org_id, 1000, chrono::Utc::now(), None)
        .await
        .expect("grant monthly");
    storage
        .credits()
        .grant_topup_credits(org_id, TopupPack::Boost750, Some("refund-expiry-ref"))
        .await
        .expect("grant topup");

    // Debit more than monthly to touch topup.
    let receipt = storage
        .credits()
        .debit_credits_atomic(org_id, 1100, Some("debit-ref"), None)
        .await
        .expect("debit must succeed");
    assert_eq!(receipt.monthly_qcr, 1000);
    assert_eq!(receipt.topup_qcr, 100);

    // Now expire the allocation.
    sqlx::query(
        "UPDATE topup_allocations SET expires_at = now() - INTERVAL '1 second' WHERE org_id = $1",
    )
    .bind(org_id)
    .execute(&pool)
    .await
    .expect("expire allocation");

    // Refund the debit.
    storage
        .credits()
        .refund_credits_atomic(org_id, &receipt)
        .await
        .expect("refund must succeed");

    // Monthly balance must be restored.
    let bal = balance_row(&pool, org_id).await;
    let (monthly, topup) = bal.expect("balance must exist");
    assert_eq!(monthly, 1000, "monthly must be fully restored");
    // Topup must NOT be restored (the allocation expired before the refund).
    assert_eq!(
        topup, 0,
        "expired topup credits must NOT be revived by refund"
    );

    // A topup_expiry ledger row must exist (compensating entry for the expired refund).
    let expiry_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM credit_ledger WHERE org_id = $1 AND reason = 'topup_expiry'",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("count expiry rows");
    assert!(
        expiry_count >= 1,
        "topup_expiry ledger row must be written for expired-pack refund"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn new_billing_tables_enforce_rls_for_restricted_role(pool: PgPool) {
    // Verify that the new billing tables have RLS enabled and forced.
    for table in [
        "topup_allocations",
        "stripe_payment_dedup",
        "org_trial_grants",
    ] {
        let (enabled, forced): (bool, bool) = sqlx::query_as(
            "SELECT relrowsecurity, relforcerowsecurity FROM pg_class \
             WHERE relname = $1 AND relnamespace = 'public'::regnamespace",
        )
        .bind(table)
        .fetch_one(&pool)
        .await
        .unwrap_or_else(|e| panic!("failed to read pg_class for {table}: {e}"));
        assert!(enabled, "{table}: ENABLE ROW LEVEL SECURITY must be set");
        assert!(forced, "{table}: FORCE ROW LEVEL SECURITY must be set");
    }

    // Verify each table has an RLS policy.
    for table in [
        "topup_allocations",
        "stripe_payment_dedup",
        "org_trial_grants",
    ] {
        let policy_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_policies \
             WHERE schemaname = 'public' AND tablename = $1",
        )
        .bind(table)
        .fetch_one(&pool)
        .await
        .unwrap_or_else(|e| panic!("failed to query policies for {table}: {e}"));
        assert!(
            policy_count > 0,
            "{table}: must have at least one RLS policy"
        );
    }
}

// ---------------------------------------------------------------------------
// N-04(a) — debit_credits_atomic lazily applies due annual monthly renewal
// ---------------------------------------------------------------------------

/// N-04(a): An annual subscriber with `monthly_reset_at` 2 months ago and
/// `monthly_remaining_qcr = 0` must have their monthly allowance renewed
/// lazily by `debit_credits_atomic` BEFORE the debit is computed, so the
/// debit succeeds instead of returning `InsufficientCredits`.
#[sqlx::test(migrations = "./migrations")]
async fn debit_credits_atomic_lazily_applies_annual_renewal_before_debit(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;
    let allowance_qcr: i32 = 1_200;
    let cost_qcr: i32 = 400;

    // Seed an active annual subscription with a stored monthly allowance.
    sqlx::query(
        "INSERT INTO org_entitlements \
         (org_id, plan, seat_count, stripe_subscription_id, monthly_allowance_qcr, \
          cancel_at_period_end, billing_interval, synced_at) \
         VALUES ($1, 'pro', 1, 'sub_annual_debit_n04', $2, false, 'year', now()) \
         ON CONFLICT (org_id) DO UPDATE \
         SET plan = 'pro', stripe_subscription_id = 'sub_annual_debit_n04', \
             monthly_allowance_qcr = $2, cancel_at_period_end = false, \
             billing_interval = 'year', synced_at = now()",
    )
    .bind(org_id)
    .bind(allowance_qcr)
    .execute(&pool)
    .await
    .expect("seed org_entitlements for annual sub");

    // Seed balance row with monthly_reset_at 2 months ago and 0 monthly credits
    // — simulates the period between the renewal due time and the next worker tick.
    sqlx::query(
        "INSERT INTO org_credit_balances \
         (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at, updated_at) \
         VALUES ($1, 0, 0, now() - INTERVAL '2 months', now()) \
         ON CONFLICT (org_id) DO UPDATE \
         SET monthly_remaining_qcr = 0, \
             monthly_reset_at = now() - INTERVAL '2 months', \
             updated_at = now()",
    )
    .bind(org_id)
    .execute(&pool)
    .await
    .expect("seed stale balance row");

    // Debit must succeed: lazy renewal fires first granting the monthly allowance,
    // then the cost is deducted from the monthly bucket.
    let receipt = storage
        .credits()
        .debit_credits_atomic(org_id, cost_qcr, None, None)
        .await
        .expect("debit must succeed after lazy renewal — not InsufficientCredits");

    assert_eq!(receipt.cost_qcr, cost_qcr, "receipt cost must match");
    assert_eq!(
        receipt.monthly_qcr, cost_qcr,
        "debit must be taken from monthly bucket (renewed)"
    );
    assert_eq!(receipt.topup_qcr, 0, "topup bucket must be untouched");

    let (monthly_rem, topup_rem) = balance_row(&pool, org_id)
        .await
        .expect("balance row must exist");
    assert_eq!(
        monthly_rem,
        allowance_qcr - cost_qcr,
        "monthly balance must equal allowance minus debit cost after lazy renewal"
    );
    assert_eq!(topup_rem, 0, "topup balance must be untouched");
}

// ---------------------------------------------------------------------------
// D9 — organizations table accessible without app.org GUC
// ---------------------------------------------------------------------------

/// D9: The `credits_rls_app` role can query the `organizations` table without
/// the `app.org` GUC being set.  The webhook handler reads this table (via
/// `resolve_org_by_stripe_customer`) before establishing per-org RLS context.
#[sqlx::test(migrations = "./migrations")]
async fn d9_organizations_table_accessible_without_app_org_guc(pool: PgPool) {
    ensure_credits_roles(&pool).await;

    let opts = (*pool.connect_options()).clone();
    let restricted_pool = sqlx::pool::PoolOptions::<sqlx::Postgres>::new()
        .max_connections(2)
        .after_connect(|conn, _| {
            Box::pin(async move {
                conn.execute(format!("SET ROLE {CREDITS_APP_ROLE}").as_str())
                    .await?;
                Ok(())
            })
        })
        .connect_with(opts)
        .await
        .expect("build restricted pool");

    // No app.org GUC — query must succeed without raising an RLS error.
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM organizations")
        .fetch_one(&restricted_pool)
        .await
        .expect("D9: organizations table must be readable without app.org GUC");

    assert!(
        count >= 1,
        "D9: at least one org must exist after migrations"
    );
}

// ---------------------------------------------------------------------------
// D10 — Monthly interval skips renewal; anchor-based dedup prevents double grant
// ---------------------------------------------------------------------------

/// D10 (a): An org with `billing_interval = 'month'` must NEVER trigger the
/// lazy annual renewal, even when `monthly_reset_at` is overdue.
#[sqlx::test(migrations = "./migrations")]
async fn d10_monthly_billing_interval_skips_annual_renewal(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    sqlx::query(
        "INSERT INTO org_entitlements \
         (org_id, plan, seat_count, stripe_subscription_id, monthly_allowance_qcr, \
          cancel_at_period_end, billing_interval, synced_at) \
         VALUES ($1, 'pro', 1, 'sub_monthly_d10', 1200, false, 'month', now()) \
         ON CONFLICT (org_id) DO UPDATE \
         SET plan = 'pro', stripe_subscription_id = 'sub_monthly_d10', \
             monthly_allowance_qcr = 1200, cancel_at_period_end = false, \
             billing_interval = 'month', synced_at = now()",
    )
    .bind(org_id)
    .execute(&pool)
    .await
    .expect("seed monthly entitlements");

    sqlx::query(
        "INSERT INTO org_credit_balances \
         (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at, updated_at) \
         VALUES ($1, 0, 0, now() - INTERVAL '2 months', now()) \
         ON CONFLICT (org_id) DO UPDATE \
         SET monthly_remaining_qcr = 0, \
             monthly_reset_at = now() - INTERVAL '2 months', \
             updated_at = now()",
    )
    .bind(org_id)
    .execute(&pool)
    .await
    .expect("seed stale balance");

    let mut tx = storage.begin_in_org(org_id).await.expect("begin_in_org");
    let renewed = storage
        .billing()
        .lazy_apply_monthly_renewal_in_tx(&mut tx, org_id)
        .await
        .expect("lazy_apply must not error for monthly interval");
    tx.commit().await.expect("commit");

    assert!(
        !renewed,
        "D10: monthly billing_interval must NOT trigger lazy renewal"
    );

    let balance: Option<i32> = sqlx::query_scalar(
        "SELECT monthly_remaining_qcr FROM org_credit_balances WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_optional(&pool)
    .await
    .expect("balance query");
    assert_eq!(
        balance,
        Some(0),
        "D10: monthly subscription must not have credits renewed"
    );
}

/// D10 (b): The anchor-based dedup key (`monthly_renewal:{sub_id}:{anchor_ts}`)
/// prevents a second grant for the same billing cycle when both attempts share
/// the same `monthly_reset_at` anchor timestamp.
#[sqlx::test(migrations = "./migrations")]
async fn d10_annual_renewal_anchor_based_dedup_prevents_double_grant(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;
    let allowance_qcr: i32 = 800;

    sqlx::query(
        "INSERT INTO org_entitlements \
         (org_id, plan, seat_count, stripe_subscription_id, monthly_allowance_qcr, \
          cancel_at_period_end, billing_interval, synced_at) \
         VALUES ($1, 'pro', 1, 'sub_annual_dedup_d10', $2, false, 'year', now()) \
         ON CONFLICT (org_id) DO UPDATE \
         SET plan = 'pro', stripe_subscription_id = 'sub_annual_dedup_d10', \
             monthly_allowance_qcr = $2, cancel_at_period_end = false, \
             billing_interval = 'year', synced_at = now()",
    )
    .bind(org_id)
    .bind(allowance_qcr)
    .execute(&pool)
    .await
    .expect("seed annual entitlements");

    // Use a fixed past timestamp so both attempts share the same anchor_ts value.
    sqlx::query(
        "INSERT INTO org_credit_balances \
         (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at, updated_at) \
         VALUES ($1, 0, 0, '2026-01-01 00:00:00+00'::timestamptz, now()) \
         ON CONFLICT (org_id) DO UPDATE \
         SET monthly_remaining_qcr = 0, \
             monthly_reset_at = '2026-01-01 00:00:00+00'::timestamptz, \
             updated_at = now()",
    )
    .bind(org_id)
    .execute(&pool)
    .await
    .expect("seed stale balance with fixed anchor");

    // First renewal — must grant credits.
    let mut tx1 = storage.begin_in_org(org_id).await.expect("begin tx1");
    let renewed1 = storage
        .billing()
        .lazy_apply_monthly_renewal_in_tx(&mut tx1, org_id)
        .await
        .expect("first renewal must not error");
    tx1.commit().await.expect("commit tx1");
    assert!(renewed1, "D10: first renewal must return true");

    // Reset monthly_reset_at to the SAME fixed anchor to simulate a concurrent
    // second request that read the same anchor_ts before tx1 committed.
    sqlx::query(
        "UPDATE org_credit_balances \
         SET monthly_reset_at = '2026-01-01 00:00:00+00'::timestamptz \
         WHERE org_id = $1",
    )
    .bind(org_id)
    .execute(&pool)
    .await
    .expect("reset anchor to same value");

    // Second renewal with the same anchor timestamp must be blocked by the dedup key.
    let mut tx2 = storage.begin_in_org(org_id).await.expect("begin tx2");
    let renewed2 = storage
        .billing()
        .lazy_apply_monthly_renewal_in_tx(&mut tx2, org_id)
        .await
        .expect("second renewal must not error");
    tx2.commit().await.expect("commit tx2");

    assert!(
        !renewed2,
        "D10: second renewal with same anchor must be blocked by anchor-based dedup key"
    );

    let balance: Option<i32> = sqlx::query_scalar(
        "SELECT monthly_remaining_qcr FROM org_credit_balances WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_optional(&pool)
    .await
    .expect("balance query");
    assert_eq!(
        balance,
        Some(allowance_qcr),
        "D10: balance must equal one allowance after two attempts with same anchor"
    );
}

// ---------------------------------------------------------------------------
// D11 — resolve_org_by_stripe_customer accessible without RLS context
// ---------------------------------------------------------------------------

/// D11: The SECURITY DEFINER function `resolve_org_by_stripe_customer` must
/// be callable by the `credits_rls_app` role without the `app.org` GUC being
/// set.  This is required by the webhook handler before any per-org tx opens.
#[sqlx::test(migrations = "./migrations")]
async fn d11_resolve_org_by_stripe_customer_accessible_without_rls_context(pool: PgPool) {
    ensure_credits_roles(&pool).await;

    let opts = (*pool.connect_options()).clone();
    let restricted_pool = sqlx::pool::PoolOptions::<sqlx::Postgres>::new()
        .max_connections(2)
        .after_connect(|conn, _| {
            Box::pin(async move {
                conn.execute(format!("SET ROLE {CREDITS_APP_ROLE}").as_str())
                    .await?;
                Ok(())
            })
        })
        .connect_with(opts)
        .await
        .expect("build restricted pool");

    // No app.org GUC — SECURITY DEFINER function must bypass RLS and return NULL
    // for a nonexistent customer without raising an error.
    let result: Option<Uuid> =
        sqlx::query_scalar("SELECT resolve_org_by_stripe_customer('cus_nonexistent_d11')")
            .fetch_one(&restricted_pool)
            .await
            .expect("D11: resolve_org_by_stripe_customer must work without app.org GUC");

    assert!(
        result.is_none(),
        "D11: unknown customer must return NULL from SECURITY DEFINER function"
    );
}

// ---------------------------------------------------------------------------
// D10 (c) — cancel_at_period_end=true but period still active still renews
// ---------------------------------------------------------------------------

/// D10 (c): When `cancel_at_period_end = true` but `current_period_end` is in
/// the future (i.e., the period has NOT yet ended), `lazy_apply_monthly_renewal_in_tx`
/// must still grant monthly credits to the customer.  Regression for the bug
/// where the function returned `Ok(false)` unconditionally in this branch,
/// skipping the annual renewal logic entirely.
#[sqlx::test(migrations = "./migrations")]
async fn d10_annual_cancel_at_period_end_still_renews_while_period_active(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;
    let allowance_qcr: i32 = 800;

    // Annual subscription with cancellation scheduled but period NOT yet over.
    sqlx::query(
        "INSERT INTO org_entitlements \
         (org_id, plan, seat_count, stripe_subscription_id, monthly_allowance_qcr, \
          cancel_at_period_end, current_period_end, billing_interval, synced_at) \
         VALUES ($1, 'pro', 1, 'sub_d10_cancel_sched', $2, true, \
                 now() + INTERVAL '6 months', 'year', now()) \
         ON CONFLICT (org_id) DO UPDATE \
         SET plan = 'pro', stripe_subscription_id = 'sub_d10_cancel_sched', \
             monthly_allowance_qcr = $2, cancel_at_period_end = true, \
             current_period_end = now() + INTERVAL '6 months', \
             billing_interval = 'year', synced_at = now()",
    )
    .bind(org_id)
    .bind(allowance_qcr)
    .execute(&pool)
    .await
    .expect("seed annual cancel-scheduled entitlements");

    // Stale credit balance — renewal is due (last reset was 2 months ago).
    sqlx::query(
        "INSERT INTO org_credit_balances \
         (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at, updated_at) \
         VALUES ($1, 0, 0, now() - INTERVAL '2 months', now()) \
         ON CONFLICT (org_id) DO UPDATE \
         SET monthly_remaining_qcr = 0, \
             monthly_reset_at = now() - INTERVAL '2 months', \
             updated_at = now()",
    )
    .bind(org_id)
    .execute(&pool)
    .await
    .expect("seed stale balance for cancel-scheduled org");

    let mut tx = storage.begin_in_org(org_id).await.expect("begin_in_org");
    let renewed = storage
        .billing()
        .lazy_apply_monthly_renewal_in_tx(&mut tx, org_id)
        .await
        .expect("D10(c): renewal must not error");
    tx.commit().await.expect("commit");

    assert!(
        renewed,
        "D10(c): annual subscription with cancel_at_period_end=true but active period \
         must still grant monthly credits"
    );

    let balance: Option<i32> = sqlx::query_scalar(
        "SELECT monthly_remaining_qcr FROM org_credit_balances WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_optional(&pool)
    .await
    .expect("balance query");
    assert_eq!(
        balance,
        Some(allowance_qcr),
        "D10(c): monthly credits must be granted even when cancellation is scheduled"
    );
}

// ---------------------------------------------------------------------------
// D12 — verify_project_org fails closed
// ---------------------------------------------------------------------------

/// D12: `BillingRepo::verify_project_org` must fail CLOSED — a project that
/// does not exist in the DB must return `false`, not an error or a panic.
#[sqlx::test(migrations = "./migrations")]
async fn d12_verify_project_org_fails_closed(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;

    let fake_project_id = Uuid::new_v4();
    let result = storage
        .billing()
        .verify_project_org(fake_project_id, org_id)
        .await
        .expect("verify_project_org must not error for missing project");

    assert!(
        !result,
        "D12: missing project must return false (fail closed)"
    );
}

// ---------------------------------------------------------------------------
// Story 60.3 PM-fix Defect 1 — pending-refund staleness filter
// ---------------------------------------------------------------------------

/// Story 60.3 Defect 1: `list_pending_refunds` with a 600 s cutoff must
/// NOT return rows whose `created_at` is now() (in-flight), but MUST return
/// rows that are older than the cutoff.
#[sqlx::test(migrations = "./migrations")]
async fn story_60_3_d1_pending_refund_staleness_filter(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;
    let credits = storage.credits();

    // Grant monthly credits so the balance row exists.
    credits
        .grant_monthly_credits(org_id, 1000, chrono::Utc::now(), None)
        .await
        .expect("grant monthly credits");

    // Insert a pending_refund row with created_at = now() (simulates an
    // in-flight LLM run).
    sqlx::query(
        "INSERT INTO pending_refunds (org_id, ref_id, monthly_qcr, topup_qcr, created_at) \
         VALUES ($1, 'ref-fresh', 10, 0, now())",
    )
    .bind(org_id)
    .execute(&pool)
    .await
    .expect("insert fresh pending_refund");

    // Insert a pending_refund row that is 15 minutes old (simulates a crashed run).
    sqlx::query(
        "INSERT INTO pending_refunds (org_id, ref_id, monthly_qcr, topup_qcr, created_at) \
         VALUES ($1, 'ref-stale', 10, 0, now() - INTERVAL '15 minutes')",
    )
    .bind(org_id)
    .execute(&pool)
    .await
    .expect("insert stale pending_refund");

    // With 600 s cutoff only the stale row is returned.
    let rows = credits
        .list_pending_refunds(org_id, 600)
        .await
        .expect("list_pending_refunds");

    let ref_ids: Vec<&str> = rows.iter().map(|r| r.ref_id.as_str()).collect();
    assert!(
        !ref_ids.contains(&"ref-fresh"),
        "fresh row must NOT be returned with 600 s cutoff; got {ref_ids:?}"
    );
    assert!(
        ref_ids.contains(&"ref-stale"),
        "stale (15 min old) row MUST be returned; got {ref_ids:?}"
    );

    // With 0 s cutoff (all rows match) both rows are returned.
    let all_rows = credits
        .list_pending_refunds(org_id, 0)
        .await
        .expect("list_pending_refunds(0)");
    assert_eq!(all_rows.len(), 2, "both rows returned with 0 s cutoff");
}

// ---------------------------------------------------------------------------
// Story 60.3 Defect 6 — Enterprise threshold signal deduplication
// ---------------------------------------------------------------------------

/// Story 60.3 Defect 6: `signal_threshold_once` correctly deduplicates
/// consecutive threshold signals for Enterprise orgs. The first call returns
/// `true` (signal was new); subsequent calls for the same period + threshold
/// return `false` (already fired, deduplication working).
///
/// This validates the underlying storage contract that `maybe_signal_thresholds`
/// relies on for Enterprise orgs that have a custom `monthly_allowance_qcr`.
#[sqlx::test(migrations = "./migrations")]
async fn story_60_3_d6_enterprise_threshold_signal_deduplicates(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    let org_id = seed_org(&pool).await;
    let credits = storage.credits();

    // Grant monthly credits so the balance row exists.
    credits
        .grant_monthly_credits(org_id, 1000, chrono::Utc::now(), None)
        .await
        .expect("grant monthly credits");

    let period = chrono::Utc::now().format("%Y-%m").to_string();

    // First call for 80% → true (new signal).
    let first_80 = credits
        .signal_threshold_once(org_id, &period, 80)
        .await
        .expect("signal_threshold_once 80 (first)");
    assert!(
        first_80,
        "D6: first 80% signal for a new period must return true"
    );

    // Second call for 80% (same period) → false (deduplicated).
    let second_80 = credits
        .signal_threshold_once(org_id, &period, 80)
        .await
        .expect("signal_threshold_once 80 (second)");
    assert!(
        !second_80,
        "D6: repeated 80% signal in same period must return false (deduplicated)"
    );

    // First call for 100% → true (new signal for different threshold).
    let first_100 = credits
        .signal_threshold_once(org_id, &period, 100)
        .await
        .expect("signal_threshold_once 100 (first)");
    assert!(
        first_100,
        "D6: first 100% signal for a new period must return true"
    );

    // Second call for 100% → false (deduplicated).
    let second_100 = credits
        .signal_threshold_once(org_id, &period, 100)
        .await
        .expect("signal_threshold_once 100 (second)");
    assert!(
        !second_100,
        "D6: repeated 100% signal in same period must return false (deduplicated)"
    );

    // After clearing the 80% signal, the next call for 80% fires again.
    credits
        .clear_threshold_signal(org_id, &period, 80)
        .await
        .expect("clear_threshold_signal 80");
    let after_clear = credits
        .signal_threshold_once(org_id, &period, 80)
        .await
        .expect("signal_threshold_once 80 (after clear)");
    assert!(
        after_clear,
        "D6: after clearing, the 80% signal must fire again"
    );
}
