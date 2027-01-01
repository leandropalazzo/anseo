//! Story 60.3 — Tests for credit gate wiring in the worker dispatcher.
//!
//! §4D (spec) requirements covered:
//! 1. Production wiring: `DispatchContext.credit_gate` is `Some` after wiring
//!    the BillingCreditGate (structural guard matching what main.rs does).
//! 2. `fan_out_dispatch` with a mock pre-flight hook that always pauses does
//!    NOT produce completed schedule ticks (live-DB, `#[ignore]`).
//!
//! Run the ignored live-DB tests with:
//! ```
//! DATABASE_URL=postgres://anseo:anseo@localhost:5432/anseo_60_3_verify \
//!   cargo test -p anseo-worker --test credit_gate_wiring --ignored
//! ```

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use anseo_core::{quota::Unlimited, Config, ProviderName};
use anseo_providers::{
    PreFlightDecision, PreFlightError, PreFlightHook, Provider, ProviderError, ProviderRegistry,
    ProviderRequest, ProviderResponse,
};
use anseo_storage::{repositories::credits::DebitReceipt, Storage};
use anseo_worker::{
    dispatch::{fan_out_dispatch, BillingCreditGate, DEFAULT_MAX_PROJECT_CONCURRENCY},
    run::{maybe_run_pending_refund_reconciliation, DispatchContext},
};
use uuid::Uuid;

// ---------------------------------------------------------------------------
// §4D-1 — Structural wiring test (no live DB needed)
// ---------------------------------------------------------------------------

/// Verifies that BillingCreditGate can be constructed and assigned to
/// `DispatchContext.credit_gate`, matching exactly what `main.rs` does.
#[tokio::test]
async fn credit_gate_is_some_after_wiring() {
    let lazy_pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(1))
        .connect_lazy("postgres://anseo:anseo@127.0.0.1:1/__gate_wiring_test__")
        .expect("connect_lazy never IOs synchronously");
    let storage = Arc::new(Storage::from_pool(lazy_pool));

    let gate: Arc<dyn PreFlightHook> = Arc::new(BillingCreditGate::new(Arc::clone(&storage)));

    let config = Config::from_yaml_str(
        r#"
schema_version: "0.1"
brand:
  name: "Wiring Test"
prompts:
  - name: placeholder
    text: placeholder
"#,
    )
    .expect("valid config");

    let mut ctx = DispatchContext {
        config,
        registry: ProviderRegistry::default(),
        worker_id: "test-worker".to_string(),
        run_quota: Arc::new(Unlimited),
        credit_gate: None,
        hosted: false,
    };
    assert!(
        ctx.credit_gate.is_none(),
        "must start as None from load_dispatch_context"
    );

    ctx.credit_gate = Some(gate);
    assert!(
        ctx.credit_gate.is_some(),
        "must be Some after main.rs wiring"
    );
}

// ---------------------------------------------------------------------------
// Mock pre-flight hook that always pauses
// ---------------------------------------------------------------------------

#[derive(Default)]
struct PauseGate {
    pre_flight_calls: AtomicUsize,
}

#[async_trait::async_trait]
impl PreFlightHook for PauseGate {
    async fn pre_flight(
        &self,
        _org_id: Uuid,
        _project_id: Uuid,
        _ref_id: &str,
        _provider: &str,
        _model: &str,
        _is_byok: bool,
        _request_params: &serde_json::Value,
    ) -> Result<PreFlightDecision, PreFlightError> {
        self.pre_flight_calls.fetch_add(1, Ordering::SeqCst);
        Ok(PreFlightDecision::PauseInsufficientCredits)
    }

    async fn on_success(&self, _org_id: Uuid, _ref_id: &str) -> Result<(), PreFlightError> {
        Ok(())
    }

