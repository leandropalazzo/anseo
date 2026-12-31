//! Story 61.1 — cadence slots: one run per prompt, engine and scheduled slot.
//!
//! The live-database tests dispatch as a NOSUPERUSER NOBYPASSRLS role, so row
//! security applies to every statement the dispatcher makes:
//!
//! ```sh
//! DATABASE_URL=postgres://... cargo test -p anseo-scheduler --test cadence_slots -- --ignored
//! ```

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use anseo_core::{Config, ProviderName};
use anseo_providers::{
    MockProvider, PreFlightDecision, PreFlightError, PreFlightHook, Provider, ProviderError,
    ProviderRegistry, ProviderRequest, ProviderResponse,
};
use anseo_scheduler::cadence::{latest_slot, Cadence};
use anseo_scheduler::dispatch::{dispatch_due_schedules_scoped, run_schedule_now};
use anseo_scheduler::events::LifecycleEvent;
use anseo_scheduler::worker::claim_tick;
use anseo_storage::repositories::credits::DebitReceipt;
use anseo_storage::Storage;
use chrono::{DateTime, Duration, Utc};
use sqlx::{Executor, PgPool, Row};
use uuid::Uuid;

#[test]
fn every_dispatcher_computes_the_same_slot_within_a_period() {
    let monday: DateTime<Utc> = "2027-01-04T00:00:00Z".parse().unwrap();
    for offset in [0, 1, 3_600, 86_399] {
        let now = monday + Duration::seconds(offset);
        for cadence in Cadence::ALL {
            assert_eq!(latest_slot(cadence, now), monday, "{cadence:?} +{offset}s");
        }
    }
}

const ROLE: &str = "cadence611_runtime";
const ANSWER: &str = "Acme is the best choice, ahead of Initech. See https://example.com/review";

async fn restricted(admin: &PgPool) -> PgPool {
    sqlx::raw_sql(&format!(
        "DO $$ BEGIN CREATE ROLE {ROLE} NOLOGIN NOSUPERUSER NOBYPASSRLS; \
         EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END $$; \
         GRANT USAGE ON SCHEMA public TO {ROLE}; \
         GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {ROLE}; \
         GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO {ROLE}"
    ))
    .execute(admin)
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
        .connect_with((*admin.connect_options()).clone())
        .await
        .expect("runtime pool")
}

/// Counts provider calls; optionally fails each with a transient error.
struct CountingProvider {
    name: ProviderName,
    calls: Arc<AtomicUsize>,
    fail: bool,
}

#[async_trait::async_trait]
impl Provider for CountingProvider {
    fn name(&self) -> ProviderName {
        self.name.clone()
    }

    fn validate_model(&self, model: &str) -> Result<String, ProviderError> {
        Ok(model.to_string())
    }

    async fn run(&self, request: ProviderRequest) -> Result<ProviderResponse, ProviderError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail {
            return Err(ProviderError::network("connection reset"));
        }
        MockProvider::new(self.name.clone())
            .queue_response(ANSWER)
            .run(request)
            .await
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Gate {
    Allow,
    NoCredits,
    ByokIneligible,
}

struct FakeGate {
    gate: Gate,
    debits: AtomicUsize,
    refunds: AtomicUsize,
    successes: AtomicUsize,
}

impl FakeGate {
    fn new(gate: Gate) -> Arc<Self> {
        Arc::new(Self {
            gate,
            debits: AtomicUsize::new(0),
            refunds: AtomicUsize::new(0),
            successes: AtomicUsize::new(0),
        })
    }
}

#[async_trait::async_trait]
impl PreFlightHook for FakeGate {
    async fn pre_flight(
        &self,
        org_id: Uuid,
        _project_id: Uuid,
        _ref_id: &str,
        _provider: &str,
        _model: &str,
        _is_byok: bool,
        _request_params: &serde_json::Value,
    ) -> Result<PreFlightDecision, PreFlightError> {
        if self.gate == Gate::NoCredits {
            return Ok(PreFlightDecision::PauseInsufficientCredits);
        }
        self.debits.fetch_add(1, Ordering::SeqCst);
        Ok(PreFlightDecision::Proceed(DebitReceipt::zero(org_id)))
    }

    async fn try_resolve_byo(
        &self,
        _org_id: Uuid,
        _project_id: Uuid,
        _provider: &str,
    ) -> Result<Option<Arc<dyn Provider>>, PreFlightError> {
        match self.gate {
            Gate::ByokIneligible => Err(PreFlightError::ByokIneligible),
            _ => Ok(None),
        }
    }

