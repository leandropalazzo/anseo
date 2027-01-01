//! Story 65.3 — `CreditsRepo::adjust_credits_atomic`.
//!
//! `admin` is the superuser pool of the sqlx harness; it only seeds and
//! inspects. Every adjustment runs through `restricted`, whose connections act
//! as a NOSUPERUSER NOBYPASSRLS role.

use anseo_storage::repositories::billing::BillingRepo;
use anseo_storage::repositories::credits::{
    Adjustment, AdjustmentOutcome, AdjustmentRequest, CreditBucket, CreditError, CreditsRepo,
    TopupPack,
};
use sqlx::postgres::PgPoolOptions;
use sqlx::{Executor, PgPool};
use uuid::Uuid;

const ROLE: &str = "manual_adjustments_app";

async fn restricted(admin: &PgPool) -> PgPool {
    admin
        .execute(
            format!(
                "DO $$ BEGIN CREATE ROLE {ROLE} NOLOGIN NOSUPERUSER NOBYPASSRLS; \
                 EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END $$; \
                 GRANT USAGE ON SCHEMA public TO {ROLE}; \
                 GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {ROLE}; \
                 GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO {ROLE}"
            )
            .as_str(),
        )
        .await
        .expect("runtime role");
    let pool = PgPoolOptions::new()
        .max_connections(12)
        .after_connect(|conn, _| {
            Box::pin(async move {
                conn.execute(format!("SET ROLE {ROLE}").as_str())
                    .await
                    .map(|_| ())
            })
        })
        .connect_with((*admin.connect_options()).clone())
        .await
        .expect("restricted pool");
    let flags: (bool, bool) =
        sqlx::query_as("SELECT rolsuper, rolbypassrls FROM pg_roles WHERE rolname = current_user")
            .fetch_one(&pool)
            .await
            .expect("role");
    assert_eq!(flags, (false, false));
    pool
}

async fn org(admin: &PgPool) -> Uuid {
    sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ($1, $1) RETURNING id")
        .bind(format!("org-{}", Uuid::new_v4().simple()))
        .fetch_one(admin)
        .await
        .expect("org")
}

fn request<'r>(
    org_id: Uuid,
    bucket: CreditBucket,
    delta_qcr: i32,
    key: &'r str,
) -> AdjustmentRequest<'r> {
    AdjustmentRequest {
        org_id,
        delta_qcr,
        bucket,
        reason: "billing incident 12",
        idempotency_key: key,
        actor: "ops@console",
    }
}

fn applied(outcome: AdjustmentOutcome) -> Adjustment {
    match outcome {
        AdjustmentOutcome::Applied(a) => a,
        other => panic!("expected a first application, got {other:?}"),
    }
}

/// Everything an adjustment may write, as the database holds it.
type Books = (
    Vec<(i32, i32)>,
    Vec<(i32, String, String, Option<String>, Option<Uuid>)>,
    Vec<(Uuid, i32)>,
    i64,
);