    async fn on_provider_error(
        &self,
        _org_id: Uuid,
        _ref_id: &str,
        _receipt: &DebitReceipt,
    ) -> Result<(), PreFlightError> {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// §4D-2 — fan_out_dispatch with pause gate (live-DB, ignored)
// ---------------------------------------------------------------------------

fn test_config() -> Config {
    Config::from_yaml_str(
        r#"
schema_version: "0.1"
brand:
  name: "Credit Gate Test"
prompts:
  - name: watch-prompt
    text: "test prompt text"
providers:
  - name: openai
    model: gpt-6-luna
"#,
    )
    .expect("valid test config")
}

fn mock_registry() -> ProviderRegistry {
    let mut reg: ProviderRegistry = std::collections::HashMap::new();
    // accept_model is required: MockProvider rejects unknown models in validate_model,
    // which runs before the billing hook. Without this the hook is never reached.
    let mut mock = anseo_providers::MockProvider::new(ProviderName::Openai)
        .accept_model(ProviderName::Openai.default_model());
    for i in 0..8 {
        mock = mock.queue_response(format!("mock response {i}"));
    }
    reg.insert(ProviderName::Openai, Arc::new(mock));
    reg
}

async fn seed_org_with_schedule(pool: &sqlx::PgPool) -> (Uuid, Uuid) {
    let org_id: Uuid =
        sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ($1, $1) RETURNING id")
            .bind(format!("gate-test-{}", Uuid::new_v4().simple()))
            .fetch_one(pool)
            .await
            .expect("seed org");

    let project_uuid = Uuid::from_u128(ulid::Ulid::new().0);
    sqlx::query("INSERT INTO projects (id, name, organization_id, org_id) VALUES ($1, $2, $3, $3)")
        .bind(project_uuid)
        .bind(format!("gate-proj-{}", Uuid::new_v4().simple()))
        .bind(org_id)
        .execute(pool)
        .await
        .expect("seed project");

    let prompt_id = Uuid::from_u128(ulid::Ulid::new().0);
    sqlx::query(
        "INSERT INTO prompts (id, project_id, name, text, created_at, org_id) \
         VALUES ($1, $2, 'watch-prompt', 'test prompt text', now(), (SELECT org_id FROM projects WHERE id = $2))",
    )
    .bind(prompt_id)
    .bind(project_uuid)
    .execute(pool)
    .await
    .expect("seed prompt");

    sqlx::query(
        "INSERT INTO org_entitlements (org_id, plan, seat_count) \
         VALUES ($1, 'agency', 1) \
         ON CONFLICT (org_id) DO UPDATE SET plan = EXCLUDED.plan",
    )
    .bind(org_id)
    .execute(pool)
    .await
    .expect("seed entitlement");

    // created_at far in the past so the hourly schedule is due on the first tick.
    let schedule_id = Uuid::from_u128(ulid::Ulid::new().0);
    sqlx::query(
        "INSERT INTO schedules \
         (id, project_id, name, cron, prompts, providers, paused, created_at, org_id) \
         VALUES ($1, $2, $3, 'hourly', $4, $5, FALSE, now() - interval '2 days', \
         (SELECT org_id FROM projects WHERE id = $2))",
    )
    .bind(schedule_id)
    .bind(project_uuid)
    .bind("gate-sched")
    .bind(serde_json::json!(["watch-prompt"]))
    .bind(serde_json::json!(["openai"]))
    .execute(pool)
    .await
    .expect("seed schedule");

    (org_id, project_uuid)
}

/// When a credit gate that always returns `PauseInsufficientCredits` is wired
/// into `fan_out_dispatch`, no completed schedule ticks are produced.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn fan_out_with_pause_gate_produces_no_completed_ticks(pool: sqlx::PgPool) {
    let (_, project_uuid) = seed_org_with_schedule(&pool).await;
    let storage = Arc::new(Storage::from_pool(pool.clone()));
    let gate = Arc::new(PauseGate::default());
    let pause_gate: Option<Arc<dyn PreFlightHook>> = Some(gate.clone());

    fan_out_dispatch(
        &storage,
        &test_config(),
        &mock_registry(),
        "test-worker",
        chrono::Utc::now(),
        DEFAULT_MAX_PROJECT_CONCURRENCY,
        Arc::new(Unlimited),
        pause_gate,
    )
    .await
    .expect("fan_out_dispatch must not error");

    assert!(
        gate.pre_flight_calls.load(Ordering::SeqCst) > 0,
        "dispatch must actually reach the pause gate"
    );

    let completed: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM schedule_ticks t \
         JOIN schedules s ON s.id = t.schedule_id \
         WHERE s.project_id = $1 AND t.status = 'completed'",
    )
    .bind(project_uuid)
    .fetch_one(&pool)
    .await
    .expect("count completed ticks");

    assert_eq!(
        completed, 0,
        "pause gate must prevent completed ticks; got {completed}"
    );
}

// ---------------------------------------------------------------------------
// §4D-3 — Non-LLM tiers have zero cost (pure logic, no DB needed)
// ---------------------------------------------------------------------------

/// Non-LLM tiers (crawl/ingest/audit) have zero cost so the production
/// BillingCreditGate short-circuits without a DB call.
#[test]
fn non_llm_tiers_have_zero_cost() {
    use anseo_billing::{EngineCreditTier, ManagedRunClassification};
    assert_eq!(EngineCreditTier::NonLlm.cost_qcr(), 0);
    assert_eq!(
        EngineCreditTier::classify_managed("crawl", "anything", false),
        ManagedRunClassification::Charge(EngineCreditTier::NonLlm)
    );
    assert_eq!(
        EngineCreditTier::classify_managed("ingest", "anything", false),
        ManagedRunClassification::Charge(EngineCreditTier::NonLlm)
    );
    assert_eq!(
        EngineCreditTier::classify_managed("audit", "anything", false),
        ManagedRunClassification::Charge(EngineCreditTier::NonLlm)
    );
}

// ---------------------------------------------------------------------------
// §4D-4 — Pending-refund reconciliation sweep is idempotent (live-DB)
// ---------------------------------------------------------------------------

