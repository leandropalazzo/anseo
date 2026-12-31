//! Story 36.4 — worker multi-project fan-out.
//!
//! The worker used to dispatch schedules + ETL against a single boot-pinned
//! project (its brand overlay was loaded once at startup via
//! `get_single_brand`). This module fans the per-tick work out across **every
//! active (non-archived) project** instead:
//!
//! 1. [`fan_out_dispatch`] re-reads [`ProjectRepo::list_projects`] each tick, so
//!    projects created or archived mid-run are picked up / dropped on the next
//!    tick (no restart required).
//! 2. Each project's schedule-dispatch sweep is scoped to that project's
//!    `project_id` and run against a `Config` whose brand overlay is rebuilt
//!    from that project's DB row — so mention/citation extraction scores against
//!    the right brand.
//! 3. **Fault isolation + fairness.** Each project's sweep runs in its own
//!    `tokio` task gated by a [`Semaphore`] that bounds per-tick concurrency
//!    (reserving headroom so one project can't monopolise the runtime). A task
//!    that panics or errors is contained at the join boundary — it never blocks
//!    or crashes the others.
//! 4. Per-project last-run-age is surfaced as a structured log line each tick.
//!
//! The ETL sweep is already multi-project-correct (jobs carry their own
//! `project_id` and are claimed globally), so it stays in the main loop; only
//! schedule dispatch needs per-project brand scoping.

use std::collections::HashMap;
use std::sync::Arc;

use anseo_billing::{plan_daily_run_cap, plan_limits, Plan};
use anseo_core::quota::{QuotaDecision, RunQuota};
use anseo_core::Config;
use anseo_providers::{PreFlightHook, ProviderRegistry};
use anseo_scheduler::dispatch::dispatch_due_schedules_scoped;
use anseo_scheduler::events::LifecycleEvent;
use anseo_scheduler::worker::WorkerError;
use anseo_storage::tenant::{discover_background_work, with_org, WorkKind};
use anseo_storage::Storage;
use chrono::{DateTime, Utc};
use sqlx::Executor;
use tokio::sync::Semaphore;
use uuid::Uuid;

/// Default ceiling on how many projects dispatch concurrently within a single
/// tick. Bounded so a deployment with many projects can't spawn an unbounded
/// task fan-out and starve the rest of the poll loop (reaper, webhooks, ETL).
pub const DEFAULT_MAX_PROJECT_CONCURRENCY: usize = 4;

/// Plan-based run quota: the transitional default until story 57.14.
///
/// Checks the org's plan row via `org_entitlements` and applies
/// `anseo_billing::plan_daily_run_cap` to decide whether the org may dispatch
/// another run. Reproduces today's behaviour exactly:
///   - No `org_entitlements` row → defaults to `Free` → cap of 10/day.
///   - Enterprise plan → unlimited (`plan_daily_run_cap` returns `None`).
///   - On exceedance: writes an `org.run_cap_exceeded` audit event.
///
/// Swapped out for `anseo_core::quota::Unlimited` in story 57.14.
pub struct PlanRunQuota {
    storage: Arc<Storage>,
}

impl PlanRunQuota {
    /// Construct from the shared storage handle.
    pub fn new(storage: Arc<Storage>) -> Self {
        Self { storage }
    }
}

#[async_trait::async_trait]
impl RunQuota for PlanRunQuota {
    fn kind(&self) -> &'static str {
        "plan"
    }

    async fn check(&self, org_id: Uuid) -> QuotaDecision {
        let plan: Plan = self
            .storage
            .org_entitlements()
            .get(org_id)
            .await
            .ok()
            .flatten()
            .and_then(|e| e.plan.parse().ok())
            .unwrap_or(Plan::Free);

        let Some(cap) = plan_daily_run_cap(plan) else {
            return QuotaDecision::Allowed;
        };

        let runs_today = self
            .storage
            .org_entitlements()
            .count_org_runs_today(org_id)
            .await
            .unwrap_or(0);

        if runs_today >= u64::from(cap) {
            QuotaDecision::Exceeded {
                cap,
                plan: plan.as_str().to_string(),
                runs_today,
            }
        } else {
            QuotaDecision::Allowed
        }
    }

    async fn on_exceeded(&self, org_id: Uuid, cap: u32, runs_today: u64) {
        // Same plan resolution as the check (and as the pre-seam inline cap),
        // so the audit metadata keeps the parsed plan name.
        let plan: Plan = self
            .storage
            .org_entitlements()
            .get(org_id)
            .await
            .ok()
            .flatten()
            .and_then(|e| e.plan.parse().ok())
            .unwrap_or(Plan::Free);
        let meta = serde_json::json!({
            "plan": plan.as_str(),
            "cap": cap,
            "runs_today": runs_today,
        });
        let _ = self
            .storage
            .org_audit()
            .append(
                org_id,
                None,
                "system",
                "org.run_cap_exceeded",
                None,
                Some(&meta),
            )
            .await;
    }
}

/// Build the default [`RunQuota`] for the deployment: [`PlanRunQuota`].
///
/// Used by both `apps/worker/src/main.rs` and `apps/cli/src/commands/serve.rs`
/// so each binary constructs the same transitional default. Story 57.14 will
/// replace this with `Arc::new(anseo_core::quota::Unlimited)` for OSS builds.
pub fn default_run_quota(storage: Arc<Storage>) -> Arc<dyn anseo_core::quota::RunQuota> {
    Arc::new(PlanRunQuota::new(storage))
}

// ---------------------------------------------------------------------------
// Story 60.3 — BillingCreditGate (implements PreFlightHook)
// ---------------------------------------------------------------------------

