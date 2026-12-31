//! Story 57.3 AC-1, AC-4 — run-quota characterization tests.
//!
//! Each test seeds real fixtures, drives `fan_out_dispatch` with `PlanRunQuota`,
//! and asserts the observable outcome (audit event written / not written, dispatch
//! proceeded / was blocked). The same outcomes must hold on the pre-change commit
//! (3324d97); the PR diff of both outputs is recorded in the report.
//!
//! All live-DB tests are `#[ignore]`. Run with:
//! ```
//! DATABASE_URL=postgres://leandroluispalazzobrando@localhost:5432/anseo_test \
//!   cargo test -p anseo-worker --test run_quota_characterization --ignored
//! ```

#[path = "../../../crates/storage/tests/support/restricted.rs"]
mod restricted;

use std::sync::Arc;

use anseo_core::{
    access::CallerContext,
    entitlements::{EntitlementDecision, Entitlements, OssEntitlements},
    quota::{QuotaDecision, RunQuota, Unlimited},
    Config, ProviderName,
};
use anseo_providers::{MockProvider, ProviderRegistry};
use anseo_worker::dispatch::{
    default_run_quota, fan_out_dispatch, PlanRunQuota, DEFAULT_MAX_PROJECT_CONCURRENCY,
};
use sqlx::PgPool;
use uuid::Uuid;

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

fn test_config() -> Config {
    let yaml = r#"
schema_version: "0.1"
brand:
  name: "Base Brand"
prompts:
  - name: placeholder
    text: placeholder text
"#;
    Config::from_yaml_str(yaml).expect("valid test config")
}

fn mock_registry() -> ProviderRegistry {
    let mut reg: ProviderRegistry = std::collections::HashMap::new();
    let mut mock = MockProvider::new(ProviderName::Openai);
    for i in 0..32 {
        mock = mock.queue_response(format!("mock response {i}"));
    }
    reg.insert(ProviderName::Openai, Arc::new(mock));
    reg
}

/// Create an org and return its id.
async fn create_org(pool: &PgPool, slug: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ($1, $2) RETURNING id")
        .bind(slug)
        .bind(slug)
        .fetch_one(pool)
        .await
        .expect("insert org")
}

/// Upsert the plan for `org_id` into `org_entitlements`.
async fn set_plan(pool: &PgPool, org_id: Uuid, plan: &str) {
    sqlx::query(
        "INSERT INTO org_entitlements (org_id, plan, seat_count, synced_at) \
         VALUES ($1, $2, 1, now()) \
         ON CONFLICT (org_id) DO UPDATE SET plan = EXCLUDED.plan",
    )
    .bind(org_id)
    .bind(plan)
    .execute(pool)
    .await
    .expect("upsert entitlements");
}

/// Seed a project linked to `org_id` (sets `organization_id`) with a prompt and
/// a due hourly schedule. Returns `(project_uuid, prompt_id)`.
async fn seed_project_for_org(pool: &PgPool, label: &str, org_id: Uuid) -> (Uuid, Uuid) {
    let project_uuid = Uuid::from_u128(ulid::Ulid::new().0);
    sqlx::query("INSERT INTO projects (id, name, organization_id, org_id) VALUES ($1, $2, $3, $3)")
        .bind(project_uuid)
        .bind(format!("quota-brand-{label}"))
        .bind(org_id)
        .execute(pool)
        .await
        .expect("insert project");

    let prompt_id = Uuid::from_u128(ulid::Ulid::new().0);
    sqlx::query(
        "INSERT INTO prompts (id, project_id, name, text, created_at, org_id) \
         VALUES ($1, $2, $3, $4, now(), (SELECT org_id FROM projects WHERE id = $2))",
    )
    .bind(prompt_id)
    .bind(project_uuid)
    .bind("quota-prompt")
    .bind("test prompt text")
    .execute(pool)
    .await
    .expect("insert prompt");

    let schedule_id = Uuid::from_u128(ulid::Ulid::new().0);
    sqlx::query(
        "INSERT INTO schedules \
         (id, project_id, name, cron, prompts, providers, paused, created_at, org_id) \
         VALUES ($1, $2, $3, 'hourly', $4, $5, FALSE, now() - interval '2 days', \
         (SELECT org_id FROM projects WHERE id = $2))",
    )
    .bind(schedule_id)
    .bind(project_uuid)
    .bind(format!("quota-sched-{label}"))
    .bind(serde_json::json!(["quota-prompt"]))
    .bind(serde_json::json!(["openai"]))
    .execute(pool)
    .await
    .expect("insert schedule");

    (project_uuid, prompt_id)
}