/// Verifies that `maybe_run_pending_refund_reconciliation` restores a balance
/// left unrefunded by a simulated crash, that fresh rows are protected by the
/// 600-second staleness guard, and that a second sweep is a safe no-op.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn pending_refund_reconciliation_is_idempotent(pool: sqlx::PgPool) {
    let org_id: Uuid =
        sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ($1, $1) RETURNING id")
            .bind(format!("recon-test-{}", Uuid::new_v4().simple()))
            .fetch_one(&pool)
            .await
            .expect("seed org");

    let storage = Storage::from_pool(pool.clone());
    let credits = storage.credits();

    // Grant 100 QCR with reset 30 days from now.
    let reset_at = chrono::Utc::now() + chrono::Duration::days(30);
    credits
        .grant_monthly_credits(org_id, 100, reset_at, Some("test-grant"))
        .await
        .expect("grant credits");

    let ref_id = "recon-test-ref-001";
    // Debit 10 QCR — balance 100 → 90.
    let receipt = credits
        .debit_credits_atomic(org_id, 10, Some(ref_id), Some("tier1standard"))
        .await
        .expect("debit");
    assert_eq!(receipt.monthly_qcr, 10, "must debit from monthly bucket");

    // Simulate a crash: write the pending-refund entry without consuming it.
    credits
        .upsert_pending_refund(org_id, ref_id, receipt.monthly_qcr, receipt.topup_qcr)
        .await
        .expect("upsert_pending_refund");

    // Balance should still be 90 — refund has not been applied yet.
    let bal_before = credits
        .get_balance(org_id)
        .await
        .expect("get_balance")
        .expect("balance row must exist");
    assert_eq!(bal_before.monthly_remaining_qcr, 90);

    // ---------------------------------------------------------------------------
    // Phase 0 — STALENESS GUARD: fresh row (created_at ≈ now()) must NOT be
    // refunded. The 600-second guard protects in-flight runs.
    // ---------------------------------------------------------------------------
    let mut last_run_fresh: Option<std::time::Instant> = None;
    maybe_run_pending_refund_reconciliation(&storage, &mut last_run_fresh).await;

    let bal_after_fresh = credits
        .get_balance(org_id)
        .await
        .expect("get_balance")
        .expect("balance must exist");
    assert_eq!(
        bal_after_fresh.monthly_remaining_qcr, 90,
        "fresh row must NOT be refunded (staleness guard protects in-flight runs)"
    );

    // The pending row must still exist (not consumed by the guard-blocked sweep).
    let pending_still_fresh = credits
        .list_pending_refunds(org_id, 0)
        .await
        .expect("list_pending_refunds(0)");
    assert!(
        !pending_still_fresh.is_empty(),
        "pending-refund row must still exist after guard-blocked sweep"
    );

    // ---------------------------------------------------------------------------
    // Phase 1 — BACKDATE: simulate the entry ageing past the staleness window
    // and run a second sweep. Must apply the refund and consume the row.
    // ---------------------------------------------------------------------------
    sqlx::query(
        "UPDATE pending_refunds SET created_at = now() - interval '15 minutes' WHERE ref_id = $1",
    )
    .bind(ref_id)
    .execute(&pool)
    .await
    .expect("backdate pending_refund");

    // Reset last_run so the sweep is due (None → due unconditionally).
    let mut last_run: Option<std::time::Instant> = None;
    maybe_run_pending_refund_reconciliation(&storage, &mut last_run).await;

    let bal_after = credits
        .get_balance(org_id)
        .await
        .expect("get_balance")
        .expect("balance row must exist");
    assert_eq!(
        bal_after.monthly_remaining_qcr, 100,
        "reconciliation must restore the refunded QCR"
    );

    let pending_after = credits
        .list_pending_refunds(org_id, 0)
        .await
        .expect("list_pending_refunds");
    assert!(
        pending_after.is_empty(),
        "pending-refund row must be consumed after reconciliation"
    );

    // ---------------------------------------------------------------------------
    // Phase 2 — IDEMPOTENCY: a second sweep must not double-refund.
    // ---------------------------------------------------------------------------
    let mut last_run2: Option<std::time::Instant> = None;
    maybe_run_pending_refund_reconciliation(&storage, &mut last_run2).await;

    let bal_idempotent = credits
        .get_balance(org_id)
        .await
        .expect("get_balance")
        .expect("balance row must exist");
    assert_eq!(
        bal_idempotent.monthly_remaining_qcr, 100,
        "second sweep must not double-refund"
    );
    assert!(
        credits
            .list_pending_refunds(org_id, 0)
            .await
            .expect("list")
            .is_empty(),
        "pending rows must remain empty after idempotent sweep"
    );
}

// ---------------------------------------------------------------------------
// §4D-5 — Threshold signal deduplication per credit period (live-DB)
// ---------------------------------------------------------------------------