/// Billing-aware credit gate for the scheduler dispatch path.
///
/// For each hosted (managed) LLM provider call, this gate:
/// 1. Classifies the provider + model into an [`anseo_billing::EngineCreditTier`].
/// 2. Atomically debits credits before the network call (`debit_credits_atomic`).
/// 3. Records a durable pending-refund entry for crash recovery.
/// 4. Issues a compensating refund on provider errors.
///
/// Non-LLM tiers (crawl/ingest/audit) have zero cost and bypass the debit.
pub struct BillingCreditGate {
    storage: Arc<Storage>,
    /// Story 60.4: when true, frontier models (GPT-6.3 Astra, Claude Fable) are
    /// permitted in managed mode at 28 cr / 112 qcr. Controlled by
    /// `ANSEO_ALLOW_MANAGED_FRONTIER_MODELS` env var (default: false).
    allow_managed_frontier: bool,
}

impl BillingCreditGate {
    pub fn new(storage: Arc<Storage>) -> Self {
        let allow_managed_frontier = std::env::var("ANSEO_ALLOW_MANAGED_FRONTIER_MODELS")
            .map(|v| v == "true" || v == "1")
            .unwrap_or(false);
        Self {
            storage,
            allow_managed_frontier,
        }
    }
}

#[async_trait::async_trait]
impl PreFlightHook for BillingCreditGate {
    async fn pre_flight(
        &self,
        org_id: Uuid,
        _project_id: Uuid,
        ref_id: &str,
        provider: &str,
        model: &str,
        is_byok: bool,
        request_params: &serde_json::Value,
    ) -> Result<anseo_providers::PreFlightDecision, anseo_providers::PreFlightError> {
        use anseo_billing::{
            request_enables_web_search_or_grounding, EngineCreditTier, ManagedRunClassification,
        };
        use anseo_providers::PreFlightDecision;
        use anseo_storage::repositories::credits::{CreditError, DebitReceipt};

        let search_enabled = request_enables_web_search_or_grounding(request_params);
        let tier = if is_byok {
            EngineCreditTier::ByoKey
        } else {
            match EngineCreditTier::classify_managed_with_search(
                provider,
                model,
                search_enabled,
                self.allow_managed_frontier,
            ) {
                ManagedRunClassification::Charge(t) => t,
                ManagedRunClassification::RejectFrontierRequiresByok => {
                    return Ok(PreFlightDecision::RejectedBeforeDebit {
                        error_code: "frontier_model_requires_byok".to_string(),
                        message: format!(
                            "model `{model}` is a frontier model and requires BYOK; \
                             use credential_mode=byo_key with an Agency or Enterprise plan"
                        ),
                    });
                }
                ManagedRunClassification::RejectUnsupported(msg) => {
                    return Ok(PreFlightDecision::RejectedBeforeDebit {
                        error_code: "unsupported_model".to_string(),
                        message: msg,
                    });
                }
            }
        };
        let cost_qcr = tier.cost_qcr();

        // Non-LLM operations (crawl, ingest, audit) are free — skip the debit.
        if cost_qcr == 0 {
            return Ok(PreFlightDecision::Proceed(DebitReceipt::zero(org_id)));
        }

        let credits = self.storage.credits();
        match credits
            .debit_credits_atomic(org_id, cost_qcr, Some(ref_id), Some(tier.as_str()))
            .await
        {
            Ok(receipt) => {
                // Record a durable pending-refund entry before the network call.
                if let Err(e) = credits
                    .upsert_pending_refund(org_id, ref_id, receipt.monthly_qcr, receipt.topup_qcr)
                    .await
                {
                    tracing::warn!(
                        event = "credit_gate.pending_refund_failed",
                        error = %e,
                        "failed to record pending-refund entry (non-fatal)"
                    );
                }
                // AC6: emit 80%/100% threshold signals when the balance drops.
                worker_maybe_signal_thresholds(&self.storage, org_id, receipt.monthly_qcr).await;
                Ok(PreFlightDecision::Proceed(receipt))
            }
            // AC5: idempotent — already debited for this ref_id; skip to avoid double-charge.
            Err(CreditError::DuplicateDebitRefId(_)) => {
                Ok(anseo_providers::PreFlightDecision::SkipDuplicate)
            }
            Err(CreditError::InsufficientCredits { .. }) => {
                // Also signal 100% exhaustion for notification purposes.
                worker_maybe_signal_exhausted(&self.storage, org_id).await;
                Ok(PreFlightDecision::PauseInsufficientCredits)
            }
            Err(e) => Err(anseo_providers::PreFlightError::Storage(e.to_string())),
        }
    }

    async fn on_success(
        &self,
        org_id: Uuid,
        ref_id: &str,
    ) -> Result<(), anseo_providers::PreFlightError> {
        self.storage
            .credits()
            .consume_pending_refund(org_id, ref_id)
            .await
            .map_err(|e| anseo_providers::PreFlightError::Storage(e.to_string()))
    }

    async fn on_provider_error(
        &self,
        org_id: Uuid,
        ref_id: &str,
        receipt: &anseo_storage::repositories::credits::DebitReceipt,
    ) -> Result<(), anseo_providers::PreFlightError> {
        let credits = self.storage.credits();
        // CRITICAL: only consume the pending-refund entry when the refund
        // actually succeeds. If refund fails, leave the pending entry durable
        // so the worker reconciliation sweep can retry it later.
        match credits.refund_credits_atomic(org_id, receipt).await {
            Ok(_) => credits
                .consume_pending_refund(org_id, ref_id)
                .await
                .map_err(|e| anseo_providers::PreFlightError::Storage(e.to_string())),
            Err(e) => {
                tracing::warn!(
                    event = "credit_gate.refund_failed",
                    error = %e,
                    "compensating refund failed; leaving pending-refund entry for worker sweep"
                );
                Ok(())
            }
        }
    }