/// Seed a project with `organization_id = NULL` (quota check is skipped by dispatch).
async fn seed_project_no_org(pool: &PgPool, label: &str) -> Uuid {
    let project_uuid = Uuid::from_u128(ulid::Ulid::new().0);
    sqlx::query("INSERT INTO projects (id, name) VALUES ($1, $2)")
        .bind(project_uuid)
        .bind(format!("null-org-{label}"))
        .execute(pool)
        .await
        .expect("insert project");

    let prompt_id = Uuid::from_u128(ulid::Ulid::new().0);
    sqlx::query(
        "INSERT INTO prompts (id, project_id, name, text, created_at) \
         VALUES ($1, $2, $3, $4, now())",
    )
    .bind(prompt_id)
    .bind(project_uuid)
    .bind("quota-prompt")
    .bind("test prompt text")
    .execute(pool)
    .await
    .expect("insert prompt");

    let schedule_id = Uuid::from_u128(ulid::Ulid::new().0);
    sqlx::query(
        "INSERT INTO schedules \
         (id, project_id, name, cron, prompts, providers, paused, created_at) \
         VALUES ($1, $2, $3, 'hourly', $4, $5, FALSE, now() - interval '2 days')",
    )
    .bind(schedule_id)
    .bind(project_uuid)
    .bind(format!("null-org-sched-{label}"))
    .bind(serde_json::json!(["quota-prompt"]))
    .bind(serde_json::json!(["openai"]))
    .execute(pool)
    .await
    .expect("insert schedule");

    project_uuid
}

/// Seed `n` prompt_run rows (created today) for `org_id`. Used to advance the
/// daily run counter that `PlanRunQuota::check` reads via `count_org_runs_today`.
async fn seed_runs_for_org(pool: &PgPool, prompt_id: Uuid, org_id: Uuid, n: u64) {
    for _ in 0..n {
        let run_id = Uuid::from_u128(ulid::Ulid::new().0);
        sqlx::query(
            "INSERT INTO prompt_runs \
             (id, prompt_id, provider, provider_model_version, started_at, status, org_id) \
             VALUES ($1, $2, 'openai', 'gpt-4o', now(), 'ok', $3)",
        )
        .bind(run_id)
        .bind(prompt_id)
        .bind(org_id)
        .execute(pool)
        .await
        .expect("insert prompt_run");
    }
}

/// Count `org.run_cap_exceeded` audit events for `org_id`.
async fn count_cap_exceeded(pool: &PgPool, org_id: Uuid) -> i64 {
    sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM org_audit_events \
         WHERE org_id = $1 AND action = 'org.run_cap_exceeded'",
    )
    .bind(org_id)
    .fetch_one(pool)
    .await
    .expect("count audit events")
}

/// Count completed schedule_ticks for a project.
async fn count_completed_ticks(pool: &PgPool, project_uuid: Uuid) -> i64 {
    sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM schedule_ticks t \
         JOIN schedules s ON s.id = t.schedule_id \
         WHERE s.project_id = $1 AND t.status = 'completed'",
    )
    .bind(project_uuid)
    .fetch_one(pool)
    .await
    .expect("count completed ticks")
}

/// Drive one fan_out_dispatch tick with `PlanRunQuota` over all seeded projects.
async fn dispatch_tick(pool: &PgPool) -> anseo_worker::dispatch::FanOutReport {
    let storage = Arc::new(restricted::app_storage(pool));
    let quota = Arc::new(PlanRunQuota::new(Arc::clone(&storage)));
    fan_out_dispatch(
        &storage,
        &test_config(),
        &mock_registry(),
        "test-worker",
        chrono::Utc::now(),
        DEFAULT_MAX_PROJECT_CONCURRENCY,
        quota,
        None,
    )
    .await
    .expect("fan_out_dispatch must not error")
}

// ---------------------------------------------------------------------------
// AC-1 characterization tests (live-DB, #[ignore])
// ---------------------------------------------------------------------------