/// Verifies that `signal_threshold_once` inserts exactly one row per
/// (org, period, threshold_pct) triple, and that distinct periods or distinct
/// thresholds each produce independent signals.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn signal_threshold_once_deduplicates_per_period(pool: sqlx::PgPool) {
    let org_id: Uuid =
        sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ($1, $1) RETURNING id")
            .bind(format!("signal-test-{}", Uuid::new_v4().simple()))
            .fetch_one(&pool)
            .await
            .expect("seed org");

    let storage = Storage::from_pool(pool.clone());
    let credits = storage.credits();

    // First 80% signal for period "2026-12" — must be new.
    let new1 = credits
        .signal_threshold_once(org_id, "2026-12", 80)
        .await
        .expect("signal 1");
    assert!(new1, "first 80% signal in 2026-12 must be new");

    // Same period + same threshold — must be deduplicated.
    let new2 = credits
        .signal_threshold_once(org_id, "2026-12", 80)
        .await
        .expect("signal 2");
    assert!(!new2, "duplicate 80% signal in 2026-12 must be suppressed");

    // Different period — must produce a new signal.
    let new3 = credits
        .signal_threshold_once(org_id, "2027-01", 80)
        .await
        .expect("signal 3");
    assert!(new3, "80% signal in 2027-01 must be new (new period)");

    // 100% threshold in original period — separate threshold, must insert.
    let new4 = credits
        .signal_threshold_once(org_id, "2026-12", 100)
        .await
        .expect("signal 4");
    assert!(new4, "first 100% signal in 2026-12 must be new");

    // Verify exactly 3 unique rows: (2026-12, 80), (2027-01, 80), (2026-12, 100).
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM credit_threshold_signals WHERE org_id = $1")
            .bind(org_id)
            .fetch_one(&pool)
            .await
            .expect("count signals");
    assert_eq!(
        count, 3,
        "must have exactly 3 unique (period, threshold_pct) rows; got {count}"
    );

    // After clearing one signal, the same (period, threshold) can be re-inserted.
    credits
        .clear_threshold_signal(org_id, "2026-12", 80)
        .await
        .expect("clear signal");

    let new5 = credits
        .signal_threshold_once(org_id, "2026-12", 80)
        .await
        .expect("signal 5");
    assert!(
        new5,
        "80% signal in 2026-12 must be new again after clear_threshold_signal"
    );
}

// ---------------------------------------------------------------------------
// §4D-6 — Enterprise plan + custom monthly_allowance_qcr threshold signals
// ---------------------------------------------------------------------------

/// D6: `BillingCreditGate` with `Plan::Enterprise` and a custom
/// `monthly_allowance_qcr` emits both 80% and 100% threshold signals at the
/// correct crossing points, and deduplicates repeat crossings.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d6_enterprise_custom_allowance_threshold_signals(pool: sqlx::PgPool) {
    let org_id: Uuid =
        sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ($1, $1) RETURNING id")
            .bind(format!("d6-ent-test-{}", Uuid::new_v4().simple()))
            .fetch_one(&pool)
            .await
            .expect("seed org");

    // Enterprise plan with custom allowance of 20 QCR (small for test speed).
    // 80% threshold: remaining <= 20/5 = 4 → triggered after 16th debit.
    // 100% threshold: remaining = 0 → triggered after 20th debit.
    sqlx::query(
        "INSERT INTO org_entitlements (org_id, plan, seat_count, monthly_allowance_qcr) \
         VALUES ($1, 'enterprise', 1, 20)",
    )
    .bind(org_id)
    .execute(&pool)
    .await
    .expect("seed entitlement");

    let storage = Arc::new(Storage::from_pool(pool.clone()));
    let credits = storage.credits();

    let reset_at = chrono::Utc::now() + chrono::Duration::days(30);
    credits
        .grant_monthly_credits(org_id, 20, reset_at, Some("ent-grant"))
        .await
        .expect("grant credits");

    let gate = BillingCreditGate::new(Arc::clone(&storage));
    let project_id = Uuid::new_v4();

    // Debit 16 × 1 QCR (ByoKey tier, is_byok=true) → remaining = 4 ≤ 20/5 = 4.
    // This crosses the 80% threshold.
    for i in 0..16u32 {
        let ref_id = format!("d6-80pct-{i}");
        let decision = gate
            .pre_flight(
                org_id,
                project_id,
                &ref_id,
                "openai",
                "gpt-4o-mini",
                true,
                &serde_json::json!({}),
            )
            .await
            .expect("pre_flight must not error");
        // is_byok=true → EngineCreditTier::ByoKey → 1 QCR per call
        assert!(
            matches!(decision, anseo_providers::PreFlightDecision::Proceed(_)),
            "debit {i} must Proceed"
        );
        // Consume pending-refund entry (simulates successful run).
        gate.on_success(org_id, &ref_id).await.expect("on_success");
    }

    // 80% signal must now be recorded.
    let count_80: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM credit_threshold_signals WHERE org_id = $1 AND threshold_pct = 80",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("count 80 signal");
    assert_eq!(
        count_80, 1,
        "80% signal must be recorded after crossing threshold"
    );

    // 100% signal must NOT be recorded yet.
    let count_100: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM credit_threshold_signals WHERE org_id = $1 AND threshold_pct = 100",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("count 100 signal");
    assert_eq!(
        count_100, 0,
        "100% signal must NOT be recorded before exhaustion"
    );

    // Debit remaining 4 QCR → remaining = 0 → crosses 100% threshold.
    for i in 16..20u32 {
        let ref_id = format!("d6-100pct-{i}");
        let decision = gate
            .pre_flight(
                org_id,
                project_id,
                &ref_id,
                "openai",
                "gpt-4o-mini",
                true,
                &serde_json::json!({}),
            )
            .await
            .expect("pre_flight");
        assert!(
            matches!(decision, anseo_providers::PreFlightDecision::Proceed(_)),
            "debit {i} must Proceed"
        );
        gate.on_success(org_id, &ref_id).await.expect("on_success");
    }

    // 100% signal must now be recorded.
    let count_100_after: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM credit_threshold_signals WHERE org_id = $1 AND threshold_pct = 100",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("count 100 signal");
    assert_eq!(
        count_100_after, 1,
        "100% signal must be recorded after exhaustion"
    );

    // Next pre_flight must return PauseInsufficientCredits (balance = 0).
    let exhausted = gate
        .pre_flight(
            org_id,
            project_id,
            "d6-exhausted",
            "openai",
            "gpt-4o-mini",
            true,
            &serde_json::json!({}),
        )
        .await
        .expect("pre_flight on exhausted");
    assert!(
        matches!(
            exhausted,
            anseo_providers::PreFlightDecision::PauseInsufficientCredits
        ),
        "must pause when balance = 0"
    );

    // Total signal rows: exactly 2 — (period, 80) and (period, 100).
    // Repeat crossings (from additional calls) must be deduplicated.
    let total_signals: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM credit_threshold_signals WHERE org_id = $1")
            .bind(org_id)
            .fetch_one(&pool)
            .await
            .expect("count all signals");
    assert_eq!(
        total_signals, 2,
        "must have exactly 2 unique (period, threshold_pct) signals; got {total_signals}"
    );
}