    async fn try_resolve_byo(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        provider: &str,
    ) -> Result<
        Option<std::sync::Arc<dyn anseo_providers::Provider>>,
        anseo_providers::PreFlightError,
    > {
        use anseo_billing::Plan;
        use anseo_providers::PreFlightError;

        // 1. Apply due subscription lifecycle helpers before reading the plan.
        let pool = self.storage.pool();
        if let Ok(mut tx) = self.storage.begin_in_org(org_id).await {
            let billing = anseo_storage::repositories::billing::BillingRepo::new(pool);
            let _ = billing.expire_due_topups_in_tx(&mut tx, org_id).await;
            let _ = billing
                .lazy_apply_monthly_renewal_in_tx(&mut tx, org_id)
                .await;
            let _ = tx.commit().await;
        }

        // 2. Reload the current plan.
        let plan: Plan = self
            .storage
            .org_entitlements()
            .get(org_id)
            .await
            .map_err(|e| PreFlightError::Storage(e.to_string()))?
            .and_then(|e| e.plan.parse().ok())
            .unwrap_or(Plan::Free);

        // 3. BYOK eligibility — NO silent fallback to managed.
        if !plan.allows_byok() {
            return Err(PreFlightError::ByokIneligible);
        }

        // 4. Resolve the ProviderName.
        let Some(provider_name) = anseo_core::ProviderName::parse(provider) else {
            return Ok(None);
        };

        // 5. Decrypt the BYO key (project-scoped first, then org-wide default).
        let maybe_secret = self
            .storage
            .org_provider_keys()
            .decrypt_for_run(org_id, project_id, provider)
            .await
            .map_err(|e| PreFlightError::Vault(e.to_string()))?;

        let Some(secret) = maybe_secret else {
            return Ok(None);
        };

        // 6. Build a per-run provider from the BYO key.
        Ok(anseo_providers::registry::build_byo_provider(
            &provider_name,
            secret,
        ))
    }

    async fn has_byo_key_stored(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        provider: &str,
    ) -> Result<bool, anseo_providers::PreFlightError> {
        self.storage
            .org_provider_keys()
            .has_key_for_provider(org_id, project_id, provider)
            .await
            .map_err(|e| anseo_providers::PreFlightError::Storage(e.to_string()))
    }
}

/// AC6: after a successful monthly debit, check if the balance has crossed
/// the 80% or 100% usage threshold and emit a deduplicated signal if so.
async fn worker_maybe_signal_thresholds(
    storage: &anseo_storage::Storage,
    org_id: Uuid,
    monthly_qcr_debited: i32,
) {
    if monthly_qcr_debited == 0 {
        return;
    }

    let credits = storage.credits();

    let balance = match credits.get_balance(org_id).await {
        Ok(Some(b)) => b,
        _ => return,
    };

    let plan: Plan = storage
        .org_entitlements()
        .get(org_id)
        .await
        .ok()
        .flatten()
        .and_then(|e| e.plan.parse().ok())
        .unwrap_or(Plan::Free);

    let monthly_alloc: u32 = match plan_limits(plan).monthly_credits_qcr {
        Some(alloc) if alloc > 0 => alloc,
        Some(_) => return, // zero allocation — skip
        None => {
            // Enterprise: use custom allowance if set.
            match storage
                .billing()
                .get_entitlement_extended(org_id)
                .await
                .ok()
                .flatten()
                .and_then(|e| e.monthly_allowance_qcr)
                .filter(|&a| a > 0)
            {
                Some(a) => a as u32,
                None => return, // Enterprise with no custom allowance — skip
            }
        }
    };

    let remaining = balance.monthly_remaining_qcr.max(0) as u32;
    let credit_period = balance.monthly_reset_at.format("%Y-%m").to_string();

    if remaining == 0 {
        if let Ok(true) = credits
            .signal_threshold_once(org_id, &credit_period, 100)
            .await
        {
            tracing::info!(
                event = "billing.threshold_signal",
                org_id = %org_id,
                threshold_pct = 100,
                remaining_qcr = remaining,
                used_qcr = monthly_alloc - remaining,
                allowance_qcr = monthly_alloc,
                "credit threshold signal emitted"
            );
        }
        if let Ok(true) = credits
            .signal_threshold_once(org_id, &credit_period, 80)
            .await
        {
            tracing::info!(
                event = "billing.threshold_signal",
                org_id = %org_id,
                threshold_pct = 80,
                remaining_qcr = remaining,
                used_qcr = monthly_alloc - remaining,
                allowance_qcr = monthly_alloc,
                "credit threshold signal emitted"
            );
        }
    } else if remaining <= monthly_alloc / 5 {
        if let Ok(true) = credits
            .signal_threshold_once(org_id, &credit_period, 80)
            .await
        {
            tracing::info!(
                event = "billing.threshold_signal",
                org_id = %org_id,
                threshold_pct = 80,
                remaining_qcr = remaining,
                used_qcr = monthly_alloc.saturating_sub(remaining),
                allowance_qcr = monthly_alloc,
                "credit threshold signal emitted"
            );
        }
    }
}

/// Signal 80% and 100% exhaustion thresholds when InsufficientCredits is returned.
async fn worker_maybe_signal_exhausted(storage: &anseo_storage::Storage, org_id: Uuid) {
    let credits = storage.credits();
    let credit_period = credits
        .get_balance(org_id)
        .await
        .ok()
        .flatten()
        .map(|b| b.monthly_reset_at.format("%Y-%m").to_string())
        .unwrap_or_else(|| chrono::Utc::now().format("%Y-%m").to_string());
    let _ = credits
        .signal_threshold_once(org_id, &credit_period, 100)
        .await;
    let _ = credits
        .signal_threshold_once(org_id, &credit_period, 80)
        .await;
}

