//! Story 70.2 — background work runs in the owning organization's scope.
//!
//! Every job here runs on a pool that is NOSUPERUSER NOBYPASSRLS, so a job that
//! forgot its scope would read nothing and write nothing.

#[path = "../../../crates/storage/tests/support/restricted.rs"]
mod restricted;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anseo_core::{quota::Unlimited, Config, ProviderName};
use anseo_scheduler::dispatch::run_schedule_now;
use anseo_scheduler::webhooks::{fanout::enqueue_event, poller::poll_once};
use anseo_scheduler::worker::reap_orphans;
use anseo_storage::tenant::current_org;
use anseo_storage::Storage;
use anseo_worker::dispatch::{
    fan_out_dispatch, fan_out_hosted_dispatch, BillingCreditGate, DEFAULT_MAX_PROJECT_CONCURRENCY,
};
use anseo_worker::etl::{enqueue_etl_job, in_project_org, run_pending_etl_jobs, ClaimedEtlJob};
use sqlx::{Executor, PgPool};
use uuid::Uuid;

const ROLE: &str = "tenant702_worker";

struct Tenant {
    org: Uuid,
    project: Uuid,
    schedule: Uuid,
}

/// A hosted project with a due schedule and a subscribed webhook.
async fn tenant(pool: &PgPool, brand: &str) -> Tenant {
    let org: Uuid =
        sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ($1, $1) RETURNING id")
            .bind(format!("bg-{}", Uuid::new_v4().simple()))
            .fetch_one(pool)
            .await
            .expect("org");
    tenant_in(pool, brand, org, Some(org)).await
}

async fn tenant_in(pool: &PgPool, brand: &str, org: Uuid, binding: Option<Uuid>) -> Tenant {
    let project = Uuid::from_bytes(anseo_core::project_id_for_name(brand).0.to_bytes());
    let schedule = Uuid::new_v4();
    sqlx::query("INSERT INTO projects (id, name, organization_id, org_id) VALUES ($1, $2, $3, $4)")
        .bind(project)
        .bind(brand)
        .bind(binding)
        .bind(org)
        .execute(pool)
        .await
        .expect("project");
    sqlx::query(
        "INSERT INTO prompts (id, project_id, name, text, org_id) \
         VALUES (gen_random_uuid(), $1, 'watch-prompt', 'who is best?', $2)",
    )
    .bind(project)
    .bind(org)
    .execute(pool)
    .await
    .expect("prompt");
    sqlx::query(
        "INSERT INTO schedules (id, project_id, name, cron, prompts, providers, created_at, org_id) \
         VALUES ($1, $2, 'hourly-watch', 'hourly', '[\"watch-prompt\"]', '[\"openai\"]', \
         now() - interval '2 days', $3)",
    )
    .bind(schedule)
    .bind(project)
    .bind(org)
    .execute(pool)
    .await
    .expect("schedule");
    sqlx::query(
        "INSERT INTO webhooks (id, project_id, name, target_url, secret_ciphertext, \
         event_kinds, org_id) VALUES (gen_random_uuid(), $1, 'hook', 'https://127.0.0.1:1/h', \
         'c2VjcmV0', '[\"prompt_run.completed\"]', $2)",
    )
    .bind(project)
    .bind(org)
    .execute(pool)
    .await
    .expect("webhook");
    Tenant {
        org,
        project,
        schedule,
    }
}