// ---------------------------------------------------------------------------
// §4D-7 — Story 60.4 tiers: debit → pending-refund → exact refund (live-DB)
// ---------------------------------------------------------------------------

async fn monthly_balance(storage: &Storage, org_id: Uuid) -> i32 {
    storage
        .credits()
        .get_balance(org_id)
        .await
        .expect("get_balance")
        .expect("balance row must exist")
        .monthly_remaining_qcr
}

/// (delta_qcr, reason, engine_tier) for every ledger row under `ref_id`.
async fn ledger_rows(pool: &sqlx::PgPool, ref_id: &str) -> Vec<(i32, String, Option<String>)> {
    sqlx::query_as(
        "SELECT delta_qcr, reason, engine_tier FROM credit_ledger \
         WHERE ref_id = $1 ORDER BY delta_qcr",
    )
    .bind(ref_id)
    .fetch_all(pool)
    .await
    .expect("read ledger")
}

async fn age_and_sweep(pool: &sqlx::PgPool, storage: &Storage, ref_id: &str) {
    let aged = sqlx::query(
        "UPDATE pending_refunds SET created_at = now() - interval '15 minutes' WHERE ref_id = $1",
    )
    .bind(ref_id)
    .execute(pool)
    .await
    .expect("backdate pending_refund");
    assert_eq!(aged.rows_affected(), 1, "pending-refund row for {ref_id}");
    maybe_run_pending_refund_reconciliation(storage, &mut None).await;
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn story_60_4_tiers_debit_then_refund_exactly_once(pool: sqlx::PgPool) {
    let (org_id, project_uuid) = seed_org_with_schedule(&pool).await;
    let storage = Arc::new(Storage::from_pool(pool.clone()));
    let credits = storage.credits();
    let reset_at = chrono::Utc::now() + chrono::Duration::days(30);
    credits
        .grant_monthly_credits(org_id, 1000, reset_at, Some("tier-grant"))
        .await
        .expect("grant credits");

    // A debit written under a pre-60.4 tier string, to prove history stays readable.
    credits
        .debit_credits_atomic(org_id, 4, Some("historical"), Some("tier1_standard"))
        .await
        .expect("historical debit");
    let baseline = monthly_balance(&storage, org_id).await;
    assert_eq!(baseline, 996);

    // The frontier opt-in is read once, at gate construction.
    std::env::set_var("ANSEO_ALLOW_MANAGED_FRONTIER_MODELS", "true");
    let gate = BillingCreditGate::new(Arc::clone(&storage));
    std::env::remove_var("ANSEO_ALLOW_MANAGED_FRONTIER_MODELS");

    let grounding = serde_json::json!({"grounding": true});
    let search = serde_json::json!({"web_search": true});
    let none = serde_json::json!({});
    let cases = [
        (
            "gemini",
            "gemini-3.8-flash",
            &none,
            12,
            "gemini_flash_direct",
        ),
        (
            "gemini",
            "gemini-3.8-flash",
            &grounding,
            32,
            "gemini_flash_grounding",
        ),
        (
            "anthropic",
            "claude-sonnet-5-6",
            &search,
            36,
            "sonnet_web_search",
        ),
        ("openai", "gpt-4o", &search, 40, "gpt4o_web_search"),
        ("openai", "gpt-6.3-astra", &none, 112, "frontier_managed"),
    ];

    for (provider, model, params, cost, tier) in cases {
        let ref_id = format!("tier-{tier}");
        let decision = gate
            .pre_flight(
                org_id,
                project_uuid,
                &ref_id,
                provider,
                model,
                false,
                params,
            )
            .await
            .expect("pre_flight");
        let PreFlightDecision::Proceed(receipt) = decision else {
            panic!("{tier}: debit must proceed");
        };
        assert_eq!(receipt.cost_qcr, cost, "{tier}");
        assert_eq!(receipt.engine_tier.as_deref(), Some(tier));
        assert_eq!(monthly_balance(&storage, org_id).await, baseline - cost);
        let debit = (-cost, "debit".to_string(), Some(tier.to_string()));
        assert_eq!(ledger_rows(&pool, &ref_id).await, vec![debit.clone()]);

        age_and_sweep(&pool, &storage, &ref_id).await;

        assert_eq!(monthly_balance(&storage, org_id).await, baseline, "{tier}");
        let refund = (
            cost,
            "provider_error_refund".to_string(),
            Some(tier.to_string()),
        );
        assert_eq!(
            ledger_rows(&pool, &ref_id).await,
            vec![debit.clone(), refund.clone()]
        );

        // Replay the pending entry: the second sweep must not refund again.
        credits
            .upsert_pending_refund(org_id, &ref_id, receipt.monthly_qcr, receipt.topup_qcr)
            .await
            .expect("replay pending refund");
        age_and_sweep(&pool, &storage, &ref_id).await;

        assert_eq!(monthly_balance(&storage, org_id).await, baseline, "{tier}");
        assert_eq!(ledger_rows(&pool, &ref_id).await, vec![debit, refund]);
        assert!(credits
            .list_pending_refunds(org_id, 0)
            .await
            .expect("list pending")
            .is_empty());
    }

    assert_eq!(
        ledger_rows(&pool, "historical").await,
        vec![(-4, "debit".to_string(), Some("tier1_standard".to_string()))]
    );
}

// ---------------------------------------------------------------------------
// §4D-8 — A rejected scheduled run persists its reason (live-DB)
// ---------------------------------------------------------------------------

/// OpenRouter stand-in that accepts any model and counts provider calls.
#[derive(Default)]
struct CountingProvider {
    calls: AtomicUsize,
}

#[async_trait::async_trait]
impl Provider for CountingProvider {
    fn name(&self) -> ProviderName {
        ProviderName::Openrouter
    }

    fn validate_model(&self, model: &str) -> Result<String, ProviderError> {
        Ok(model.to_string())
    }

    async fn run(&self, _request: ProviderRequest) -> Result<ProviderResponse, ProviderError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(ProviderError::network("must not be called"))
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn rejected_scheduled_run_persists_reason_without_debit_or_call(pool: sqlx::PgPool) {
    let (org_id, project_uuid) = seed_org_with_schedule(&pool).await;
    sqlx::query("UPDATE schedules SET providers = $2 WHERE project_id = $1")
        .bind(project_uuid)
        .bind(serde_json::json!([
            "openrouter:openai/gpt-6.3-astra",
            "openrouter:openrouter/auto"
        ]))
        .execute(&pool)
        .await
        .expect("set schedule providers");

    let storage = Arc::new(Storage::from_pool(pool.clone()));
    storage
        .credits()
        .grant_monthly_credits(
            org_id,
            1000,
            chrono::Utc::now() + chrono::Duration::days(30),
            Some("reject-grant"),
        )
        .await
        .expect("grant credits");

    let provider = Arc::new(CountingProvider::default());
    let mut registry: ProviderRegistry = std::collections::HashMap::new();
    registry.insert(ProviderName::Openrouter, provider.clone());
    let gate: Arc<dyn PreFlightHook> = Arc::new(BillingCreditGate::new(Arc::clone(&storage)));

    fan_out_dispatch(
        &storage,
        &test_config(),
        &registry,
        "test-worker",
        chrono::Utc::now(),
        DEFAULT_MAX_PROJECT_CONCURRENCY,
        Arc::new(Unlimited),
        Some(gate),
    )
    .await
    .expect("fan_out_dispatch must not error");

    let rows: Vec<(String, serde_json::Value)> = sqlx::query_as(
        "SELECT r.status, r.raw_response FROM prompt_runs r \
         JOIN prompts p ON p.id = r.prompt_id WHERE p.project_id = $1",
    )
    .bind(project_uuid)
    .fetch_all(&pool)
    .await
    .expect("read prompt_runs");
    assert_eq!(rows.len(), 2, "one row per rejected model: {rows:?}");
    assert!(
        rows.iter().all(|(status, _)| status == "failed"),
        "{rows:?}"
    );
    for reason in ["frontier_model_requires_byok", "unsupported_model"] {
        let prefix = format!("{reason}: ");
        assert!(
            rows.iter().any(|(_, raw)| raw["error_message"]
                .as_str()
                .is_some_and(|message| message.starts_with(&prefix))),
            "no row carries {reason}: {rows:?}"
        );
    }

    assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
    assert_eq!(monthly_balance(&storage, org_id).await, 1000);
    let debits: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM credit_ledger WHERE org_id = $1 AND reason = 'debit'",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("count debits");
    assert_eq!(debits, 0);
}

// ---------------------------------------------------------------------------
// Story 66.7 — a stored key is not used on a plan without own keys
// ---------------------------------------------------------------------------

/// The scheduled run of a downgraded organization whose own key is still
/// stored: the key is not resolved, no provider is called and nothing is
/// charged. The run is recorded as failed, with the reason.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn scheduled_run_does_not_use_a_stored_key_after_a_downgrade(pool: sqlx::PgPool) {
    let (org_id, project_uuid) = seed_org_with_schedule(&pool).await;
    let key_id = Uuid::new_v4();
    let (ciphertext, nonce) = anseo_core::vault_cipher::encrypt_key(
        &[0x42; 32],
        key_id,
        org_id,
        Some(project_uuid),
        "openrouter",
        b"sk-stored-key-wxyz",
    )
    .expect("encrypt");
    sqlx::query(
        "INSERT INTO org_provider_keys \
         (id, org_id, project_id, provider, ciphertext, nonce, key_hint) \
         VALUES ($1, $2, $3, 'openrouter', $4, $5, 'wxyz')",
    )
    .bind(key_id)
    .bind(org_id)
    .bind(project_uuid)
    .bind(ciphertext)
    .bind(&nonce as &[u8])
    .execute(&pool)
    .await
    .expect("store key");
    sqlx::query("UPDATE schedules SET providers = $2 WHERE project_id = $1")
        .bind(project_uuid)
        .bind(serde_json::json!(["openrouter:openai/gpt-4o-mini"]))
        .execute(&pool)
        .await
        .expect("set schedule provider");

    let storage = Arc::new(Storage::from_pool(pool.clone()));
    storage
        .credits()
        .grant_monthly_credits(
            org_id,
            1000,
            chrono::Utc::now() + chrono::Duration::days(30),
            Some("downgrade-grant"),
        )
        .await
        .expect("grant credits");
    let gate: Arc<dyn PreFlightHook> = Arc::new(BillingCreditGate::new(Arc::clone(&storage)));

    for plan in ["free", "pro", "starter"] {
        sqlx::query("UPDATE org_entitlements SET plan = $2 WHERE org_id = $1")
            .bind(org_id)
            .bind(plan)
            .execute(&pool)
            .await
            .expect("downgrade");
        assert!(
            matches!(
                gate.try_resolve_byo(org_id, project_uuid, "openrouter")
                    .await,
                Err(PreFlightError::ByokIneligible)
            ),
            "{plan}: the stored key must not be resolved"
        );
    }

    let provider = Arc::new(CountingProvider::default());
    let mut registry: ProviderRegistry = std::collections::HashMap::new();
    registry.insert(ProviderName::Openrouter, provider.clone());
    fan_out_dispatch(
        &storage,
        &test_config(),
        &registry,
        "test-worker",
        chrono::Utc::now(),
        DEFAULT_MAX_PROJECT_CONCURRENCY,
        Arc::new(Unlimited),
        Some(gate),
    )
    .await
    .expect("fan_out_dispatch must not error");

    let rows: Vec<(String, serde_json::Value)> = sqlx::query_as(
        "SELECT r.status, r.raw_response FROM prompt_runs r \
         JOIN prompts p ON p.id = r.prompt_id WHERE p.project_id = $1",
    )
    .bind(project_uuid)
    .fetch_all(&pool)
    .await
    .expect("read prompt_runs");
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].0, "failed", "{rows:?}");
    assert!(
        rows[0].1["error_message"]
            .as_str()
            .is_some_and(|m| m.contains("auto_byok_requires_agency_or_enterprise")),
        "{rows:?}"
    );
    assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
    assert_eq!(monthly_balance(&storage, org_id).await, 1000);
    let debits: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM credit_ledger WHERE org_id = $1 AND reason = 'debit'",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("count debits");
    assert_eq!(debits, 0);
}