/// Story 20.13 — Set the `app.org` GUC on a pooled connection for the duration
/// of a worker dispatch unit.
///
/// Uses `SET LOCAL` (transaction-scoped) so the GUC resets automatically at
/// transaction end, preventing bleed to the next unit that reuses the same
/// connection. Returns `Err` if the GUC cannot be set — the caller must abort
/// and perform no work under this org context.
///
/// `is_local = true` in `set_config` is the equivalent of `SET LOCAL`.
pub async fn set_org_guc(
    conn: &mut sqlx::pool::PoolConnection<sqlx::Postgres>,
    org_id: Uuid,
) -> Result<(), WorkerError> {
    conn.execute(sqlx::query("SELECT set_config('app.org', $1, true)").bind(org_id.to_string()))
        .await
        .map_err(WorkerError::Database)?;
    Ok(())
}

/// Outcome of one project's dispatch sweep within a tick.
#[derive(Debug)]
pub enum ProjectOutcome {
    /// The sweep ran (possibly dispatching zero ticks) and returned events.
    Ok(Vec<LifecycleEvent>),
    /// The sweep returned a [`WorkerError`]; contained, others continue.
    Failed(WorkerError),
    /// The sweep panicked; contained at the join boundary, others continue.
    Panicked(String),
}

/// Per-project fan-out report for one tick. Carries the events the caller must
/// publish + fan out (already flattened across projects) plus the per-project
/// last-run-age the caller logs / exports as a metric.
#[derive(Debug, Default)]
pub struct FanOutReport {
    /// Lifecycle events to publish (NOTIFY) + enqueue (webhooks), across all
    /// projects that dispatched this tick.
    pub events: Vec<LifecycleEvent>,
    /// Count of projects whose sweep failed (error or panic) this tick.
    pub failed_projects: usize,
    /// Count of projects whose sweep completed (no error/panic) this tick.
    pub ok_projects: usize,
}

/// Build a per-project [`Config`] by overlaying the project's DB brand row onto
/// `base_config`. Mirrors the boot-time overlay the worker used to do once via
/// `get_single_brand`, but resolved per project so each tick scores against the
/// correct brand. Returns `base_config.clone()` unchanged when the project has
/// no brand row (defaults), so dispatch still proceeds.
async fn project_config(
    storage: &Storage,
    base_config: &Config,
    project_id: anseo_core::ProjectId,
) -> Result<Config, WorkerError> {
    let mut cfg = base_config.clone();
    if let Some(brand) = storage.projects().get_brand(project_id).await? {
        cfg.brand.name = brand.name.clone();
        cfg.brand.variants = brand.variants.clone();
        cfg.competitors = serde_json::from_value(brand.competitors).unwrap_or_default();
    }
    Ok(cfg)
}

/// Fan the schedule-dispatch sweep out across every active project.
///
/// Projects are discovered across organizations; each project's reads and
/// writes then run in its owning organization's tenant scope (Story 70.2).
///
/// Re-reads the active project list, then runs each project's scoped dispatch
/// in a bounded, fault-isolated task. Returns a [`FanOutReport`] whose `events`
/// the caller publishes; per-project last-run-age is logged here.
///
/// `base_config` / `registry` are deployment-wide (provider keys come from the
/// boot YAML, not per project); only the brand overlay differs per project.
#[allow(clippy::too_many_arguments)]
pub async fn fan_out_dispatch(
    storage: &Storage,
    base_config: &Config,
    registry: &ProviderRegistry,
    claimed_by: &str,
    now: DateTime<Utc>,
    max_concurrency: usize,
    run_quota: Arc<dyn RunQuota>,
    credit_gate: Option<Arc<dyn PreFlightHook>>,
) -> Result<FanOutReport, WorkerError> {
    fan_out(
        storage,
        base_config,
        registry,
        claimed_by,
        now,
        max_concurrency,
        run_quota,
        credit_gate,
        false,
    )
    .await
}