/// AC-1(a): Free org at daily cap (10 runs today) → dispatch refused with one
/// `org.run_cap_exceeded` audit event and no completed ticks.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
#[ignore]
async fn free_cap_10(pool: PgPool) {
    let org_id = create_org(&pool, "char-free-cap-57-3").await;
    set_plan(&pool, org_id, "free").await;
    let (project_uuid, prompt_id) = seed_project_for_org(&pool, "free-cap", org_id).await;
    seed_runs_for_org(&pool, prompt_id, org_id, 10).await;

    let report = dispatch_tick(&pool).await;

    // Dispatch was not an error (the quota path returns Ok([])).
    assert_eq!(report.failed_projects, 0);
    // One org.run_cap_exceeded audit event written by on_exceeded.
    assert_eq!(
        count_cap_exceeded(&pool, org_id).await,
        1,
        "Free org at cap must produce exactly one org.run_cap_exceeded audit event"
    );
    // No completed ticks: dispatch was blocked before reaching dispatch_due_schedules_scoped.
    assert_eq!(
        count_completed_ticks(&pool, project_uuid).await,
        0,
        "Refused dispatch must not produce completed ticks"
    );
    // The metadata on the audit event must carry cap=10 and plan="free".
    let meta: serde_json::Value = sqlx::query_scalar(
        "SELECT metadata FROM org_audit_events \
         WHERE org_id = $1 AND action = 'org.run_cap_exceeded' LIMIT 1",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("fetch audit metadata");
    assert_eq!(meta["cap"], 10, "audit metadata cap must be 10");
    assert_eq!(meta["plan"], "free", "audit metadata plan must be free");
    assert_eq!(
        meta["runs_today"], 10,
        "audit metadata runs_today must be 10"
    );
}

/// AC-1(b): Pro org at 499 runs → allowed; at 500 runs → refused with one audit event.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
#[ignore]
async fn pro_cap_500(pool: PgPool) {
    let org_499 = create_org(&pool, "char-pro-499-57-3").await;
    set_plan(&pool, org_499, "pro").await;
    let (proj_499, prompt_499) = seed_project_for_org(&pool, "pro-499", org_499).await;
    seed_runs_for_org(&pool, prompt_499, org_499, 499).await;

    let org_500 = create_org(&pool, "char-pro-500-57-3").await;
    set_plan(&pool, org_500, "pro").await;
    let (proj_500, prompt_500) = seed_project_for_org(&pool, "pro-500", org_500).await;
    seed_runs_for_org(&pool, prompt_500, org_500, 500).await;

    let report = dispatch_tick(&pool).await;

    // Both project sweeps ran without error.
    assert_eq!(report.failed_projects, 0);

    // org_499 at 499 runs: Allowed — no audit event, dispatch proceeded.
    assert_eq!(
        count_cap_exceeded(&pool, org_499).await,
        0,
        "Pro org at 499 runs must NOT produce an audit event"
    );

    // org_500 at 500 runs: Exceeded — one audit event, no completed ticks.
    assert_eq!(
        count_cap_exceeded(&pool, org_500).await,
        1,
        "Pro org at 500 runs must produce exactly one org.run_cap_exceeded audit event"
    );
    assert_eq!(
        count_completed_ticks(&pool, proj_500).await,
        0,
        "Pro org at 500 runs: dispatch must be blocked (no completed ticks)"
    );
    let meta: serde_json::Value = sqlx::query_scalar(
        "SELECT metadata FROM org_audit_events \
         WHERE org_id = $1 AND action = 'org.run_cap_exceeded' LIMIT 1",
    )
    .bind(org_500)
    .fetch_one(&pool)
    .await
    .expect("fetch audit metadata for org_500");
    assert_eq!(meta["cap"], 500, "audit metadata cap must be 500");
    assert_eq!(meta["plan"], "pro", "audit metadata plan must be pro");

    let _ = (proj_499, proj_500);
}

/// AC-1(c): Enterprise org with 1000 runs today → never capped, no audit event.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
#[ignore]
async fn enterprise_unlimited(pool: PgPool) {
    let org_id = create_org(&pool, "char-enterprise-57-3").await;
    set_plan(&pool, org_id, "enterprise").await;
    let (project_uuid, prompt_id) = seed_project_for_org(&pool, "enterprise", org_id).await;
    seed_runs_for_org(&pool, prompt_id, org_id, 1_000).await;

    let report = dispatch_tick(&pool).await;

    assert_eq!(report.failed_projects, 0);
    assert_eq!(
        count_cap_exceeded(&pool, org_id).await,
        0,
        "Enterprise org must never produce an org.run_cap_exceeded audit event"
    );

    let _ = project_uuid;
}

/// AC-1(d): Org with no `org_entitlements` row → defaults to Free → capped at 10.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
#[ignore]
async fn org_without_entitlement_is_free(pool: PgPool) {
    let org_id = create_org(&pool, "char-no-entitlement-57-3").await;
    // No set_plan call — no org_entitlements row; defaults to Free.
    let (project_uuid, prompt_id) = seed_project_for_org(&pool, "no-entitlement", org_id).await;
    seed_runs_for_org(&pool, prompt_id, org_id, 10).await;

    let report = dispatch_tick(&pool).await;

    assert_eq!(report.failed_projects, 0);
    assert_eq!(
        count_cap_exceeded(&pool, org_id).await,
        1,
        "Org without entitlement row must default to Free and be capped at 10"
    );
    assert_eq!(
        count_completed_ticks(&pool, project_uuid).await,
        0,
        "Org with no entitlement (Free default): dispatch must be blocked"
    );
    let meta: serde_json::Value = sqlx::query_scalar(
        "SELECT metadata FROM org_audit_events \
         WHERE org_id = $1 AND action = 'org.run_cap_exceeded' LIMIT 1",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("fetch audit metadata");
    assert_eq!(meta["cap"], 10, "Free default cap must be 10");
}

/// AC-1(e): project with `organization_id = NULL` → quota check is skipped by
/// `fan_out_dispatch` → dispatch proceeds, no audit event.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
#[ignore]
async fn null_org_never_capped(pool: PgPool) {
    let project_uuid = seed_project_no_org(&pool, "null-org-57-3").await;

    let report = dispatch_tick(&pool).await;

    // No org to check → no audit event in the whole DB.
    let all_cap_events: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM org_audit_events WHERE action = 'org.run_cap_exceeded'",
    )
    .fetch_one(&pool)
    .await
    .expect("count all cap events");
    assert_eq!(
        all_cap_events, 0,
        "null-org project must not trigger any org.run_cap_exceeded audit event"
    );
    // Dispatch ran without error.
    assert_eq!(
        report.failed_projects, 0,
        "null-org project must not cause a failed dispatch sweep"
    );
    assert_eq!(
        report.ok_projects, 1,
        "null-org project must proceed through the dispatch path"
    );

    let _ = project_uuid;
}

// ---------------------------------------------------------------------------
// AC-4 — oss_types_are_not_defaults
// ---------------------------------------------------------------------------

/// AC-4: `default_run_quota` returns `PlanRunQuota` (kind=`"plan"`), NOT `Unlimited`.
/// `Unlimited` and `OssEntitlements` are defined for story 57.14 but are NOT
/// the current defaults.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn oss_types_are_not_defaults(pool: PgPool) {
    // Worker default: default_run_quota returns PlanRunQuota.
    let storage = Arc::new(restricted::app_storage(&pool));
    let quota = default_run_quota(Arc::clone(&storage));
    assert_eq!(
        quota.kind(),
        "plan",
        "default_run_quota must return PlanRunQuota (the plan-based cap)"
    );
    assert_ne!(
        quota.kind(),
        "unlimited",
        "Unlimited must NOT be the current default quota"
    );

    // Unlimited always allows — the future 57.14 quota default.
    let q = Unlimited;
    assert_eq!(q.kind(), "unlimited");
    assert_eq!(
        q.check(Uuid::new_v4()).await,
        QuotaDecision::Allowed,
        "Unlimited must always return Allowed"
    );

    // OssEntitlements refuses PRO_FEATURES — the future 57.14 entitlements default.
    let e = OssEntitlements;
    let ctx = CallerContext {
        org_id: Uuid::new_v4(),
        operator_id: None,
    };
    assert_eq!(e.kind(), "oss");
    assert_eq!(
        e.check(&ctx, "org.white_label").await,
        EntitlementDecision::UpgradeRequired,
        "OssEntitlements must refuse org.white_label"
    );
    assert_eq!(
        e.check(&ctx, "hallucination.premium").await,
        EntitlementDecision::UpgradeRequired,
        "OssEntitlements must refuse hallucination.premium"
    );
    assert_eq!(
        e.check(&ctx, "org.read").await,
        EntitlementDecision::Granted,
        "OssEntitlements must grant non-PRO slugs"
    );
}