/// `byo_key` on a plan without own keys: the plan is checked before the key is
/// looked up, so a schedule's run is recorded as failed while a key is stored
/// and after it is removed alike, on its cadence and when started by hand.
/// Another mode repairs the schedule.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn scheduled_byo_key_run_fails_after_a_downgrade_with_or_without_the_key(pool: sqlx::PgPool) {
    let (org_id, project_uuid) = seed_org_with_schedule(&pool).await;
    let key_id = Uuid::new_v4();
    let (ciphertext, nonce) = anseo_core::vault_cipher::encrypt_key(
        &[0x42; 32],
        key_id,
        org_id,
        Some(project_uuid),
        "openai",
        b"sk-stored-key-wxyz",
    )
    .expect("encrypt");
    sqlx::query(
        "INSERT INTO org_provider_keys \
         (id, org_id, project_id, provider, ciphertext, nonce, key_hint) \
         VALUES ($1, $2, $3, 'openai', $4, $5, 'wxyz')",
    )
    .bind(key_id)
    .bind(org_id)
    .bind(project_uuid)
    .bind(ciphertext)
    .bind(&nonce as &[u8])
    .execute(&pool)
    .await
    .expect("store key");
    sqlx::query("UPDATE org_entitlements SET plan = 'pro' WHERE org_id = $1")
        .bind(org_id)
        .execute(&pool)
        .await
        .expect("downgrade");
    let schedule_id: Uuid = sqlx::query_scalar(
        "UPDATE schedules SET credential_mode = 'byo_key' WHERE project_id = $1 RETURNING id",
    )
    .bind(project_uuid)
    .fetch_one(&pool)
    .await
    .expect("set mode");

    let storage = Arc::new(Storage::from_pool(pool.clone()));
    storage
        .credits()
        .grant_monthly_credits(
            org_id,
            1000,
            chrono::Utc::now() + chrono::Duration::days(30),
            Some("downgrade-grant"),
        )
        .await
        .expect("grant credits");
    let gate: Arc<dyn PreFlightHook> = Arc::new(BillingCreditGate::new(Arc::clone(&storage)));
    let config = test_config();
    let registry = mock_registry();
    let run_now = || {
        anseo_scheduler::dispatch::run_schedule_now(
            &pool,
            &storage,
            &config,
            &registry,
            schedule_id,
            project_uuid,
            "test-run-now",
            chrono::Utc::now(),
            Some(org_id),
            Some(Arc::clone(&gate)),
        )
    };

    // On its cadence, with the key stored.
    fan_out_dispatch(
        &storage,
        &config,
        &registry,
        "test-worker",
        chrono::Utc::now(),
        DEFAULT_MAX_PROJECT_CONCURRENCY,
        Arc::new(Unlimited),
        Some(Arc::clone(&gate)),
    )
    .await
    .expect("fan_out_dispatch must not error");
    // Started by hand: with the key stored, then with the key removed.
    let with_key = run_now().await.expect("run now").expect("schedule");
    sqlx::query("DELETE FROM org_provider_keys WHERE org_id = $1")
        .bind(org_id)
        .execute(&pool)
        .await
        .expect("remove key");
    let without_key = run_now().await.expect("run now").expect("schedule");
    for outcome in [with_key, without_key] {
        assert_eq!(
            (outcome.prompt_run_count, outcome.failed_run_count),
            (1, 1),
            "{outcome:?}"
        );
    }

    let rows: Vec<(String, Option<String>, serde_json::Value)> = sqlx::query_as(
        "SELECT r.status, r.error_kind, r.raw_response FROM prompt_runs r \
         JOIN prompts p ON p.id = r.prompt_id WHERE p.project_id = $1",
    )
    .bind(project_uuid)
    .fetch_all(&pool)
    .await
    .expect("read prompt_runs");
    assert_eq!(rows.len(), 3, "{rows:?}");
    for (status, kind, raw) in &rows {
        assert_eq!(status, "failed", "{rows:?}");
        assert_eq!(kind.as_deref(), Some("provider_unauthorized"), "{rows:?}");
        assert!(
            raw["error_message"]
                .as_str()
                .is_some_and(|m| m.contains("byok_requires_agency_or_enterprise")),
            "{rows:?}"
        );
    }
    assert_eq!(monthly_balance(&storage, org_id).await, 1000);

    // No key is stored now, so both other modes run on managed credits.
    for mode in ["auto", "managed"] {
        sqlx::query("UPDATE schedules SET credential_mode = $2 WHERE id = $1")
            .bind(schedule_id)
            .bind(mode)
            .execute(&pool)
            .await
            .expect("set mode");
        let before = monthly_balance(&storage, org_id).await;
        let outcome = run_now().await.expect("run now").expect("schedule");
        assert_eq!(
            (outcome.prompt_run_count, outcome.failed_run_count),
            (1, 0),
            "{mode}: {outcome:?}"
        );
        assert!(monthly_balance(&storage, org_id).await < before, "{mode}");
    }
}