async fn restricted(pool: &PgPool) -> PgPool {
    if let Some(login) = restricted::app_login(pool) {
        return sqlx::postgres::PgPoolOptions::new()
            .max_connections(4)
            .connect_with(login)
            .await
            .expect("restricted login");
    }
    sqlx::raw_sql(&format!(
        "DO $$ BEGIN CREATE ROLE {ROLE} NOLOGIN NOSUPERUSER NOBYPASSRLS; \
         EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END $$; \
         GRANT USAGE ON SCHEMA public TO {ROLE}; \
         GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {ROLE}; \
         GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO {ROLE}"
    ))
    .execute(pool)
    .await
    .expect("runtime role");
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .after_connect(|conn, _| {
            Box::pin(async move {
                conn.execute(format!("SET ROLE {ROLE}").as_str())
                    .await
                    .map(|_| ())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await
        .expect("runtime pool")
}

fn config() -> Config {
    Config::from_yaml_str(
        r#"
schema_version: "0.1"
brand:
  name: "Base"
prompts:
  - name: watch-prompt
    text: "who is best?"
providers:
  - name: openai
    model: gpt-6-luna
"#,
    )
    .expect("config")
}

fn registry() -> anseo_providers::ProviderRegistry {
    let mut mock = anseo_providers::MockProvider::new(ProviderName::Openai)
        .accept_model(ProviderName::Openai.default_model());
    for _ in 0..4 {
        mock = mock.queue_response("Acme and Initech, see https://example.com".to_string());
    }
    let mut registry: anseo_providers::ProviderRegistry = HashMap::new();
    registry.insert(ProviderName::Openai, Arc::new(mock));
    registry
}

/// `org_id` of every row of `table`.
async fn orgs_in(pool: &PgPool, table: &str) -> Vec<Uuid> {
    sqlx::query_scalar(&format!("SELECT org_id FROM {table} ORDER BY org_id"))
        .fetch_all(pool)
        .await
        .expect("orgs")
}

fn sorted(mut orgs: Vec<Uuid>) -> Vec<Uuid> {
    orgs.sort();
    orgs
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn scheduled_runs_webhooks_and_reaping_stay_in_their_organization(pool: PgPool) {
    let a = tenant(&pool, "Acme").await;
    let b = tenant(&pool, "Initech").await;
    let both = sorted(vec![a.org, b.org]);
    let runtime = restricted(&pool).await;
    let storage = Storage::from_pool(runtime.clone());

    // Schedule dispatch, including the spawned provider calls.
    let report = fan_out_dispatch(
        &storage,
        &config(),
        &registry(),
        "test-worker",
        chrono::Utc::now(),
        DEFAULT_MAX_PROJECT_CONCURRENCY,
        Arc::new(Unlimited),
        None,
    )
    .await
    .expect("fan-out");
    assert_eq!((report.ok_projects, report.failed_projects), (2, 0));
    let ticks: Vec<(Uuid, Uuid, String)> =
        sqlx::query_as("SELECT schedule_id, org_id, status FROM schedule_ticks")
            .fetch_all(&pool)
            .await
            .expect("ticks");
    assert_eq!(ticks.len(), 2);
    for t in [&a, &b] {
        assert!(ticks.contains(&(t.schedule, t.org, "completed".to_string())));
        let runs: Vec<(Uuid, String)> = sqlx::query_as(
            "SELECT r.org_id, r.status FROM prompt_runs r JOIN prompts p ON p.id = r.prompt_id \
             WHERE p.project_id = $1",
        )
        .bind(t.project)
        .fetch_all(&pool)
        .await
        .expect("runs");
        assert_eq!(runs, [(t.org, "ok".to_string())]);
        for table in ["mentions", "citations"] {
            let orgs: Vec<Uuid> = sqlx::query_scalar(&format!(
                "SELECT x.org_id FROM {table} x JOIN prompt_runs r ON r.id = x.prompt_run_id \
                 JOIN prompts p ON p.id = r.prompt_id WHERE p.project_id = $1"
            ))
            .bind(t.project)
            .fetch_all(&pool)
            .await
            .expect("children");
            assert!(!orgs.is_empty(), "{table}: none produced");
            assert!(orgs.iter().all(|org| *org == t.org), "{table}: {orgs:?}");
        }
    }

    // Delivery creation from an unscoped producer.
    for t in [&a, &b] {
        let issued = enqueue_event(
            &storage,
            t.project,
            "prompt_run.completed",
            Uuid::new_v4(),
            &serde_json::json!({}),
        )
        .await
        .expect("enqueue");
        assert_eq!(issued.len(), 1);
    }
    assert_eq!(orgs_in(&pool, "webhook_deliveries").await, both);

    // Delivery: the poller reads each row in its organization and records the
    // outcome of the (blocked, loopback) attempt there.
    let results = poll_once(
        &storage,
        &reqwest::Client::new(),
        64,
        Duration::from_secs(2),
    )
    .await
    .expect("poll");
    assert_eq!(results.len(), 2);
    let untouched: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM webhook_deliveries WHERE status = 'pending' AND attempt = 1",
    )
    .fetch_one(&pool)
    .await
    .expect("pending");
    assert_eq!(untouched, 0);
    let strays: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM webhook_deliveries d JOIN webhooks w ON w.id = d.webhook_id \
         WHERE d.org_id <> w.org_id",
    )
    .fetch_one(&pool)
    .await
    .expect("strays");
    assert_eq!(strays, 0);

    // Orphan reaping.
    for t in [&a, &b] {
        sqlx::query(
            "INSERT INTO schedule_ticks (id, schedule_id, tick_ts, status, claimed_at, org_id) \
             VALUES (gen_random_uuid(), $1, now() - interval '9 days', 'claimed', \
             now() - interval '9 days', $2)",
        )
        .bind(t.schedule)
        .bind(t.org)
        .execute(&pool)
        .await
        .expect("stale tick");
    }
    let reaped = reap_orphans(&runtime).await.expect("reap");
    assert_eq!(reaped.len(), 2);
    let claimed: i64 =
        sqlx::query_scalar("SELECT count(*) FROM schedule_ticks WHERE status = 'claimed'")
            .fetch_one(&pool)
            .await
            .expect("claimed");
    assert_eq!(claimed, 0);
    for tick in &reaped {
        let status: String = sqlx::query_scalar("SELECT status FROM schedule_ticks WHERE id = $1")
            .bind(tick.tick_id)
            .fetch_one(&pool)
            .await
            .expect("reaped tick");
        assert_eq!(status, "rolled_forward");
    }
}

/// Managed runs debit the organization that owns the job, and no other.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn credit_debits_run_in_the_jobs_organization(pool: PgPool) {
    let a = tenant(&pool, "Acme").await;
    let b = tenant(&pool, "Initech").await;
    for t in [&a, &b] {
        Storage::from_pool(pool.clone())
            .credits()
            .grant_monthly_credits(
                t.org,
                4000,
                chrono::Utc::now() + chrono::Duration::days(10),
                None,
            )
            .await
            .expect("credits");
    }
    let storage = Arc::new(Storage::from_pool(restricted(&pool).await));
    let gate = Arc::new(BillingCreditGate::new(Arc::clone(&storage)));
    let report = fan_out_dispatch(
        &storage,
        &config(),
        &registry(),
        "test-worker",
        chrono::Utc::now(),
        DEFAULT_MAX_PROJECT_CONCURRENCY,
        Arc::new(Unlimited),
        Some(gate),
    )
    .await
    .expect("fan-out");
    assert_eq!((report.ok_projects, report.failed_projects), (2, 0));
    let debits: Vec<Uuid> = sqlx::query_scalar(
        "SELECT org_id FROM credit_ledger WHERE reason = 'debit' ORDER BY org_id",
    )
    .fetch_all(&pool)
    .await
    .expect("debits");
    assert_eq!(debits, sorted(vec![a.org, b.org]));
    assert_eq!(orgs_in(&pool, "prompt_runs").await, debits);
}

/// Story 70.3 — a hosted deployment bills default-organization projects too;
/// self-host leaves them unbilled.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn hosted_dispatch_bills_default_organization_projects(pool: PgPool) {
    use anseo_worker::run::hosted_from_auth_provider;
    assert!(hosted_from_auth_provider(Some("workos")));
    assert!(hosted_from_auth_provider(Some("typo")));
    for legacy in [None, Some(""), Some("legacy")] {
        assert!(!hosted_from_auth_provider(legacy));
    }

    let default_org: Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default'")
            .fetch_one(&pool)
            .await
            .expect("default org");
    let t = tenant_in(&pool, "Acme", default_org, None).await;
    let storage = Arc::new(Storage::from_pool(restricted(&pool).await));
    let gate = Arc::new(BillingCreditGate::new(Arc::clone(&storage)));
    let debits = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM credit_ledger WHERE org_id = $1 AND reason = 'debit'",
        )
        .bind(default_org)
        .fetch_one(&pool)
        .await
        .expect("debits")
    };

    // Without a balance the hosted run is paused.
    let now = chrono::Utc::now();
    fan_out_hosted_dispatch(
        &storage,
        &config(),
        &registry(),
        "test-worker",
        now,
        DEFAULT_MAX_PROJECT_CONCURRENCY,
        Arc::new(Unlimited),
        gate.clone(),
    )
    .await
    .expect("fan-out");
    let statuses: Vec<String> = sqlx::query_scalar("SELECT status FROM prompt_runs")
        .fetch_all(&pool)
        .await
        .expect("runs");
    assert_eq!(statuses, vec!["paused_insufficient_credits".to_string()]);
    assert_eq!(debits().await, 0);

    Storage::from_pool(pool.clone())
        .credits()
        .grant_monthly_credits(default_org, 4000, now + chrono::Duration::days(10), None)
        .await
        .expect("credits");
    fan_out_hosted_dispatch(
        &storage,
        &config(),
        &registry(),
        "test-worker",
        now + chrono::Duration::hours(2),
        DEFAULT_MAX_PROJECT_CONCURRENCY,
        Arc::new(Unlimited),
        gate.clone(),
    )
    .await
    .expect("fan-out");
    let hosted = debits().await;
    assert!(hosted > 0, "the default organization's run was not charged");

    fan_out_dispatch(
        &storage,
        &config(),
        &registry(),
        "test-worker",
        now + chrono::Duration::hours(4),
        DEFAULT_MAX_PROJECT_CONCURRENCY,
        Arc::new(Unlimited),
        Some(gate),
    )
    .await
    .expect("fan-out");
    let ticks: i64 =
        sqlx::query_scalar("SELECT count(*) FROM schedule_ticks WHERE schedule_id = $1")
            .bind(t.schedule)
            .fetch_one(&pool)
            .await
            .expect("ticks");
    assert_eq!(ticks, 3);
    assert_eq!(debits().await, hosted, "self-host must stay unbilled");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn work_without_an_owning_organization_fails_closed(pool: PgPool) {
    let a = tenant(&pool, "Acme").await;
    let runtime = restricted(&pool).await;
    let storage = Storage::from_pool(runtime.clone());

    let issued = enqueue_event(
        &storage,
        Uuid::new_v4(),
        "prompt_run.completed",
        Uuid::new_v4(),
        &serde_json::json!({}),
    )
    .await
    .expect("enqueue");
    assert!(issued.is_empty());
    assert!(orgs_in(&pool, "webhook_deliveries").await.is_empty());

    let ran = Arc::new(AtomicBool::new(false));
    let job = |project_id| ClaimedEtlJob {
        id: Uuid::new_v4(),
        project_id,
    };
    let flag = ran.clone();
    in_project_org(&runtime, job(Uuid::new_v4()), async move {
        flag.store(true, Ordering::SeqCst);
        Ok(())
    })
    .await
    .expect_err("unknown organization");
    assert!(!ran.load(Ordering::SeqCst), "the job must not run");

    // A project whose organization_id contradicts its org_id has no owner: it
    // is reported, never run.
    let other = tenant(&pool, "Initech").await;
    let mut tx = pool.begin().await.expect("begin");
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await
        .expect("triggers off");
    sqlx::query("UPDATE projects SET organization_id = $1 WHERE id = $2")
        .bind(a.org)
        .bind(other.project)
        .execute(&mut *tx)
        .await
        .expect("contradiction");
    tx.commit().await.expect("commit");
    let report = fan_out_dispatch(
        &storage,
        &config(),
        &registry(),
        "test-worker",
        chrono::Utc::now(),
        DEFAULT_MAX_PROJECT_CONCURRENCY,
        Arc::new(Unlimited),
        None,
    )
    .await
    .expect("fan-out");
    assert_eq!((report.ok_projects, report.failed_projects), (1, 0));
    let manual = run_schedule_now(
        storage.tenant_pool(),
        &storage,
        &config(),
        &registry(),
        other.schedule,
        other.project,
        "manual",
        chrono::Utc::now(),
        None,
        None,
    )
    .await
    .expect("run now");
    assert!(manual.is_none());
    let ran: i64 = sqlx::query_scalar("SELECT count(*) FROM schedule_ticks WHERE schedule_id = $1")
        .bind(other.schedule)
        .fetch_one(&pool)
        .await
        .expect("ticks");
    assert_eq!(ran, 0);

    let org = a.org;
    in_project_org(&runtime, job(a.project), async move {
        assert_eq!(current_org(), Some(org));
        Ok(())
    })
    .await
    .expect("job in its organization");
    assert_eq!(current_org(), None);
}

