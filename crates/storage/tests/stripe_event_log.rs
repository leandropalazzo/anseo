//! Story 65.3 — access rules and bookkeeping of the Stripe event log.
//!
//! `admin` is the superuser pool of the sqlx harness. The repository runs
//! through pools whose connections act as a NOSUPERUSER NOBYPASSRLS role.

use anseo_storage::repositories::stripe_event_log::{
    AttemptResult, EventOutcome, EventSource, LoggedEvent, StripeEventFilter, StripeEventLogRepo,
    StripeEventRow,
};
use sqlx::postgres::PgPoolOptions;
use sqlx::{Executor, PgPool};
use uuid::Uuid;

const ROLE: &str = "stripe_event_log_app";
const TABLES: [&str; 2] = ["stripe_event_log", "stripe_event_attempts"];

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
    // One connection, so a leaked setting would be visible to the next caller.
    let pool = PgPoolOptions::new()
        .max_connections(1)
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

fn event(id: &str, event_type: &str, source: EventSource) -> LoggedEvent {
    LoggedEvent {
        event_id: id.to_string(),
        event_type: event_type.to_string(),
        payload: serde_json::json!({ "id": id, "type": event_type }),
        replayable: true,
        source,
    }
}

fn result(
    outcome: EventOutcome,
    reason: Option<&'static str>,
    org_id: Option<Uuid>,
) -> AttemptResult {
    AttemptResult {
        outcome,
        failure_reason: reason,
        org_id,
    }
}

async fn row(log: &StripeEventLogRepo<'_>, id: &str) -> StripeEventRow {
    log.get(id).await.expect("get").expect("row")
}