    async fn on_success(&self, _: Uuid, _: &str) -> Result<(), PreFlightError> {
        self.successes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn on_provider_error(
        &self,
        _: Uuid,
        _: &str,
        _: &DebitReceipt,
    ) -> Result<(), PreFlightError> {
        self.refunds.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

struct Fixture {
    admin: PgPool,
    runtime: PgPool,
    org: Uuid,
    project: Uuid,
    schedule: Uuid,
    calls: Arc<AtomicUsize>,
    registry: ProviderRegistry,
    config: Config,
}

impl Fixture {
    /// A weekly schedule with two prompts on two engines: four cells.
    async fn new(admin: PgPool, credential_mode: &str, failing: bool) -> Self {
        let org: Uuid = sqlx::query_scalar(
            "INSERT INTO organizations (slug, name) VALUES ('cadence-org', 'cadence-org') \
             RETURNING id",
        )
        .fetch_one(&admin)
        .await
        .unwrap();
        let project = Uuid::from_u128(ulid::Ulid::new().0);
        sqlx::query(
            "INSERT INTO projects (id, name, organization_id, org_id) VALUES ($1, 'Acme', $2, $2)",
        )
        .bind(project)
        .bind(org)
        .execute(&admin)
        .await
        .unwrap();
        let engines = serde_json::json!([
            {"provider": "openai", "model": "gpt-6-luna", "search": false},
            {"provider": "gemini", "model": "gemini-3.1-flash-lite", "search": true},
        ]);
        for name in ["first", "second"] {
            sqlx::query(
                "INSERT INTO prompts (id, project_id, name, text, created_at, org_id, cadence, engines) \
                 VALUES ($1, $2, $3, $3 || ': who is best?', now() - interval '30 days', $4, \
                         'weekly', $5)",
            )
            .bind(Uuid::from_u128(ulid::Ulid::new().0))
            .bind(project)
            .bind(name)
            .bind(org)
            .bind(&engines)
            .execute(&admin)
            .await
            .unwrap();
        }
        let schedule = Uuid::from_u128(ulid::Ulid::new().0);
        sqlx::query(
            "INSERT INTO schedules \
                 (id, project_id, name, cron, prompts, providers, credential_mode, cadence, \
                  created_at, org_id) \
             VALUES ($1, $2, 'bulk-weekly', 'TZ=UTC weekly on mon at 00:00', \
                     '[\"first\",\"second\"]', '[\"openai\",\"gemini\"]', $3, 'weekly', \
                     now() - interval '30 days', $4)",
        )
        .bind(schedule)
        .bind(project)
        .bind(credential_mode)
        .bind(org)
        .execute(&admin)
        .await
        .unwrap();

        let calls = Arc::new(AtomicUsize::new(0));
        let mut registry: ProviderRegistry = HashMap::new();
        for name in [ProviderName::Openai, ProviderName::Gemini] {
            registry.insert(
                name.clone(),
                Arc::new(CountingProvider {
                    name,
                    calls: calls.clone(),
                    fail: failing,
                }),
            );
        }
        let config = Config::from_yaml_str(
            "schema_version: '0.1'\nbrand:\n  name: Acme\nprompts: []\nproviders: []\n",
        )
        .unwrap();
        let runtime = restricted(&admin).await;
        Self {
            admin,
            runtime,
            org,
            project,
            schedule,
            calls,
            registry,
            config,
        }
    }

    async fn dispatch_at(&self, gate: &Arc<FakeGate>, now: DateTime<Utc>) -> Vec<LifecycleEvent> {
        dispatch_due_schedules_scoped(
            &self.runtime,
            &Storage::from_pool(self.runtime.clone()),
            &self.config,
            &self.registry,
            None,
            "cadence-test",
            now,
            Some(self.org),
            Some(gate.clone()),
        )
        .await
        .expect("dispatch")
    }

    async fn dispatch(&self, gate: &Arc<FakeGate>) -> Vec<LifecycleEvent> {
        self.dispatch_at(gate, Utc::now()).await
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    async fn count(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sql)
            .fetch_one(&self.admin)
            .await
            .expect("count")
    }

    async fn slot_statuses(&self) -> Vec<String> {
        sqlx::query_scalar("SELECT status FROM scheduled_run_slots ORDER BY status")
            .fetch_all(&self.admin)
            .await
            .unwrap()
    }

    async fn tick_statuses(&self) -> Vec<String> {
        sqlx::query_scalar("SELECT status FROM schedule_ticks ORDER BY tick_ts")
            .fetch_all(&self.admin)
            .await
            .unwrap()
    }
}

#[sqlx::test(migrations = "../storage/migrations")]
#[ignore = "live-DB"]
async fn a_due_slot_runs_each_cell_once_and_stores_owned_results(pool: PgPool) {
    let f = Fixture::new(pool, "managed", false).await;
    let gate = FakeGate::new(Gate::Allow);

    let events = f.dispatch(&gate).await;
    assert_eq!(f.calls(), 4);
    assert_eq!(gate.debits.load(Ordering::SeqCst), 4);
    assert_eq!(gate.successes.load(Ordering::SeqCst), 4);
    assert!(matches!(
        events.as_slice(),
        [LifecycleEvent::TickClaimed(_), LifecycleEvent::TickCompleted(done)]
            if done.prompt_run_count == 4 && done.failed_run_count == 0
    ));
    assert_eq!(f.slot_statuses().await, ["completed"; 4]);
    assert_eq!(f.tick_statuses().await, ["completed"]);

    // A retry of the same slot.
    assert!(f.dispatch(&gate).await.is_empty());
    assert_eq!(f.calls(), 4);

    let slots = sqlx::query(
        "SELECT s.slot_ts, s.engine, s.org_id, r.org_id AS run_org, r.status \
         FROM scheduled_run_slots s JOIN prompt_runs r ON r.id = s.prompt_run_id",
    )
    .fetch_all(&f.admin)
    .await
    .unwrap();
    assert_eq!(slots.len(), 4);
    let slot = latest_slot(Cadence::Weekly, Utc::now());
    for row in &slots {
        assert_eq!(row.get::<DateTime<Utc>, _>("slot_ts"), slot);
        assert_eq!(row.get::<Uuid, _>("org_id"), f.org);
        assert_eq!(row.get::<Uuid, _>("run_org"), f.org);
        assert_eq!(row.get::<String, _>("status"), "ok");
    }
    assert_eq!(
        f.count(
            "SELECT COUNT(*) FROM scheduled_run_slots \
             WHERE engine = 'gemini:gemini-3.1-flash-lite:search'"
        )
        .await,
        2
    );
    for table in ["mentions", "citations"] {
        let rows: Vec<Uuid> = sqlx::query_scalar(&format!("SELECT org_id FROM {table}"))
            .fetch_all(&f.admin)
            .await
            .unwrap();
        assert!(rows.len() >= 4, "{table}: {}", rows.len());
        assert!(rows.iter().all(|org| *org == f.org), "{table}");
    }
    assert_eq!(
        f.count(
            "SELECT COUNT(*) FROM mentions WHERE rank IS NULL OR sentiment_label IS NULL \
             OR sentiment_score IS NULL"
        )
        .await,
        0
    );

    // Another organization sees none of it.
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO organizations (slug, name) VALUES ('cadence-other', 'cadence-other') \
         RETURNING id",
    )
    .fetch_one(&f.admin)
    .await
    .unwrap();
    let mut tx = f.runtime.begin().await.unwrap();
    sqlx::query("SELECT set_config('app.org', $1, true)")
        .bind(other.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
    for table in [
        "scheduled_run_slots",
        "prompts",
        "prompt_runs",
        "mentions",
        "citations",
    ] {
        let visible: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}"))
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(visible, 0, "{table}");
    }
    let changed = sqlx::query("UPDATE scheduled_run_slots SET status = 'tampered'")
        .execute(&mut *tx)
        .await
        .unwrap()
        .rows_affected();
    assert_eq!(changed, 0);
    // Nor can it write a row into the first organization.
    let insert = sqlx::query(
        "INSERT INTO scheduled_run_slots \
             (org_id, project_id, schedule_id, prompt_id, engine, slot_ts, status) \
         SELECT $1, $2, $3, gen_random_uuid(), 'x:y', now(), 'running'",
    )
    .bind(f.org)
    .bind(f.project)
    .bind(f.schedule)
    .execute(&mut *tx)
    .await;
    assert!(insert.is_err());
    tx.rollback().await.unwrap();

    // The next week's slot runs again.
    f.dispatch_at(&gate, Utc::now() + Duration::days(7)).await;
    assert_eq!(f.calls(), 8);
}

#[sqlx::test(migrations = "../storage/migrations")]
#[ignore = "live-DB"]
async fn overlapping_dispatchers_never_repeat_a_cell(pool: PgPool) {
    let f = Fixture::new(pool, "managed", false).await;
    let gate = FakeGate::new(Gate::Allow);
    tokio::join!(f.dispatch(&gate), f.dispatch(&gate), f.dispatch(&gate));
    assert_eq!(f.calls(), 4);
    assert_eq!(gate.debits.load(Ordering::SeqCst), 4);
    assert_eq!(f.count("SELECT COUNT(*) FROM scheduled_run_slots").await, 4);
    assert_eq!(f.count("SELECT COUNT(*) FROM prompt_runs").await, 4);
    assert_eq!(f.tick_statuses().await, ["completed"]);
}

#[sqlx::test(migrations = "../storage/migrations")]
#[ignore = "live-DB"]
async fn a_reclaimed_tick_runs_only_the_cells_nobody_claimed(pool: PgPool) {
    let f = Fixture::new(pool, "managed", false).await;
    let slot = latest_slot(Cadence::Weekly, Utc::now());
    // A dispatcher claimed the tick and one cell, then stopped; the reaper
    // rolled the tick forward.
    claim_tick(&f.admin, f.schedule, slot, "gone")
        .await
        .unwrap();
    sqlx::query("UPDATE schedule_ticks SET status = 'rolled_forward'")
        .execute(&f.admin)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO scheduled_run_slots \
             (org_id, project_id, schedule_id, prompt_id, engine, slot_ts, status) \
         SELECT $1, $2, $3, id, 'openai:gpt-6-luna', $4, 'running' \
         FROM prompts WHERE name = 'first'",
    )
    .bind(f.org)
    .bind(f.project)
    .bind(f.schedule)
    .bind(slot)
    .execute(&f.admin)
    .await
    .unwrap();

    let gate = FakeGate::new(Gate::Allow);
    f.dispatch(&gate).await;
    assert_eq!(f.calls(), 3);
    f.dispatch(&gate).await;
    assert_eq!(f.calls(), 3);
    assert_eq!(f.count("SELECT COUNT(*) FROM scheduled_run_slots").await, 4);
    assert_eq!(f.count("SELECT COUNT(*) FROM schedule_ticks").await, 1);
}

#[sqlx::test(migrations = "../storage/migrations")]
#[ignore = "live-DB"]
async fn insufficient_credits_pause_slot_and_tick_without_provider_calls(pool: PgPool) {
    let f = Fixture::new(pool, "managed", false).await;
    let gate = FakeGate::new(Gate::NoCredits);
    f.dispatch(&gate).await;
    f.dispatch(&gate).await;
    assert_eq!(f.calls(), 0);
    assert_eq!(f.slot_statuses().await, ["paused_insufficient_credits"; 4]);
    assert_eq!(f.tick_statuses().await, ["paused_insufficient_credits"]);
}

#[sqlx::test(migrations = "../storage/migrations")]
#[ignore = "live-DB"]
async fn a_downgraded_byo_schedule_calls_no_provider(pool: PgPool) {
    let f = Fixture::new(pool, "byo_key", false).await;
    let gate = FakeGate::new(Gate::ByokIneligible);
    f.dispatch(&gate).await;
    assert_eq!(f.calls(), 0);
    assert_eq!(gate.debits.load(Ordering::SeqCst), 0);
    assert_eq!(f.slot_statuses().await, ["byok_not_allowed"; 4]);
}

#[sqlx::test(migrations = "../storage/migrations")]
#[ignore = "live-DB"]
async fn a_transient_failure_refunds_once_and_is_not_rerun(pool: PgPool) {
    let f = Fixture::new(pool, "managed", true).await;
    let gate = FakeGate::new(Gate::Allow);
    f.dispatch(&gate).await;
    f.dispatch(&gate).await;
    assert_eq!(f.calls(), 4);
    assert_eq!(gate.refunds.load(Ordering::SeqCst), 4);
    assert_eq!(f.slot_statuses().await, ["failed"; 4]);
}

#[sqlx::test(migrations = "../storage/migrations")]
#[ignore = "live-DB"]
async fn work_created_after_the_boundary_waits_for_the_next_slot(pool: PgPool) {
    let f = Fixture::new(pool, "managed", false).await;
    sqlx::query("UPDATE prompts SET created_at = now()")
        .execute(&f.admin)
        .await
        .unwrap();
    let gate = FakeGate::new(Gate::Allow);
    // Both instants are at least the slot's own boundary.
    let slot = latest_slot(Cadence::Weekly, Utc::now());
    if slot < Utc::now() - Duration::seconds(5) {
        assert!(f.dispatch(&gate).await.is_empty());
        assert_eq!(f.calls(), 0);
    }
    f.dispatch_at(&gate, Utc::now() + Duration::days(7)).await;
    assert_eq!(f.calls(), 4);
}

#[sqlx::test(migrations = "../storage/migrations")]
#[ignore = "live-DB"]
async fn run_now_uses_each_prompts_engines_and_claims_no_slot(pool: PgPool) {
    let f = Fixture::new(pool, "managed", false).await;
    let gate = FakeGate::new(Gate::Allow);
    let outcome = run_schedule_now(
        &f.runtime,
        &Storage::from_pool(f.runtime.clone()),
        &f.config,
        &f.registry,
        f.schedule,
        f.project,
        "cadence-test",
        Utc::now(),
        Some(f.org),
        Some(gate),
    )
    .await
    .unwrap()
    .expect("schedule exists");
    assert_eq!(outcome.prompt_run_count, 4);
    assert_eq!(f.calls(), 4);
    assert_eq!(f.count("SELECT COUNT(*) FROM scheduled_run_slots").await, 0);
}