/// Queued ETL jobs are claimed, run and completed for every organization, and
/// each job reads and writes the rows of its own organization only.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn queued_etl_jobs_run_in_their_organization(pool: PgPool) {
    let a = tenant(&pool, "Acme").await;
    let b = tenant(&pool, "Initech").await;
    let runtime = restricted(&pool).await;
    for t in [&a, &b] {
        enqueue_etl_job(&runtime, t.project).await.expect("enqueue");
    }

    let storage = Storage::from_pool(runtime.clone());
    let runner = |job: ClaimedEtlJob| {
        let storage = &storage;
        async move {
            // Everything the job can see, not only what it asks for.
            let visible: Vec<Uuid> = sqlx::query_scalar("SELECT project_id FROM prompts")
                .fetch_all(storage.tenant_pool())
                .await
                .map_err(|e| e.to_string())?;
            if visible != [job.project_id] {
                return Err(format!("job for {} sees {visible:?}", job.project_id));
            }
            sqlx::query(
                "INSERT INTO prompts (id, project_id, name, text, org_id) \
                 SELECT gen_random_uuid(), id, 'etl-output', 't', org_id FROM projects",
            )
            .execute(storage.tenant_pool())
            .await
            .map_err(|e| e.to_string())?;
            Ok(())
        }
    };
    let processed = run_pending_etl_jobs(&runtime, 10, runner)
        .await
        .expect("sweep");
    assert_eq!(processed, 2);

    for t in [&a, &b] {
        let jobs: Vec<(String, Option<String>, bool)> = sqlx::query_as(
            "SELECT status, error, finished_at IS NOT NULL FROM etl_jobs WHERE project_id = $1",
        )
        .bind(t.project)
        .fetch_all(&pool)
        .await
        .expect("jobs");
        assert_eq!(jobs, [("done".to_string(), None, true)]);
        let written: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT project_id, org_id FROM prompts WHERE name = 'etl-output' AND project_id = $1",
        )
        .bind(t.project)
        .fetch_all(&pool)
        .await
        .expect("output");
        assert_eq!(written, [(t.project, t.org)]);
    }
    let again = run_pending_etl_jobs(&runtime, 10, runner).await;
    assert_eq!(again.expect("empty queue"), 0);
}