#[sqlx::test(migrations = "./migrations")]
async fn only_the_repository_can_reach_the_log(admin: PgPool) {
    let pool = restricted(&admin).await;
    let log = StripeEventLogRepo::new(&pool);
    let org_id: Uuid = sqlx::query_scalar("SELECT id FROM organizations LIMIT 1")
        .fetch_one(&admin)
        .await
        .expect("org");
    log.record_delivery(
        &event("evt_1", "invoice.paid", EventSource::Global),
        result(EventOutcome::Processed, None, Some(org_id)),
    )
    .await
    .expect("the repository writes as the restricted role");
    assert_eq!(row(&log, "evt_1").await.org_id, Some(org_id));

    for table in TABLES {
        let (enabled, forced): (bool, bool) = sqlx::query_as(
            "SELECT relrowsecurity, relforcerowsecurity FROM pg_class WHERE oid = $1::regclass",
        )
        .bind(table)
        .fetch_one(&admin)
        .await
        .expect("catalog");
        assert!(enabled && forced, "{table}");
    }

    // Row security also binds the restricted role when it owns the tables.
    for owner in [false, true] {
        if owner {
            for table in TABLES {
                admin
                    .execute(format!("ALTER TABLE {table} OWNER TO {ROLE}").as_str())
                    .await
                    .expect("owner");
            }
        }
        // Unscoped, then as the very tenant the event belongs to.
        for scope in ["", org_id.to_string().as_str()] {
            let mut tx = pool.begin().await.expect("tx");
            sqlx::query("SELECT set_config('app.org', $1, true)")
                .bind(scope)
                .execute(&mut *tx)
                .await
                .expect("scope");
            for table in TABLES {
                let seen: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
                    .fetch_one(&mut *tx)
                    .await
                    .expect("count");
                assert_eq!(seen, 0, "{table}, scope {scope:?}, owner {owner}");
            }
            let changed = sqlx::query("UPDATE stripe_event_log SET replay_count = 9")
                .execute(&mut *tx)
                .await
                .expect("update");
            assert_eq!(changed.rows_affected(), 0);
            let error = sqlx::query(
                "INSERT INTO stripe_event_log \
                 (event_id, event_type, org_id, outcome, payload, replayable, source) \
                 VALUES ('evt_forged', 'invoice.paid', $1, 'processed', '{}', true, 'global')",
            )
            .bind(org_id)
            .execute(&mut *tx)
            .await
            .expect_err("a tenant cannot write the log");
            assert!(error.to_string().contains("row-level security"), "{error}");
        }
    }
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM stripe_event_log")
        .fetch_one(&admin)
        .await
        .expect("rows");
    assert_eq!(rows, 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn later_attempts_never_hide_an_applied_event(admin: PgPool) {
    use EventOutcome::*;
    let pool = restricted(&admin).await;
    let log = StripeEventLogRepo::new(&pool);
    for (n, (outcomes, expected)) in [
        (vec![Processed, Duplicate, Failed], Processed),
        (vec![IgnoredStale, Duplicate], IgnoredStale),
        (vec![Failed, Failed, Processed], Processed),
        (vec![Failed, Duplicate], Duplicate),
        // The log missed the first delivery; a late result still arrives.
        (vec![Duplicate, Failed], Duplicate),
        (vec![Duplicate, Processed], Processed),
        (vec![Failed, IgnoredUnhandled], IgnoredUnhandled),
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("evt_{n}");
        let duplicates = outcomes.iter().filter(|o| **o == Duplicate).count();
        for outcome in &outcomes {
            let reason = (*outcome == Failed).then_some("internal_error");
            log.record_delivery(
                &event(&id, "invoice.paid", EventSource::Global),
                result(*outcome, reason, None),
            )
            .await
            .expect("record");
        }
        let stored = row(&log, &id).await;
        assert_eq!(stored.outcome, expected.as_str(), "{outcomes:?}");
        assert_eq!(stored.failure_reason, None, "{outcomes:?}");
        assert_eq!(stored.duplicate_count as usize, duplicates, "{outcomes:?}");
        // Every attempt stays on record, newest first.
        let mut attempts: Vec<String> = log
            .attempts(&id, 50)
            .await
            .expect("attempts")
            .into_iter()
            .map(|a| a.outcome)
            .collect();
        attempts.reverse();
        let recorded: Vec<_> = outcomes.iter().map(|o| o.as_str()).collect();
        assert_eq!(attempts, recorded);
    }

    // An interrupted attempt stays visible as `received`.
    log.start_delivery(&event("evt_cut", "invoice.paid", EventSource::Global))
        .await
        .expect("start");
    assert_eq!(row(&log, "evt_cut").await.outcome, "received");
    let attempts = log.attempts("evt_cut", 50).await.expect("attempts");
    assert_eq!((attempts.len(), attempts[0].finished_at), (1, None));
}

#[sqlx::test(migrations = "./migrations")]
async fn a_replay_is_counted_first_and_audited_with_its_result(admin: PgPool) {
    let pool = restricted(&admin).await;
    let log = StripeEventLogRepo::new(&pool);
    let org_id: Uuid = sqlx::query_scalar("SELECT id FROM organizations LIMIT 1")
        .fetch_one(&admin)
        .await
        .expect("org");
    assert!(log
        .start_replay("evt_none", "ops", "why")
        .await
        .expect("unknown")
        .is_none());

    log.record_delivery(
        &event("evt_1", "invoice.paid", EventSource::Global),
        result(EventOutcome::Failed, Some("internal_error"), Some(org_id)),
    )
    .await
    .expect("record");
    let attempt = log
        .start_replay("evt_1", "ops", "fixed the price map")
        .await
        .expect("start")
        .expect("known event");
    assert_eq!(row(&log, "evt_1").await.replay_count, 1);
    log.finish_replay(attempt, result(EventOutcome::Processed, None, Some(org_id)))
        .await
        .expect("finish");

    let audit: (Uuid, String, String, String, serde_json::Value) = sqlx::query_as(
        "SELECT org_id, actor_login, action, target, metadata FROM org_audit_events",
    )
    .fetch_one(&admin)
    .await
    .expect("one audit event");
    assert_eq!(
        (
            audit.0,
            audit.1.as_str(),
            audit.2.as_str(),
            audit.3.as_str()
        ),
        (org_id, "ops", "operator.stripe_event.replayed", "evt_1")
    );
    assert_eq!(
        audit.4,
        serde_json::json!({
            "attempt_id": attempt, "event_id": "evt_1", "reason": "fixed the price map",
            "outcome": "processed", "failure_reason": null,
        })
    );

    // Metadata can name an organization that does not exist; the attempt is
    // then the only record of the replay.
    let attempt = log
        .start_replay("evt_1", "ops", "again")
        .await
        .expect("start")
        .expect("known");
    log.finish_replay(
        attempt,
        result(
            EventOutcome::Failed,
            Some("internal_error"),
            Some(Uuid::new_v4()),
        ),
    )
    .await
    .expect("finish without an organization to audit");

    // A finished attempt cannot be changed or removed, not even by a superuser.
    for statement in [
        "UPDATE stripe_event_attempts SET outcome = 'processed'",
        "DELETE FROM stripe_event_attempts",
        "TRUNCATE stripe_event_attempts",
    ] {
        let error = admin.execute(statement).await.expect_err(statement);
        assert!(
            error.to_string().contains("can only be finished"),
            "{error}"
        );
    }
    assert!(log
        .finish_replay(attempt, result(EventOutcome::Processed, None, None))
        .await
        .is_err());
}

#[sqlx::test(migrations = "./migrations")]
async fn the_list_filters_and_pages_in_a_stable_order(admin: PgPool) {
    let pool = restricted(&admin).await;
    let log = StripeEventLogRepo::new(&pool);
    let (org_a, org_b) = (Uuid::new_v4(), Uuid::new_v4());
    for (id, event_type, outcome, org_id) in [
        (
            "evt_a",
            "invoice.paid",
            EventOutcome::Processed,
            Some(org_a),
        ),
        ("evt_b", "invoice.paid", EventOutcome::Failed, Some(org_b)),
        (
            "evt_c",
            "customer.created",
            EventOutcome::IgnoredUnhandled,
            None,
        ),
        (
            "evt_d",
            "invoice.paid",
            EventOutcome::Processed,
            Some(org_a),
        ),
    ] {
        log.record_delivery(
            &event(id, event_type, EventSource::Global),
            result(outcome, None, org_id),
        )
        .await
        .expect("record");
    }
    log.record_delivery(
        &event("evt_a", "invoice.paid", EventSource::Global),
        result(EventOutcome::Duplicate, None, Some(org_a)),
    )
    .await
    .expect("duplicate");
    // evt_b and evt_c share a timestamp, so the id decides their order.
    for (id, at) in [("evt_a", 1), ("evt_b", 2), ("evt_c", 2), ("evt_d", 3)] {
        sqlx::query(
            "UPDATE stripe_event_log SET received_at = to_timestamp($2) WHERE event_id = $1",
        )
        .bind(id)
        .bind(f64::from(at))
        .execute(&admin)
        .await
        .expect("time");
    }
    let at = |secs: i64| chrono::DateTime::from_timestamp(secs, 0);
    let all = StripeEventFilter::default();
    for (filter, expected) in [
        (all.clone(), vec!["evt_d", "evt_c", "evt_b", "evt_a"]),
        (
            StripeEventFilter {
                event_type: Some("customer.created".into()),
                ..all.clone()
            },
            vec!["evt_c"],
        ),
        (
            StripeEventFilter {
                outcome: Some(EventOutcome::Processed),
                ..all.clone()
            },
            vec!["evt_d", "evt_a"],
        ),
        (
            StripeEventFilter {
                outcome: Some(EventOutcome::Duplicate),
                ..all.clone()
            },
            vec!["evt_a"],
        ),
        (
            StripeEventFilter {
                org_id: Some(org_b),
                ..all.clone()
            },
            vec!["evt_b"],
        ),
        (
            StripeEventFilter {
                from: at(2),
                to: at(3),
                ..all.clone()
            },
            vec!["evt_c", "evt_b"],
        ),
    ] {
        let rows = log.list(&filter, None, 50).await.expect("list");
        let ids: Vec<_> = rows.iter().map(|r| r.event_id.as_str()).collect();
        assert_eq!(ids, expected, "{filter:?}");
        let mut paged = Vec::new();
        let mut after: Option<StripeEventRow> = None;
        loop {
            let position = after.as_ref().map(|r| (r.received_at, r.event_id.as_str()));
            let page = log.list(&filter, position, 1).await.expect("page");
            let Some(last) = page.into_iter().next() else {
                break;
            };
            paged.push(last.event_id.clone());
            after = Some(last);
        }
        assert_eq!(paged, expected, "{filter:?}");
    }
}

/// `stripe_events` and `stripe_payment_dedup` keep their shape.
#[sqlx::test(migrations = "./migrations")]
async fn the_idempotency_tables_are_unchanged(admin: PgPool) {
    for (table, columns) in [
        ("stripe_events", "event_id,event_type,processed_at"),
        (
            "stripe_payment_dedup",
            "id,org_id,payment_key,processed_at,purchase_type",
        ),
    ] {
        let found: String = sqlx::query_scalar(
            "SELECT string_agg(column_name, ',' ORDER BY column_name) \
             FROM information_schema.columns WHERE table_name = $1",
        )
        .bind(table)
        .fetch_one(&admin)
        .await
        .expect("columns");
        assert_eq!(found, columns);
    }
}