/// [`fan_out_dispatch`] for a hosted deployment (Story 70.3): every project is
/// billed to its owning organization, including projects of the default
/// organization.
#[allow(clippy::too_many_arguments)]
pub async fn fan_out_hosted_dispatch(
    storage: &Storage,
    base_config: &Config,
    registry: &ProviderRegistry,
    claimed_by: &str,
    now: DateTime<Utc>,
    max_concurrency: usize,
    run_quota: Arc<dyn RunQuota>,
    credit_gate: Arc<dyn PreFlightHook>,
) -> Result<FanOutReport, WorkerError> {
    fan_out(
        storage,
        base_config,
        registry,
        claimed_by,
        now,
        max_concurrency,
        run_quota,
        Some(credit_gate),
        true,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn fan_out(
    storage: &Storage,
    base_config: &Config,
    registry: &ProviderRegistry,
    claimed_by: &str,
    now: DateTime<Utc>,
    max_concurrency: usize,
    run_quota: Arc<dyn RunQuota>,
    credit_gate: Option<Arc<dyn PreFlightHook>>,
    hosted: bool,
) -> Result<FanOutReport, WorkerError> {
    // Fail closed: a project no organization owns is never run, only reported.
    for work in
        discover_background_work(storage.pool(), WorkKind::UnownedProject, now, None).await?
    {
        tracing::error!(
            event = "worker.fanout.unknown_organization",
            project = %work.work_id,
            org_id = %work.org_id,
            "project's organization_id contradicts its org_id; skipping dispatch"
        );
    }
    let projects = discover_background_work(storage.pool(), WorkKind::Project, now, None).await?;

    if projects.is_empty() {
        tracing::debug!(
            event = "worker.fanout.no_projects",
            "no active projects found; schedule dispatch skipped this tick"
        );
        return Ok(FanOutReport::default());
    }

    let default_org: Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default'")
            .fetch_one(storage.pool())
            .await?;

    // Per-project last-run-age surfacing: the age of each project's most recent
    // schedule tick (any status) as of `now`. Read once up front so a panic in
    // a dispatch task can't suppress the observability line.
    let mut last_run_ages: HashMap<Uuid, Option<i64>> = HashMap::new();

    // Build one dispatch future per project, each scoped to that project's
    // brand-overlaid config. Config-build errors are folded into the future as a
    // contained `Failed` so the project still appears in the report.
    let mut units: Vec<ProjectUnit> = Vec::with_capacity(projects.len());
    let mut unit_ids: Vec<Uuid> = Vec::with_capacity(projects.len());
    for work in &projects {
        let project_uuid = work.work_id;
        let owner = work.org_id;
        let project_id =
            anseo_core::ProjectId::from_ulid(ulid::Ulid::from_bytes(*project_uuid.as_bytes()));

        let Some(project) = with_org(owner, storage.projects().get(project_id)).await? else {
            tracing::error!(
                event = "worker.fanout.unknown_organization",
                project = %project_uuid,
                org_id = %owner,
                "project is not readable in its organization; skipping dispatch"
            );
            continue;
        };
        let project_name = project.name.clone();
        // The organization billed for this project's runs: the hosted binding,
        // else a non-default owner. Self-host projects have none.
        let billing_org = project
            .organization_id
            .or((hosted || owner != default_org).then_some(owner));
        last_run_ages.insert(
            project_uuid,
            with_org(owner, last_run_age(storage, project_uuid, now)).await,
        );

        let cfg = with_org(owner, project_config(storage, base_config, project_id)).await;
        // `Storage` isn't `Clone`, but its `PgPool` is (Arc-backed); rebuild a
        // per-task `Storage` from the shared pool so each project's sweep owns
        // its handle without contending on a borrow.
        let task_storage = Storage::from_pool(storage.pool().clone());
        let registry = registry.clone();
        let claimed_by = claimed_by.to_string();

        let run_quota = Arc::clone(&run_quota);
        let credit_gate = credit_gate.clone();
        let fut = with_org(owner, async move {
            let cfg = cfg?;

            // Story 57.3 [p4-cap-1] — Per-org daily run cap via RunQuota seam.
            // AC5: when a credit gate is active, it IS the quota mechanism
            // (pre-flight debit enforces the limit per-run). Skip the
            // plan-based daily cap to avoid double-gating.
            if let (Some(org_id), None) = (billing_org, credit_gate.as_ref()) {
                match run_quota.check(org_id).await {
                    QuotaDecision::Allowed => {}
                    QuotaDecision::Exceeded {
                        cap,
                        ref plan,
                        runs_today,
                    } => {
                        tracing::info!(
                            event = "worker.fanout.org_run_cap_exceeded",
                            org_id = %org_id,
                            plan = %plan,
                            runs_today,
                            cap,
                            "org daily run cap reached — skipping dispatch this tick"
                        );
                        run_quota.on_exceeded(org_id, cap, runs_today).await;
                        return Ok(vec![]);
                    }
                }
            }

            dispatch_due_schedules_scoped(
                task_storage.tenant_pool(),
                &task_storage,
                &cfg,
                &registry,
                Some(project_uuid),
                &claimed_by,
                now,
                billing_org,
                credit_gate,
            )
            .await
        });
        unit_ids.push(project_uuid);
        units.push(ProjectUnit {
            name: project_name,
            fut: Box::pin(fut),
        });
    }

    let outcomes = run_isolated(units, max_concurrency).await;

    let mut report = FanOutReport::default();
    for (project_uuid, (project_name, outcome)) in unit_ids.into_iter().zip(outcomes) {
        let age = last_run_ages.get(&project_uuid).copied().flatten();
        match outcome {
            ProjectOutcome::Ok(mut events) => {
                report.ok_projects += 1;
                let dispatched = events.len();
                report.events.append(&mut events);
                tracing::info!(
                    event = "worker.fanout.project_swept",
                    project = %project_name,
                    dispatched_events = dispatched,
                    last_run_age_seconds = age,
                    "project schedule sweep complete"
                );
            }
            ProjectOutcome::Failed(err) => {
                report.failed_projects += 1;
                tracing::warn!(
                    event = "worker.fanout.project_failed",
                    project = %project_name,
                    error = %err,
                    last_run_age_seconds = age,
                    "project schedule sweep failed; other projects unaffected"
                );
            }
            ProjectOutcome::Panicked(msg) => {
                report.failed_projects += 1;
                tracing::error!(
                    event = "worker.fanout.project_panicked",
                    project = %project_name,
                    panic = %msg,
                    last_run_age_seconds = age,
                    "project schedule sweep panicked; other projects unaffected"
                );
            }
        }
    }

    Ok(report)
}

/// One project's named dispatch future, ready to be run under [`run_isolated`].
struct ProjectUnit {
    name: String,
    fut: std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Vec<LifecycleEvent>, WorkerError>> + Send>,
    >,
}

/// Run each project's future in its own `tokio` task, bounding concurrency to
/// `max_concurrency` permits and **isolating faults**: a future that errors
/// becomes [`ProjectOutcome::Failed`] and one that *panics* is caught at the
/// join boundary as [`ProjectOutcome::Panicked`] — neither blocks nor aborts
/// the siblings (they run in independent tasks). Returns one named outcome per
/// unit, in input order.
async fn run_isolated(
    units: Vec<ProjectUnit>,
    max_concurrency: usize,
) -> Vec<(String, ProjectOutcome)> {
    let permits = Arc::new(Semaphore::new(max_concurrency.max(1)));
    let mut handles = Vec::with_capacity(units.len());

    for unit in units {
        let permits = Arc::clone(&permits);
        let name = unit.name;
        let fut = unit.fut;
        // Each unit sets its own organization (`with_org` in `fan_out`); the
        // task also carries any scope the caller holds.
        let handle = tokio::spawn(anseo_storage::tenant::inherit_scope(async move {
            // Bound concurrency: wait for a permit before running. A closed
            // semaphore means the runtime is shutting down; treat as a no-op.
            let _permit = match permits.acquire().await {
                Ok(p) => p,
                Err(_) => return ProjectOutcome::Ok(Vec::new()),
            };
            match fut.await {
                Ok(events) => ProjectOutcome::Ok(events),
                Err(err) => ProjectOutcome::Failed(err),
            }
        }));
        handles.push((name, handle));
    }

    let mut out = Vec::with_capacity(handles.len());
    for (name, handle) in handles {
        let outcome = match handle.await {
            Ok(o) => o,
            // A panic inside the spawned task lands here, contained: the join
            // error does NOT propagate, so siblings (their own tasks) are
            // unaffected.
            Err(join_err) => ProjectOutcome::Panicked(join_err.to_string()),
        };
        out.push((name, outcome));
    }
    out
}

/// A project's last-run-age: seconds since its most recent schedule tick (any
/// status), or `None` when it never ticked. Best-effort observability: a read
/// error yields `None` and must not affect dispatch.
async fn last_run_age(storage: &Storage, project_id: Uuid, now: DateTime<Utc>) -> Option<i64> {
    let last: Result<Option<DateTime<Utc>>, sqlx::Error> = sqlx::query_scalar(
        "SELECT MAX(t.tick_ts) FROM schedule_ticks t \
         JOIN schedules s ON s.id = t.schedule_id \
         WHERE s.project_id = $1",
    )
    .bind(project_id)
    .fetch_one(storage.tenant_pool())
    .await;
    match last {
        Ok(last) => last.map(|t| (now - t).num_seconds()),
        Err(err) => {
            tracing::warn!(
                event = "worker.fanout.last_run_age_failed",
                error = %err,
                "failed to read per-project last-run-age; continuing without it"
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anseo_core::{
        quota::{QuotaDecision, RunQuota, Unlimited},
        ProjectId, ProviderName,
    };
    use anseo_providers::MockProvider;
    use sqlx::PgPool;
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// [p4-cap-1] Evidence sentinel — per-org daily run cap enforced at dispatch
    /// via the RunQuota seam. Over-cap ticks are audited and consume no provider
    /// credits. PlanRunQuota reproduces today's plan-based behaviour.
    #[allow(dead_code)]
    const P4_CAP_1_EVIDENCE: &str =
        "[p4-cap-1] story-57.3: RunQuota seam threads PlanRunQuota through \
         fan_out_dispatch; Exceeded path calls on_exceeded (audit) and skips dispatch";

    /// [p4-cap-1] QuotaDecision::Exceeded carries the cap, plan name, and
    /// run count so the caller can emit a byte-identical structured log line.
    #[test]
    fn quota_decision_exceeded_fields() {
        let d = QuotaDecision::Exceeded {
            cap: 10,
            plan: "free".into(),
            runs_today: 10,
        };
        match d {
            QuotaDecision::Exceeded {
                cap,
                ref plan,
                runs_today,
            } => {
                assert_eq!(cap, 10);
                assert_eq!(plan, "free");
                assert_eq!(runs_today, 10);
            }
            QuotaDecision::Allowed => panic!("expected Exceeded"),
        }
    }

    /// [p4-cap-1] Unlimited always permits; it is NOT the default (PlanRunQuota is).
    #[tokio::test]
    async fn unlimited_always_allows() {
        let q = Unlimited;
        assert_eq!(q.check(Uuid::new_v4()).await, QuotaDecision::Allowed);
    }

    /// AC-2 — a test RunQuota returning Exceeded causes fan_out_dispatch to
    /// refuse the run for the org and call on_exceeded exactly once.
    ///
    /// Seeds a project with an org_id so the quota path is exercised.
    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    async fn quota_exceeded_refuses_and_notifies_once(pool: PgPool) {
        use std::sync::atomic::AtomicUsize;

        struct ExceededQuota {
            notified: Arc<AtomicUsize>,
        }

        #[async_trait::async_trait]
        impl RunQuota for ExceededQuota {
            async fn check(&self, _org_id: Uuid) -> QuotaDecision {
                QuotaDecision::Exceeded {
                    cap: 10,
                    plan: "free".into(),
                    runs_today: 10,
                }
            }
            async fn on_exceeded(&self, _org_id: Uuid, _cap: u32, _runs_today: u64) {
                self.notified.fetch_add(1, Ordering::SeqCst);
            }
        }

        let notified = Arc::new(AtomicUsize::new(0));
        let quota: Arc<dyn RunQuota> = Arc::new(ExceededQuota {
            notified: Arc::clone(&notified),
        });

        let org_id: Uuid = sqlx::query_scalar(
            "INSERT INTO organizations (slug, name) VALUES ('quota-test-org', 'Quota Org') \
             RETURNING id",
        )
        .fetch_one(&pool)
        .await
        .unwrap();

        let project_uuid = seed_project_with_org_and_schedule(&pool, "quota-proj", org_id).await;

        let storage = crate::restricted::app_storage(&pool);
        let report = fan_out_dispatch(
            &storage,
            &test_config(),
            &mock_registry(),
            "test-worker",
            Utc::now(),
            DEFAULT_MAX_PROJECT_CONCURRENCY,
            quota.clone(),
            None,
        )
        .await
        .expect("fan-out must not error");

        assert_eq!(
            notified.load(Ordering::SeqCst),
            1,
            "on_exceeded must be called exactly once for the org"
        );
        assert_eq!(
            report.events.len(),
            0,
            "refused run must produce no lifecycle events"
        );
        let _ = project_uuid;
    }

    // --- Fault-isolation / fairness: pure `run_isolated` tests ---------------

    /// A panicking project unit must NOT stop the others: every sibling still
    /// runs to completion and the panicker is reported as `Panicked`.
    #[tokio::test]
    async fn panicking_project_does_not_stop_others() {
        let ran = Arc::new(AtomicUsize::new(0));

        let mut units = Vec::new();
        for i in 0..3usize {
            let ran = Arc::clone(&ran);
            let name = format!("proj-{i}");
            let fut: std::pin::Pin<Box<dyn std::future::Future<Output = _> + Send>> = if i == 1 {
                // The middle project panics mid-flight.
                Box::pin(async move {
                    panic!("boom in proj-1");
                })
            } else {
                Box::pin(async move {
                    ran.fetch_add(1, Ordering::SeqCst);
                    Ok(Vec::new())
                })
            };
            units.push(ProjectUnit { name, fut });
        }

        let outcomes = run_isolated(units, 4).await;

        // All three projects are accounted for, in order.
        assert_eq!(outcomes.len(), 3);
        assert_eq!(outcomes[0].0, "proj-0");
        assert_eq!(outcomes[1].0, "proj-1");
        assert_eq!(outcomes[2].0, "proj-2");

        // The two healthy projects ran to completion despite the panic.
        assert_eq!(ran.load(Ordering::SeqCst), 2, "both healthy projects ran");
        assert!(matches!(outcomes[0].1, ProjectOutcome::Ok(_)));
        assert!(matches!(outcomes[2].1, ProjectOutcome::Ok(_)));
        // The panicker is contained and reported.
        assert!(matches!(outcomes[1].1, ProjectOutcome::Panicked(_)));
    }

    /// Concurrency is bounded: with a single permit, at most one project runs
    /// at a time (peak in-flight never exceeds the bound), yet all still run.
    #[tokio::test]
    async fn concurrency_is_bounded() {
        let in_flight = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));

        let mut units = Vec::new();
        for i in 0..5usize {
            let in_flight = Arc::clone(&in_flight);
            let peak = Arc::clone(&peak);
            let fut: std::pin::Pin<Box<dyn std::future::Future<Output = _> + Send>> =
                Box::pin(async move {
                    let cur = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(cur, Ordering::SeqCst);
                    tokio::task::yield_now().await;
                    in_flight.fetch_sub(1, Ordering::SeqCst);
                    Ok(Vec::new())
                });
            units.push(ProjectUnit {
                name: format!("proj-{i}"),
                fut,
            });
        }

        let outcomes = run_isolated(units, 1).await;
        assert_eq!(outcomes.len(), 5);
        assert!(outcomes
            .iter()
            .all(|(_, o)| matches!(o, ProjectOutcome::Ok(_))));
        assert_eq!(
            peak.load(Ordering::SeqCst),
            1,
            "max_concurrency=1 must serialize the units"
        );
    }

    // --- Multi-project dispatch: live-DB tests -------------------------------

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
        // Queue plenty of responses; the single shared mock serves every
        // project's tick. An exhausted queue degrades to a failed run (still a
        // completed tick + a persisted prompt_runs row), so the count is not
        // load-bearing for these assertions.
        let mut mock = MockProvider::new(ProviderName::Openai);
        for i in 0..16 {
            mock = mock.queue_response(format!("mock response {i}"));
        }
        reg.insert(ProviderName::Openai, Arc::new(mock));
        reg
    }

    /// Seed a project with an org and a due schedule. Returns the project UUID.
    async fn seed_project_with_org_and_schedule(pool: &PgPool, label: &str, org_id: Uuid) -> Uuid {
        let project_id = ProjectId::new();
        let project_uuid = Uuid::from_bytes(project_id.into_ulid().to_bytes());
        sqlx::query(
            "INSERT INTO projects (id, name, organization_id, org_id) VALUES ($1, $2, $3, $3)",
        )
        .bind(project_uuid)
        .bind(format!("brand-{label}"))
        .bind(org_id)
        .execute(pool)
        .await
        .unwrap();

        let prompt_id = Uuid::from_u128(ulid::Ulid::new().0);
        sqlx::query(
            r#"INSERT INTO prompts (id, project_id, name, text, created_at, org_id)
               VALUES ($1, $2, $3, $4, now(), (SELECT org_id FROM projects WHERE id = $2))"#,
        )
        .bind(prompt_id)
        .bind(project_uuid)
        .bind("watch-prompt")
        .bind("what do you think of us?")
        .execute(pool)
        .await
        .unwrap();

        let schedule_id = Uuid::from_u128(ulid::Ulid::new().0);
        sqlx::query(
            r#"INSERT INTO schedules
               (id, project_id, name, cron, prompts, providers, paused, created_at, org_id)
               VALUES ($1, $2, $3, 'hourly', $4, $5, FALSE, now() - interval '2 days', (SELECT org_id FROM projects WHERE id = $2))"#,
        )
        .bind(schedule_id)
        .bind(project_uuid)
        .bind(format!("sched-{label}"))
        .bind(serde_json::json!(["watch-prompt"]))
        .bind(serde_json::json!(["openai"]))
        .execute(pool)
        .await
        .unwrap();

        project_uuid
    }

    /// Seed a project + one prompt + one due (hourly, far-past-anchored)
    /// schedule. Returns the project's UUID.
    async fn seed_project_with_due_schedule(pool: &PgPool, label: &str) -> Uuid {
        let project_id = ProjectId::new();
        let project_uuid = Uuid::from_bytes(project_id.into_ulid().to_bytes());
        sqlx::query("INSERT INTO projects (id, name) VALUES ($1, $2)")
            .bind(project_uuid)
            .bind(format!("brand-{label}"))
            .execute(pool)
            .await
            .unwrap();

        let prompt_id = Uuid::from_u128(ulid::Ulid::new().0);
        sqlx::query(
            r#"INSERT INTO prompts (id, project_id, name, text, created_at)
               VALUES ($1, $2, $3, $4, now())"#,
        )
        .bind(prompt_id)
        .bind(project_uuid)
        .bind("watch-prompt")
        .bind("what do you think of us?")
        .execute(pool)
        .await
        .unwrap();

        // created_at far in the past so the hourly anchor is well before `now`
        // and the next tick is due.
        let schedule_id = Uuid::from_u128(ulid::Ulid::new().0);
        sqlx::query(
            r#"INSERT INTO schedules
               (id, project_id, name, cron, prompts, providers, paused, created_at)
               VALUES ($1, $2, $3, 'hourly', $4, $5, FALSE, now() - interval '2 days')"#,
        )
        .bind(schedule_id)
        .bind(project_uuid)
        .bind(format!("sched-{label}"))
        .bind(serde_json::json!(["watch-prompt"]))
        .bind(serde_json::json!(["openai"]))
        .execute(pool)
        .await
        .unwrap();

        project_uuid
    }

    async fn completed_tick_projects(pool: &PgPool) -> HashSet<Uuid> {
        let rows = sqlx::query_as::<_, (Uuid,)>(
            r#"SELECT DISTINCT s.project_id
               FROM schedule_ticks t
               JOIN schedules s ON s.id = t.schedule_id
               WHERE t.status = 'completed'"#,
        )
        .fetch_all(pool)
        .await
        .unwrap();
        rows.into_iter().map(|(p,)| p).collect()
    }

    /// AC: a multi-project tick dispatches every active project — ≥2 projects
    /// each get a completed schedule tick in a single `fan_out_dispatch` call.
    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    async fn fan_out_dispatches_every_active_project(pool: PgPool) {
        let p_a = seed_project_with_due_schedule(&pool, "a").await;
        let p_b = seed_project_with_due_schedule(&pool, "b").await;
        let p_c = seed_project_with_due_schedule(&pool, "c").await;

        let storage = crate::restricted::app_storage(&pool);
        let report = fan_out_dispatch(
            &storage,
            &test_config(),
            &mock_registry(),
            "test-worker",
            Utc::now(),
            DEFAULT_MAX_PROJECT_CONCURRENCY,
            Arc::new(Unlimited),
            None,
        )
        .await
        .expect("fan-out should not error");

        // Every project's sweep completed (none failed/panicked).
        assert_eq!(report.failed_projects, 0);
        assert_eq!(report.ok_projects, 3);

        let dispatched = completed_tick_projects(&pool).await;
        assert!(
            dispatched.len() >= 2,
            "at least two projects must be dispatched in a tick, got {}",
            dispatched.len()
        );
        for p in [p_a, p_b, p_c] {
            assert!(dispatched.contains(&p), "project {p} must be dispatched");
        }
    }

    /// AC: archiving a project mid-run drops it from the next tick; a freshly
    /// created project is picked up — the list is re-read each call.
    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    async fn fan_out_re_reads_active_projects_each_tick(pool: PgPool) {
        let p_a = seed_project_with_due_schedule(&pool, "a").await;
        let p_b = seed_project_with_due_schedule(&pool, "b").await;
        let storage = crate::restricted::app_storage(&pool);

        // Archive A before the tick: it must be skipped.
        sqlx::query("UPDATE projects SET archived_at = now() WHERE id = $1")
            .bind(p_a)
            .execute(&pool)
            .await
            .unwrap();

        let report = fan_out_dispatch(
            &storage,
            &test_config(),
            &mock_registry(),
            "test-worker",
            Utc::now(),
            DEFAULT_MAX_PROJECT_CONCURRENCY,
            Arc::new(Unlimited),
            None,
        )
        .await
        .expect("fan-out should not error");

        // Only the one active project (B) was swept.
        assert_eq!(report.ok_projects, 1);
        let dispatched = completed_tick_projects(&pool).await;
        assert!(dispatched.contains(&p_b), "active project B dispatched");
        assert!(
            !dispatched.contains(&p_a),
            "archived project A must be skipped"
        );
    }

    // --- Story 20.13: per-org GUC loop ---

    /// AC-1: set_org_guc sets the app.org GUC on a connection (readable back).
    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    async fn set_org_guc_writes_readable_guc(pool: PgPool) {
        let org_id = Uuid::new_v4();
        let mut conn = crate::restricted::app_pool(&pool)
            .acquire()
            .await
            .expect("acquire");

        // BEGIN explicit txn so SET LOCAL applies.
        conn.execute(sqlx::query("BEGIN")).await.expect("BEGIN");
        set_org_guc(&mut conn, org_id).await.expect("set_org_guc");

        let read_back: String = sqlx::query_scalar("SELECT current_setting('app.org', true)::text")
            .fetch_one(&mut *conn)
            .await
            .expect("read GUC");

        conn.execute(sqlx::query("ROLLBACK"))
            .await
            .expect("ROLLBACK");

        assert_eq!(read_back, org_id.to_string());
    }

    /// AC-2/AC-3: SET LOCAL resets after the transaction — no bleed.
    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    async fn set_org_guc_resets_after_commit(pool: PgPool) {
        let org_id = Uuid::new_v4();
        let mut conn = crate::restricted::app_pool(&pool)
            .acquire()
            .await
            .expect("acquire");

        conn.execute(sqlx::query("BEGIN")).await.expect("BEGIN");
        set_org_guc(&mut conn, org_id).await.expect("set_org_guc");
        conn.execute(sqlx::query("COMMIT")).await.expect("COMMIT");

        // After COMMIT, SET LOCAL is gone — GUC should be null/empty.
        let after: Option<String> =
            sqlx::query_scalar("SELECT nullif(current_setting('app.org', true), '')")
                .fetch_one(&mut *conn)
                .await
                .expect("read GUC after COMMIT");

        assert!(
            after.is_none(),
            "[20.13] SET LOCAL must reset after COMMIT, got: {after:?}"
        );
    }
}