async fn books(admin: &PgPool, org_id: Uuid) -> Books {
    let balance = sqlx::query_as(
        "SELECT monthly_remaining_qcr, topup_remaining_qcr FROM org_credit_balances WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_all(admin)
    .await
    .expect("balance");
    let ledger = sqlx::query_as(
        "SELECT delta_qcr, bucket, reason, ref_id, topup_allocation_id FROM credit_ledger \
         WHERE org_id = $1 ORDER BY created_at, id",
    )
    .bind(org_id)
    .fetch_all(admin)
    .await
    .expect("ledger");
    let allocations = sqlx::query_as(
        "SELECT id, remaining_qcr FROM topup_allocations WHERE org_id = $1 ORDER BY expires_at, id",
    )
    .bind(org_id)
    .fetch_all(admin)
    .await
    .expect("allocations");
    let audits = sqlx::query_scalar("SELECT count(*) FROM org_audit_events WHERE org_id = $1")
        .bind(org_id)
        .fetch_one(admin)
        .await
        .expect("audits");
    (balance, ledger, allocations, audits)
}

#[sqlx::test(migrations = "./migrations")]
async fn an_adjustment_writes_one_ledger_row_and_one_audit_event(admin: PgPool) {
    let pool = restricted(&admin).await;
    let credits = CreditsRepo::new(&pool);
    let org_id = org(&admin).await;

    // No balance row yet: a credit creates it, as a grant does.
    let first = applied(
        credits
            .adjust_credits_atomic(request(org_id, CreditBucket::Monthly, 10, " key-1 "))
            .await
            .expect("credit"),
    );
    assert_eq!(
        (first.monthly_remaining_qcr, first.topup_remaining_qcr),
        (10, 0)
    );
    assert_eq!(first.idempotency_key, "key-1");
    let second = applied(
        credits
            .adjust_credits_atomic(request(org_id, CreditBucket::Monthly, -10, "key-2"))
            .await
            .expect("down to exactly zero is allowed"),
    );
    assert_eq!(second.monthly_remaining_qcr, 0);

    let (balance, ledger, _, audits) = books(&admin, org_id).await;
    assert_eq!(balance, [(0, 0)]);
    let row = |delta: i32, key: &str| {
        (
            delta,
            "monthly".to_string(),
            "manual_adjustment".to_string(),
            Some(key.to_string()),
            None,
        )
    };
    assert_eq!(ledger, [row(10, "key-1"), row(-10, "key-2")]);
    assert_eq!(audits, 2);
    let audit: (String, String, String, serde_json::Value) = sqlx::query_as(
        "SELECT actor_login, action, target, metadata FROM org_audit_events \
         WHERE org_id = $1 ORDER BY id LIMIT 1",
    )
    .bind(org_id)
    .fetch_one(&admin)
    .await
    .expect("audit");
    assert_eq!(audit.0, "ops@console");
    assert_eq!(audit.1, "operator.credits.adjusted");
    assert_eq!(audit.2, first.ledger_id.to_string());
    assert_eq!(
        audit.3,
        serde_json::json!({
            "delta_qcr": 10, "bucket": "monthly", "reason": "billing incident 12",
            "idempotency_key": "key-1", "monthly_remaining_qcr": 10, "topup_remaining_qcr": 0,
            "topup_allocations": [],
        })
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn a_bucket_never_goes_below_zero_and_a_refusal_writes_nothing(admin: PgPool) {
    let pool = restricted(&admin).await;
    let credits = CreditsRepo::new(&pool);
    let org_id = org(&admin).await;
    credits
        .grant_monthly_credits(org_id, 100, chrono::Utc::now(), None)
        .await
        .expect("grant");
    credits
        .grant_topup_credits(org_id, TopupPack::Boost750, None)
        .await
        .expect("top-up");
    // An expired allocation that is not swept yet must stay as it is.
    sqlx::query(
        "INSERT INTO topup_allocations (org_id, sku, credits_qcr, remaining_qcr, expires_at) \
         VALUES ($1, 'boost_750', 3000, 40, now() - interval '1 day')",
    )
    .bind(org_id)
    .execute(&admin)
    .await
    .expect("expired allocation");
    sqlx::query(
        "UPDATE org_credit_balances SET topup_remaining_qcr = topup_remaining_qcr + 40 \
         WHERE org_id = $1",
    )
    .bind(org_id)
    .execute(&admin)
    .await
    .expect("balance");
    let before = books(&admin, org_id).await;

    // The other bucket holds enough, and the expired 40 qcr do not count.
    for (bucket, delta, available) in [
        (CreditBucket::Monthly, -101, 100),
        (CreditBucket::Topup, -3_001, 3_000),
        (CreditBucket::Monthly, i32::MIN, 100),
    ] {
        let error = credits
            .adjust_credits_atomic(request(org_id, bucket, delta, "too-much"))
            .await
            .expect_err("below zero");
        assert!(
            matches!(error, CreditError::InsufficientCredits { available_qcr, .. }
                     if available_qcr == available),
            "{error:?}"
        );
    }
    for (bad, expected) in [
        (
            request(org_id, CreditBucket::Monthly, 0, "k"),
            "InvalidAmount",
        ),
        (
            request(org_id, CreditBucket::Topup, 1, "k"),
            "TopupCreditUnsupported",
        ),
        (
            request(org_id, CreditBucket::Monthly, i32::MAX, "k"),
            "Overflow",
        ),
        (
            request(org_id, CreditBucket::Topup, i32::MIN, "k"),
            "Overflow",
        ),
        (
            request(org_id, CreditBucket::Monthly, 1, " \t"),
            "BlankAdjustmentField",
        ),
        (
            AdjustmentRequest {
                reason: " ",
                ..request(org_id, CreditBucket::Monthly, 1, "k")
            },
            "BlankAdjustmentField",
        ),
        (
            AdjustmentRequest {
                actor: "",
                ..request(org_id, CreditBucket::Monthly, 1, "k")
            },
            "BlankAdjustmentField",
        ),
        (
            request(Uuid::new_v4(), CreditBucket::Monthly, 1, "k"),
            "UnknownOrganization",
        ),
    ] {
        let error = credits
            .adjust_credits_atomic(bad)
            .await
            .expect_err(expected);
        assert_eq!(format!("{error:?}"), expected);
    }
    assert_eq!(books(&admin, org_id).await, before);

    // An organization without a balance row holds nothing and gets no row.
    let empty = org(&admin).await;
    let error = credits
        .adjust_credits_atomic(request(empty, CreditBucket::Monthly, -1, "k"))
        .await
        .expect_err("nothing to take");
    assert!(matches!(
        error,
        CreditError::InsufficientCredits {
            available_qcr: 0,
            ..
        }
    ));
    assert_eq!(books(&admin, empty).await, (vec![], vec![], vec![], 0));
}

/// A Pro subscription, renewed every `interval`, whose credits never arrived:
/// there is no balance row.
async fn subscribe(admin: &PgPool, org_id: Uuid, interval: &str) {
    sqlx::query(
        "INSERT INTO org_entitlements \
         (org_id, plan, seat_count, stripe_subscription_id, monthly_allowance_qcr, \
          billing_interval, synced_at) \
         VALUES ($1, 'pro', 1, 'sub_' || $1::text, 16800, $2, now())",
    )
    .bind(org_id)
    .bind(interval)
    .execute(admin)
    .await
    .expect("entitlement");
}

async fn renew(pool: &PgPool, org_id: Uuid) -> bool {
    let mut tx = pool.begin().await.expect("tx");
    sqlx::query("SELECT set_config('app.org', $1, true)")
        .bind(org_id.to_string())
        .execute(&mut *tx)
        .await
        .expect("scope");
    let renewed = BillingRepo::new(pool)
        .lazy_apply_monthly_renewal_in_tx(&mut tx, org_id)
        .await
        .expect("renewal");
    tx.commit().await.expect("commit");
    renewed
}

/// The balance row an adjustment creates is not due for a renewal: neither the
/// adjustment nor what follows it grants the plan's allowance.
#[sqlx::test(migrations = "./migrations")]
async fn an_adjustment_without_a_balance_row_grants_only_itself(admin: PgPool) {
    let pool = restricted(&admin).await;
    let credits = CreditsRepo::new(&pool);
    for interval in ["year", "month"] {
        let org_id = org(&admin).await;
        subscribe(&admin, org_id, interval).await;

        // A debit finds nothing, is refused and creates no row.
        let error = credits
            .adjust_credits_atomic(request(org_id, CreditBucket::Monthly, -1, "debit"))
            .await
            .expect_err("nothing to take");
        assert!(
            matches!(
                error,
                CreditError::InsufficientCredits {
                    available_qcr: 0,
                    ..
                }
            ),
            "{interval}: {error:?}"
        );
        assert_eq!(books(&admin, org_id).await, (vec![], vec![], vec![], 0));

        let adjustment = applied(
            credits
                .adjust_credits_atomic(request(org_id, CreditBucket::Monthly, 8, "credit"))
                .await
                .expect("credit"),
        );
        assert_eq!(adjustment.monthly_remaining_qcr, 8, "{interval}");
        let expected = (
            vec![(8, 0)],
            vec![(
                8,
                "monthly".to_string(),
                "manual_adjustment".to_string(),
                Some("credit".to_string()),
                None,
            )],
            vec![],
            1,
        );
        assert_eq!(books(&admin, org_id).await, expected, "{interval}");

        let error = credits
            .debit_credits_atomic(org_id, 9, None, None)
            .await
            .expect_err("only 8 qcr are there");
        assert!(
            matches!(
                error,
                CreditError::InsufficientCredits {
                    available_qcr: 8,
                    ..
                }
            ),
            "{interval}: {error:?}"
        );
        assert!(!renew(&pool, org_id).await, "{interval}");
        assert_eq!(books(&admin, org_id).await, expected, "{interval}");
    }
}

/// What is due on an existing balance row is booked before the adjustment, and
/// is not booked when the adjustment is refused.
#[sqlx::test(migrations = "./migrations")]
async fn a_due_renewal_or_cancellation_comes_before_the_adjustment(admin: PgPool) {
    let pool = restricted(&admin).await;
    let credits = CreditsRepo::new(&pool);
    for (canceled, booked, base) in [
        (false, (16_750, "monthly_grant"), 16_800),
        (true, (-50, "subscription_canceled"), 0),
    ] {
        let org_id = org(&admin).await;
        subscribe(&admin, org_id, "year").await;
        if canceled {
            sqlx::query(
                "UPDATE org_entitlements SET cancel_at_period_end = true, \
                 current_period_end = now() - interval '1 hour' WHERE org_id = $1",
            )
            .bind(org_id)
            .execute(&admin)
            .await
            .expect("cancellation");
        }
        sqlx::query(
            "INSERT INTO org_credit_balances \
             (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at) \
             VALUES ($1, 50, 0, now() - interval '1 hour')",
        )
        .bind(org_id)
        .execute(&admin)
        .await
        .expect("balance");
        let before = books(&admin, org_id).await;

        credits
            .adjust_credits_atomic(request(org_id, CreditBucket::Monthly, -16_801, "k"))
            .await
            .expect_err("below zero");
        assert_eq!(books(&admin, org_id).await, before);

        let adjustment = applied(
            credits
                .adjust_credits_atomic(request(org_id, CreditBucket::Monthly, 8, "k"))
                .await
                .expect("credit"),
        );
        assert_eq!(adjustment.monthly_remaining_qcr, base + 8);
        let (balance, ledger, _, _) = books(&admin, org_id).await;
        assert_eq!(balance, [(base + 8, 0)]);
        let mut rows: Vec<_> = ledger.iter().map(|r| (r.0, r.2.as_str())).collect();
        rows.sort_unstable();
        let mut expected = [booked, (8, "manual_adjustment")];
        expected.sort_unstable();
        assert_eq!(rows, expected);
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn the_same_key_returns_the_first_result(admin: PgPool) {
    let pool = restricted(&admin).await;
    let credits = CreditsRepo::new(&pool);
    let org_id = org(&admin).await;
    credits
        .grant_monthly_credits(org_id, 30, chrono::Utc::now(), None)
        .await
        .expect("grant");
    let drain = request(org_id, CreditBucket::Monthly, -30, "drain");
    let first = applied(credits.adjust_credits_atomic(drain).await.expect("drain"));
    credits
        .adjust_credits_atomic(request(org_id, CreditBucket::Monthly, 4, "later"))
        .await
        .expect("later change");
    let before = books(&admin, org_id).await;

    // The balance has changed since and no longer covers 30 qcr; another
    // operator repeats the request. The first result comes back.
    let again = credits
        .adjust_credits_atomic(AdjustmentRequest {
            actor: "someone else",
            ..drain
        })
        .await
        .expect("repeat");
    assert_eq!(again, AdjustmentOutcome::Replayed(first));
    for different in [
        AdjustmentRequest {
            delta_qcr: -29,
            ..drain
        },
        AdjustmentRequest {
            bucket: CreditBucket::Topup,
            delta_qcr: -30,
            ..drain
        },
        AdjustmentRequest {
            reason: "another reason",
            ..drain
        },
    ] {
        let error = credits
            .adjust_credits_atomic(different)
            .await
            .expect_err("other body");
        assert!(
            matches!(error, CreditError::IdempotencyKeyConflict),
            "{error:?}"
        );
    }
    assert_eq!(books(&admin, org_id).await, before);

    // A key belongs to its organization.
    let other = org(&admin).await;
    applied(
        credits
            .adjust_credits_atomic(request(other, CreditBucket::Monthly, 5, "drain"))
            .await
            .expect("same key elsewhere"),
    );
    assert_eq!(books(&admin, org_id).await, before);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_topup_debit_consumes_allocations_like_a_run_debit(admin: PgPool) {
    let pool = restricted(&admin).await;
    let credits = CreditsRepo::new(&pool);
    let org_id = org(&admin).await;
    let allocation = |remaining: i32, days: i32| {
        let admin = admin.clone();
        async move {
            sqlx::query_scalar::<_, Uuid>(
                "INSERT INTO topup_allocations (org_id, sku, credits_qcr, remaining_qcr, expires_at) \
                 VALUES ($1, 'boost_750', 3000, $2, now() + make_interval(days => $3)) RETURNING id",
            )
            .bind(org_id)
            .bind(remaining)
            .bind(days)
            .fetch_one(&admin)
            .await
            .expect("allocation")
        }
    };
    let late = allocation(50, 60).await;
    let soon = allocation(20, 5).await;
    let expired = allocation(7, -1).await;
    // 3 qcr belong to no allocation, as in balances older than allocations.
    sqlx::query(
        "INSERT INTO org_credit_balances \
         (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at) \
         VALUES ($1, 9, 80, now())",
    )
    .bind(org_id)
    .execute(&admin)
    .await
    .expect("balance");

    let adjust = |delta: i32, key: &'static str| {
        let credits = credits.clone();
        async move {
            applied(
                credits
                    .adjust_credits_atomic(request(org_id, CreditBucket::Topup, delta, key))
                    .await
                    .expect(key),
            )
        }
    };
    let remaining = |books: &Books| books.2.iter().map(|(_, left)| *left).collect::<Vec<_>>();

    // One allocation covers it, so the ledger row names that allocation. The
    // expired 7 qcr are swept first, as before any debit.
    let first = adjust(-5, "one").await;
    assert_eq!(
        (first.monthly_remaining_qcr, first.topup_remaining_qcr),
        (9, 68)
    );
    let state = books(&admin, org_id).await;
    assert_eq!(remaining(&state), [0, 15, 50]);
    let adjustments = |books: &Books| {
        books
            .1
            .iter()
            .filter(|row| row.2 == "manual_adjustment")
            .map(|row| (row.0, row.4))
            .collect::<Vec<_>>()
    };
    assert_eq!(adjustments(&state), [(-5, Some(soon))]);
    assert!(state
        .1
        .iter()
        .any(|r| r.0 == -7 && r.2 == "topup_expiry" && r.4 == Some(expired)));

    // Two allocations: still one ledger row; the audit event lists both.
    assert_eq!(adjust(-25, "two").await.topup_remaining_qcr, 43);
    let state = books(&admin, org_id).await;
    assert_eq!(remaining(&state), [0, 0, 40]);
    assert_eq!(adjustments(&state), [(-5, Some(soon)), (-25, None)]);
    let used: serde_json::Value = sqlx::query_scalar(
        "SELECT metadata->'topup_allocations' FROM org_audit_events \
         WHERE org_id = $1 AND metadata->>'idempotency_key' = 'two'",
    )
    .bind(org_id)
    .fetch_one(&admin)
    .await
    .expect("audit");
    assert_eq!(
        used,
        serde_json::json!([
            { "allocation_id": soon, "delta_qcr": -15 },
            { "allocation_id": late, "delta_qcr": -10 },
        ])
    );

    // The rest, including what no allocation covers.
    assert_eq!(adjust(-43, "rest").await.topup_remaining_qcr, 0);
    let state = books(&admin, org_id).await;
    assert_eq!(remaining(&state), [0, 0, 0]);
    assert_eq!(state.0, [(9, 0)]);
}

/// Real parallel tasks on separate connections.
#[sqlx::test(migrations = "./migrations")]
async fn concurrent_requests_with_one_key_apply_once(admin: PgPool) {
    let pool = restricted(&admin).await;
    let race = |org_id: Uuid, delta: i32, keys: Vec<String>| {
        let pool = pool.clone();
        async move {
            let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(keys.len()));
            let tasks: Vec<_> = keys
                .into_iter()
                .map(|key| {
                    let (pool, barrier) = (pool.clone(), barrier.clone());
                    tokio::spawn(async move {
                        barrier.wait().await;
                        CreditsRepo::new(&pool)
                            .adjust_credits_atomic(request(
                                org_id,
                                CreditBucket::Monthly,
                                delta,
                                &key,
                            ))
                            .await
                    })
                })
                .collect();
            let mut results = Vec::new();
            for task in tasks {
                results.push(task.await.expect("task"));
            }
            results
        }
    };

    // No balance row exists, so the requests also race to create it.
    let org_id = org(&admin).await;
    let results = race(org_id, 8, vec!["same".to_string(); 24]).await;
    let first = results
        .iter()
        .filter_map(|r| match r {
            Ok(AdjustmentOutcome::Applied(a)) => Some(a.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(first.len(), 1, "{results:?}");
    assert_eq!(
        results
            .iter()
            .filter(|r| matches!(r, Ok(AdjustmentOutcome::Replayed(a)) if *a == first[0]))
            .count(),
        23
    );
    let (balance, ledger, _, audits) = books(&admin, org_id).await;
    assert_eq!((balance, ledger.len(), audits), (vec![(8, 0)], 1, 1));

    // Different keys: as many as the balance covers, never below zero.
    let results = race(org_id, -3, (0..12).map(|i| format!("debit-{i}")).collect()).await;
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 2);
    assert!(results.iter().all(|r| matches!(
        r,
        Ok(AdjustmentOutcome::Applied(_)) | Err(CreditError::InsufficientCredits { .. })
    )));
    assert_eq!(books(&admin, org_id).await.0, [(2, 0)]);
}

/// The database itself refuses a second row for one key, whoever writes it.
#[sqlx::test(migrations = "./migrations")]
async fn the_key_is_unique_in_the_database_for_adjustments_only(admin: PgPool) {
    let org_id = org(&admin).await;
    let insert = |reason: &'static str| {
        sqlx::query(
            "INSERT INTO credit_ledger (org_id, delta_qcr, bucket, reason, ref_id) \
             VALUES ($1, 1, 'monthly', $2, 'k')",
        )
        .bind(org_id)
        .bind(reason)
        .execute(&admin)
    };
    insert("manual_adjustment").await.expect("first");
    let error = insert("manual_adjustment").await.expect_err("second");
    assert_eq!(
        error.as_database_error().and_then(|e| e.constraint()),
        Some("credit_ledger_manual_adjustment_key_idx")
    );
    insert("debit").await.expect("other reasons are unaffected");
    insert("debit")
        .await
        .expect("other reasons may repeat a ref_id");
}
