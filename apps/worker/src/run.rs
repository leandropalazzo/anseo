//! Reusable poll-loop entrypoint for the background worker.
//!
//! The worker binary (`src/main.rs`) is a thin wrapper that wires telemetry +
//! signal handling and then calls [`run_poll_loop`]. The same loop is reused
//! **in-process** by `anseo serve` (Story 37.1), which boots the HTTP API and
//! the worker in a single binary and drives the loop as a supervised tokio
//! task. Hoisting the loop into the library is what lets both the standalone
//! `anseo-worker` binary and the folded `anseo serve` supervisor share one
//! implementation instead of duplicating the dispatch/reaper/webhook/ETL sweep.

use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anseo_comms::transactional::Mailer;
use anseo_scheduler::events::{LifecycleEvent, SchedulePayload};
use anseo_scheduler::transport::publish;
use anseo_scheduler::webhooks::fanout::enqueue_lifecycle_event;
use anseo_scheduler::webhooks::poller::{poll_once, DEFAULT_BATCH_LIMIT, DEFAULT_DELIVERY_TIMEOUT};
use anseo_scheduler::webhooks::tick::DispatchResult;
use anseo_scheduler::worker::reap_orphans;
use anseo_storage::Storage;
use uuid::Uuid;

use crate::etl::{drain_etl_jobs, in_project_org, run_migration};
use crate::notifications::{deliver_credit_thresholds, deliver_outbox, reconcile_memberships};
use crate::verification::{HickoryTxtResolver, REVERIFY_INTERVAL};
use crate::{DEFAULT_ETL_CITATION_LIMIT, DEFAULT_ETL_DAYS, DEFAULT_ETL_MAX_JOBS_PER_SWEEP};

/// Seconds between poll sweeps. Mirrors the legacy binary constant.
pub const POLL_INTERVAL_SECONDS: u64 = 5;

/// Story 66.3 — minimum interval between email delivery sweeps.
pub const EMAIL_SWEEP_INTERVAL: Duration = Duration::from_secs(30);

/// Story 47.1 — minimum interval between site-analytics maintenance runs
/// (nightly rollup + retention). Daily cadence, same as re-verification.
pub const SITE_MAINT_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// Story 60.2 — minimum interval between billing maintenance sweeps.
/// Top-up expiry and monthly renewal run once per hour so allocations expire
/// within one hour of their `expires_at` timestamp.
pub const BILLING_MAINT_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// Story 47.1 — raw `site_events` rows older than this are deleted by the
/// retention job (the aggregate rollup table is preserved).
pub const SITE_EVENT_RETENTION_DAYS: i64 = 30;

/// Deployment-wide substrate the per-tick fan-out clones per project: the base
/// `Config` (provider keys + concurrency), the live `ProviderRegistry`, and the
/// `RunQuota` that gates per-org daily dispatch. When `None`, schedule dispatch
/// is inert (reaper + webhooks + ETL still run), matching the binary's "no
/// readable config / registry" degraded mode.
pub struct DispatchContext {
    pub config: anseo_core::Config,
    pub registry: anseo_providers::ProviderRegistry,
    pub worker_id: String,
    /// Per-org daily run quota. The default is `PlanRunQuota` (billing-backed),
    /// threaded through `fan_out_dispatch` each tick. Story 57.14 replaces
    /// this with `anseo_core::quota::Unlimited` for OSS deployments.
    pub run_quota: Arc<dyn anseo_core::quota::RunQuota>,
    /// Story 60.3 — optional credit-gate hook. When `Some`, a pre-flight
    /// debit is committed before each LLM provider call during schedule
    /// dispatch. `None` means no credit gating (OSS / degraded mode).
    pub credit_gate: Option<Arc<dyn anseo_providers::PreFlightHook>>,
    /// Story 70.3 — a hosted deployment (`ANSEO_AUTH_PROVIDER=workos`) bills
    /// every project's runs, including those of the default organization.
    pub hosted: bool,
}

/// Whether `ANSEO_AUTH_PROVIDER` selects hosted mode. An unrecognised value is
/// treated as hosted, so a typo cannot leave runs unbilled.
pub fn hosted_from_auth_provider(value: Option<&str>) -> bool {
    !matches!(value.map(str::trim), None | Some("") | Some("legacy"))
}

/// Run the worker poll loop until `shutdown` resolves.
///
/// Each tick reaps abandoned ticks, fans schedule dispatch out across every
/// active project (bounded + fault-isolated; see [`crate::dispatch`]), drains
/// the webhook queue, and drains enqueued ClickHouse ETL jobs. Every sweep is
/// individually error-contained so one failing subsystem never wedges the rest
/// or the loop. Returns once `shutdown` fires (graceful) — the caller is
/// responsible for installing the signal source (the standalone binary uses
/// SIGINT/SIGTERM; `anseo serve` shares one shutdown broadcast across the API
/// and worker).
pub async fn run_poll_loop(
    storage: &Storage,
    dispatch: Option<&DispatchContext>,
    shutdown: impl Future<Output = ()>,
) -> anyhow::Result<()> {
    let pool = storage.pool().clone();

    let http_client = reqwest::Client::builder()
        .user_agent("anseo-webhook-dispatcher/0.1")
        .build()?;

    // Story 43.2 (AC-5): production DNS resolver for the daily re-verification
    // sweep. Built once (system resolver config) and reused across ticks. The
    // sweep itself is gated to at most once per [`REVERIFY_INTERVAL`] via the
    // `last_reverify` instant below — a simple in-process daily cadence.
    let reverify_resolver = HickoryTxtResolver::new();
    let mut last_reverify: Option<Instant> = None;

    // Story 47.1 — nightly site-event rollup + 30-day raw retention. Same
    // in-process daily cadence as re-verification; gated by `last_site_maint`.
    let mut last_site_maint: Option<Instant> = None;

    // Story 60.2 — hourly billing maintenance: each job has its own independent
    // timer (D9: shared timer caused jobs 2 and 3 to always skip).
    let mut last_topup_expiry: Option<Instant> = None;
    let mut last_monthly_renewal: Option<Instant> = None;
    let mut last_cancellation_downgrade: Option<Instant> = None;
    // Story 60.3 — pending-refund reconciliation sweep (crash-recovery).
    let mut last_pending_refund_recon: Option<Instant> = None;

    // Story 66.3 — billing and welcome email, hosted deployments only.
    let hosted = hosted_from_auth_provider(std::env::var("ANSEO_AUTH_PROVIDER").ok().as_deref());
    let mailer = match hosted.then(Mailer::from_env).transpose() {
        Ok(mailer) => mailer.flatten(),
        Err(err) => {
            tracing::error!(event = "email.misconfigured", error = %err, "email is disabled");
            None
        }
    };
    let mut last_email_sweep: Option<Instant> = None;
    // Story 66.3 — memberships stored before mapping, hosted deployments only.
    // Independent of the mail settings: syncing access must not need email.
    let mut last_membership_sweep: Option<Instant> = None;

    tokio::pin!(shutdown);

    let mut poll = tokio::time::interval(Duration::from_secs(POLL_INTERVAL_SECONDS));
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    tracing::info!(event = "worker.ready", "worker ready; entering poll loop");

    loop {
        tokio::select! {
            biased;
            _ = &mut shutdown => {
                tracing::info!(event = "service.shutdown", "shutdown signal received");
                break;
            }
            _ = poll.tick() => {
                run_tick(storage, &pool, dispatch, &http_client).await;
                maybe_run_reverification(storage, &reverify_resolver, &mut last_reverify).await;
                maybe_run_site_event_maintenance(storage, &mut last_site_maint).await;
                maybe_run_topup_expiry(storage, &mut last_topup_expiry).await;
                maybe_run_monthly_renewal(storage, &mut last_monthly_renewal).await;
                maybe_run_scheduled_cancellation_downgrade(storage, &mut last_cancellation_downgrade).await;
                maybe_run_pending_refund_reconciliation(storage, &mut last_pending_refund_recon).await;
                maybe_reconcile_memberships(storage, hosted, &mut last_membership_sweep).await;
                if let Some(mailer) = &mailer {
                    maybe_deliver_email(storage, mailer, &mut last_email_sweep).await;
                }
            }
        }
    }

    Ok(())
}

/// Story 66.3 — send due credit, dunning and welcome email.
async fn maybe_deliver_email(storage: &Storage, mailer: &Mailer, last_run: &mut Option<Instant>) {
    if last_run.is_some_and(|last| last.elapsed() < EMAIL_SWEEP_INTERVAL) {
        return;
    }
    *last_run = Some(Instant::now());

    if let Err(err) = deliver_outbox(storage, mailer).await {
        tracing::warn!(event = "email.outbox_sweep_failed", error = %err);
    }
    if let Err(err) = deliver_credit_thresholds(storage, mailer).await {
        tracing::warn!(event = "email.credit_sweep_failed", error = %err);
    }
}

/// Story 66.3 AC5 — apply the stored WorkOS memberships of mapped members that
/// are not applied yet, which are mostly those that arrived before their
/// organization or operator was mapped. Runs on hosted deployments whether or
/// not email is configured, on the same cadence as the email sweep.
async fn maybe_reconcile_memberships(
    storage: &Storage,
    hosted: bool,
    last_run: &mut Option<Instant>,
) {
    if !hosted || last_run.is_some_and(|last| last.elapsed() < EMAIL_SWEEP_INTERVAL) {
        return;
    }
    *last_run = Some(Instant::now());
    if let Err(err) = reconcile_memberships(storage).await {
        tracing::warn!(event = "workos.membership_reconcile_failed", error = %err);
    }
}

/// Daily DNS re-verification cadence (Story 43.2 AC-5). Runs the storage job
/// [`anseo_storage::repositories::verification::run_reverification_job`] at most
/// once per [`REVERIFY_INTERVAL`], revoking any dns_txt-verified entity whose
/// challenge TXT record has been removed. Gated by an in-process "last run"
/// instant rather than a separate scheduler so it adds no infrastructure; the
/// first poll tick after boot runs one sweep, then daily thereafter. Errors are
/// logged and retried on the next due tick — a failed sweep never wedges the
/// poll loop.
async fn maybe_run_reverification(
    storage: &Storage,
    resolver: &HickoryTxtResolver,
    last_reverify: &mut Option<Instant>,
) {
    let due = match last_reverify {
        Some(last) => last.elapsed() >= REVERIFY_INTERVAL,
        None => true,
    };
    if !due {
        return;
    }
    *last_reverify = Some(Instant::now());

    match anseo_storage::repositories::verification::run_reverification_job(storage, resolver).await
    {
        Ok(revoked) => {
            if revoked > 0 {
                tracing::info!(
                    event = "verification.reverify_swept",
                    revoked,
                    "daily DNS re-verification revoked entities with removed TXT records"
                );
            }
        }
        Err(err) => tracing::warn!(
            event = "verification.reverify_failed",
            error = %err,
            "daily DNS re-verification sweep failed; will retry next due tick"
        ),
    }
}

/// Daily site-analytics maintenance cadence (Story 47.1). Runs at most once per
/// [`SITE_MAINT_INTERVAL`]: (1) aggregate raw `site_events` into
/// `site_event_rollups` by `(event_type, day)`, then (2) delete raw rows older
/// than [`SITE_EVENT_RETENTION_DAYS`] (the rollup table is preserved — A2:
/// aggregate-only survives retention). Same no-infrastructure in-process pattern
/// as [`maybe_run_reverification`]: the first poll tick after boot runs once,
/// then daily. Errors are logged and retried next due tick — a failed sweep
/// never wedges the poll loop, and rollup runs before retention so we never
/// delete raw rows that haven't been aggregated yet.
async fn maybe_run_site_event_maintenance(storage: &Storage, last_run: &mut Option<Instant>) {
    let due = match last_run {
        Some(last) => last.elapsed() >= SITE_MAINT_INTERVAL,
        None => true,
    };
    if !due {
        return;
    }
    *last_run = Some(Instant::now());

    let repo = storage.site_events();
    match repo.compute_rollups().await {
        Ok(buckets) => tracing::info!(
            event = "site_events.rollup_computed",
            buckets,
            "nightly site-event rollup computed"
        ),
        Err(err) => {
            tracing::warn!(
                event = "site_events.rollup_failed",
                error = %err,
                "site-event rollup failed; skipping retention this cycle to avoid losing un-aggregated rows"
            );
            return;
        }
    }

    match repo.prune_raw_older_than(SITE_EVENT_RETENTION_DAYS).await {
        Ok(deleted) => {
            if deleted > 0 {
                tracing::info!(
                    event = "site_events.retention_pruned",
                    deleted,
                    retention_days = SITE_EVENT_RETENTION_DAYS,
                    "pruned raw site-events past retention window"
                );
            }
        }
        Err(err) => tracing::warn!(
            event = "site_events.retention_failed",
            error = %err,
            "site-event retention prune failed; will retry next due tick"
        ),
    }
}

/// Body of one poll sweep, extracted so the loop above stays readable. All
/// errors are contained here (logged + retried next tick).
async fn run_tick(
    storage: &Storage,
    pool: &sqlx::PgPool,
    dispatch: Option<&DispatchContext>,
    http_client: &reqwest::Client,
) {
    // Reaper sweep: roll forward abandoned `claimed` ticks past the idle window.
    match reap_orphans(pool).await {
        Ok(reaped) => {
            for tick in &reaped {
                let payload = SchedulePayload {
                    event_id: Uuid::from_u128(ulid::Ulid::new().0),
                    project_id: tick.project_id,
                    schedule_id: tick.schedule_id,
                    schedule_name: tick.schedule_name.clone(),
                    tick_id: tick.tick_id,
                    tick_ts: tick.tick_ts,
                    emitted_at: chrono::Utc::now(),
                };
                let event = LifecycleEvent::TickRolledForward(payload);
                if let Err(err) = publish(pool, &event).await {
                    tracing::warn!(
                        event = "worker.publish_failed",
                        error = %err,
                        "failed to publish rolled-forward event"
                    );
                }
                if let Err(err) = enqueue_lifecycle_event(storage, &event).await {
                    tracing::warn!(
                        event = "worker.fanout_failed",
                        error = %err,
                        "failed to enqueue webhook deliveries"
                    );
                }
            }
            if !reaped.is_empty() {
                tracing::info!(
                    event = "worker.reaper_swept",
                    count = reaped.len(),
                    "reaped abandoned ticks"
                );
            }
        }
        Err(err) => tracing::warn!(
            event = "worker.reaper_failed",
            error = %err,
            "reaper sweep failed; will retry on next tick"
        ),
    }

    // Story 36.4 — multi-project fan-out. Re-read the active project list each
    // tick and dispatch every project's due ticks scoped to its own brand
    // overlay, in bounded fault-isolated tasks. Inert when config/registry were
    // unavailable at boot.
    if let Some(ctx) = dispatch {
        let dispatched = match (ctx.hosted, ctx.credit_gate.clone()) {
            (true, Some(gate)) => Some(
                crate::dispatch::fan_out_hosted_dispatch(
                    storage,
                    &ctx.config,
                    &ctx.registry,
                    &ctx.worker_id,
                    chrono::Utc::now(),
                    crate::dispatch::DEFAULT_MAX_PROJECT_CONCURRENCY,
                    Arc::clone(&ctx.run_quota),
                    gate,
                )
                .await,
            ),
            (true, None) => {
                tracing::error!(
                    event = "worker.dispatch.no_credit_gate",
                    "hosted schedule dispatch needs a credit gate; skipping this tick"
                );
                None
            }
            (false, gate) => Some(
                crate::dispatch::fan_out_dispatch(
                    storage,
                    &ctx.config,
                    &ctx.registry,
                    &ctx.worker_id,
                    chrono::Utc::now(),
                    crate::dispatch::DEFAULT_MAX_PROJECT_CONCURRENCY,
                    Arc::clone(&ctx.run_quota),
                    gate,
                )
                .await,
            ),
        };
        if let Some(dispatched) = dispatched {
            match dispatched {
                Ok(report) => {
                    for event in &report.events {
                        if let Err(err) = publish(pool, event).await {
                            tracing::warn!(
                                event = "worker.publish_failed",
                                error = %err,
                                "failed to publish schedule dispatch event"
                            );
                        }
                        if let Err(err) = enqueue_lifecycle_event(storage, event).await {
                            tracing::warn!(
                                event = "worker.fanout_failed",
                                error = %err,
                                "failed to enqueue webhook deliveries for dispatch event"
                            );
                        }
                    }
                    if report.failed_projects > 0 {
                        tracing::warn!(
                            event = "worker.fanout.partial",
                            ok_projects = report.ok_projects,
                            failed_projects = report.failed_projects,
                            "some project sweeps failed this tick; others proceeded"
                        );
                    }
                }
                Err(err) => tracing::warn!(
                    event = "worker.dispatch_failed",
                    error = %err,
                    "project fan-out sweep failed; will retry on next tick"
                ),
            }
        }
    }

    // Story 12.4: drive the webhook dispatcher in the same tick.
    match poll_once(
        storage,
        http_client,
        DEFAULT_BATCH_LIMIT,
        DEFAULT_DELIVERY_TIMEOUT,
    )
    .await
    {
        Ok(results) => {
            let mut delivered = 0u32;
            let mut retrying = 0u32;
            let mut dropped = 0u32;
            let mut auto_disabled = 0u32;
            for r in &results {
                match r {
                    DispatchResult::Delivered => delivered += 1,
                    DispatchResult::Retrying => retrying += 1,
                    DispatchResult::DroppedPermanent => dropped += 1,
                    DispatchResult::DroppedAndWebhookAutoDisabled => auto_disabled += 1,
                }
            }
            if !results.is_empty() {
                tracing::info!(
                    event = "webhook.poll_swept",
                    delivered,
                    retrying,
                    dropped,
                    auto_disabled,
                    "webhook dispatch poll complete"
                );
            }
        }
        Err(err) => tracing::warn!(
            event = "webhook.poll_failed",
            error = %err,
            "webhook poll sweep failed; will retry on next tick"
        ),
    }

    // Story 31-4: drain enqueued ClickHouse ETL jobs in the same tick.
    let etl_runner = |job| {
        in_project_org(
            pool,
            job,
            run_migration(pool, job, DEFAULT_ETL_DAYS, DEFAULT_ETL_CITATION_LIMIT),
        )
    };
    match drain_etl_jobs(pool, DEFAULT_ETL_MAX_JOBS_PER_SWEEP, etl_runner).await {
        Ok(processed) if processed > 0 => {
            tracing::info!(event = "etl.sweep_complete", processed, "drained ETL jobs")
        }
        Ok(_) => {}
        Err(err) => tracing::warn!(
            event = "etl.sweep_failed",
            error = %err,
            "ETL job sweep failed; will retry on next tick"
        ),
    }
}

/// Story 60.2 — Hourly top-up expiry sweep (AC7).
///
/// Iterates all organizations (D9: query on `organizations`, not FORCE RLS tables,
/// so the sweep works under NOSUPERUSER NOBYPASSRLS), then opens a per-org
/// transaction and calls `BillingRepo::expire_due_topups_in_tx` for each. The
/// repository method returns 0 quickly when nothing is due.
///
/// Errors are logged and do not wedge the loop — the sweep retries next due tick.
/// Gated to at most once per [`BILLING_MAINT_INTERVAL`] to avoid hammering the DB.
pub async fn maybe_run_topup_expiry(storage: &Storage, last_run: &mut Option<Instant>) {
    let due = match last_run {
        Some(last) => last.elapsed() >= BILLING_MAINT_INTERVAL,
        None => true,
    };
    if !due {
        return;
    }
    *last_run = Some(Instant::now());

    let pool = storage.pool();
    let repo = storage.billing();

    // D9: Query `organizations` (no RLS) instead of FORCE RLS tables that return
    // 0 rows under NOSUPERUSER NOBYPASSRLS when app.org is unset.
    let org_ids: Vec<uuid::Uuid> = match sqlx::query_scalar("SELECT id FROM organizations")
        .fetch_all(pool)
        .await
    {
        Ok(ids) => ids,
        Err(err) => {
            tracing::warn!(
                event = "billing.topup_expiry_failed",
                error = %err,
                "topup expiry sweep: failed to query organizations; will retry"
            );
            return;
        }
    };

    if org_ids.is_empty() {
        return;
    }

    let mut total_orgs_swept = 0u32;
    let mut total_qcr_expired: i64 = 0;

    for org_id in org_ids {
        match repo.expire_due_topups(org_id).await {
            Ok(expired) if expired > 0 => {
                total_orgs_swept += 1;
                total_qcr_expired += i64::from(expired);
                tracing::info!(
                    event = "billing.topup_expired",
                    %org_id,
                    expired_qcr = expired,
                    "expired due top-up allocations"
                );
            }
            Ok(_) => {
                // Nothing expired for this org.
            }
            Err(err) => tracing::warn!(
                event = "billing.topup_expiry_failed",
                %org_id,
                error = %err,
                "topup expiry: query failed for org; skipping"
            ),
        }
    }

    if total_qcr_expired > 0 {
        tracing::info!(
            event = "billing.topup_expiry_swept",
            total_orgs_swept,
            total_qcr_expired,
            "topup expiry sweep complete"
        );
    }
}

/// Story 60.2 — Hourly monthly-credit renewal sweep.
///
/// Iterates all organizations (D9: query on `organizations`, not FORCE RLS
/// tables) and delegates renewal logic to `lazy_apply_monthly_renewal_in_tx`
/// per org.  That method checks `billing_interval = 'year'` and
/// `monthly_reset_at <= now()` inside the per-org transaction (D10).
///
/// Errors are logged and do not wedge the loop.
pub async fn maybe_run_monthly_renewal(storage: &Storage, last_run: &mut Option<Instant>) {
    let due = match last_run {
        Some(last) => last.elapsed() >= BILLING_MAINT_INTERVAL,
        None => true,
    };
    if !due {
        return;
    }
    *last_run = Some(Instant::now());

    let pool = storage.pool();

    // D9: Query `organizations` (no RLS) instead of FORCE RLS join query.
    let org_ids: Vec<uuid::Uuid> = match sqlx::query_scalar("SELECT id FROM organizations")
        .fetch_all(pool)
        .await
    {
        Ok(ids) => ids,
        Err(err) => {
            tracing::warn!(
                event = "billing.monthly_renewal_failed",
                error = %err,
                "monthly renewal sweep: failed to query organizations; will retry"
            );
            return;
        }
    };

    if org_ids.is_empty() {
        return;
    }

    let mut renewed = 0usize;
    for org_id in &org_ids {
        let result: Result<bool, Box<dyn std::error::Error + Send + Sync>> = async {
            let mut tx = storage.begin_in_org(*org_id).await?;
            // D10: lazy_apply_monthly_renewal_in_tx handles all filtering and
            // dedup internally (checks billing_interval='year', anchor-based reset).
            let did_renew = storage
                .billing()
                .lazy_apply_monthly_renewal_in_tx(&mut tx, *org_id)
                .await?;
            if did_renew {
                tx.commit().await?;
            } else {
                tx.rollback().await.ok();
            }
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(did_renew)
        }
        .await;

        match result {
            Ok(true) => renewed += 1,
            Ok(false) => {}
            Err(err) => {
                tracing::warn!(
                    event = "billing.monthly_renewal_error",
                    org_id = %org_id,
                    error = %err,
                );
            }
        }
    }

    if renewed > 0 {
        tracing::info!(
            event = "billing.monthly_renewal_complete",
            orgs_renewed = renewed,
            "monthly credit renewal: {} orgs renewed",
            renewed
        );
    }
}

/// Story 60.2 — Hourly scheduled-cancellation downgrade sweep.
///
/// Iterates all organizations (D9: query on `organizations`, not FORCE RLS
/// tables) and applies the Free-plan downgrade for orgs where
/// `cancel_at_period_end = true AND current_period_end <= now()`.
/// The per-org transaction re-checks the condition with a row lock before mutating.
///
/// Errors are logged and do not wedge the loop.
pub async fn maybe_run_scheduled_cancellation_downgrade(
    storage: &Storage,
    last_run: &mut Option<Instant>,
) {
    let due = match last_run {
        Some(last) => last.elapsed() >= BILLING_MAINT_INTERVAL,
        None => true,
    };
    if !due {
        return;
    }
    *last_run = Some(Instant::now());

    let pool = storage.pool();

    // D9: Query `organizations` (no RLS) instead of FORCE RLS org_entitlements.
    // The per-org transaction will re-check the cancellation condition safely.
    let org_ids: Vec<uuid::Uuid> = match sqlx::query_scalar("SELECT id FROM organizations")
        .fetch_all(pool)
        .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(
                event = "billing.cancellation_downgrade_failed",
                error = %err,
                "cancellation downgrade sweep: failed to query organizations; will retry"
            );
            return;
        }
    };

    // Alias for readability in the loop below.
    let overdue = org_ids;

    if overdue.is_empty() {
        return;
    }

    let mut downgraded = 0usize;
    for org_id in &overdue {
        let result: Result<bool, Box<dyn std::error::Error + Send + Sync>> = async {
            let mut tx = storage.begin_in_org(*org_id).await?;

            // Re-check condition inside transaction with a row lock to handle races.
            let still_pending: bool = sqlx::query_scalar(
                "SELECT cancel_at_period_end FROM org_entitlements \
                 WHERE org_id = $1 \
                   AND stripe_subscription_id IS NOT NULL \
                   AND current_period_end <= now() \
                 FOR UPDATE",
            )
            .bind(*org_id)
            .fetch_optional(&mut *tx)
            .await?
            .unwrap_or(false);

            if !still_pending {
                tx.rollback().await.ok();
                return Ok(false);
            }

            // Write compensating ledger row BEFORE zeroing the balance.
            sqlx::query(
                "INSERT INTO credit_ledger (org_id, delta_qcr, bucket, reason) \
                 SELECT $1, -monthly_remaining_qcr, 'monthly', 'subscription_canceled' \
                 FROM org_credit_balances \
                 WHERE org_id = $1 AND monthly_remaining_qcr > 0",
            )
            .bind(*org_id)
            .execute(&mut *tx)
            .await?;

            // Zero the monthly balance.
            sqlx::query(
                "UPDATE org_credit_balances \
                 SET monthly_remaining_qcr = 0, updated_at = now() \
                 WHERE org_id = $1",
            )
            .bind(*org_id)
            .execute(&mut *tx)
            .await?;

            // Downgrade to free and clear all subscription fields.
            sqlx::query(
                "UPDATE org_entitlements \
                 SET plan = 'free', seat_count = 0, \
                     stripe_subscription_id = NULL, \
                     auto_topup_sku = NULL, \
                     cancel_at_period_end = false, \
                     current_period_end = NULL, \
                     synced_at = now() \
                 WHERE org_id = $1 \
                   AND cancel_at_period_end = true \
                   AND current_period_end <= now()",
            )
            .bind(*org_id)
            .execute(&mut *tx)
            .await?;

            tx.commit().await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(true)
        }
        .await;

        match result {
            Ok(true) => {
                downgraded += 1;
                tracing::info!(
                    event = "billing.cancellation_downgrade_applied",
                    %org_id,
                    "applied scheduled cancellation Free downgrade"
                );
            }
            Ok(false) => {}
            Err(err) => {
                tracing::warn!(
                    event = "billing.cancellation_downgrade_error",
                    %org_id,
                    error = %err,
                    "cancellation downgrade failed for org; skipping"
                );
            }
        }
    }

    if downgraded > 0 {
        tracing::info!(
            event = "billing.cancellation_downgrade_complete",
            orgs_downgraded = downgraded,
            "scheduled cancellation downgrade sweep complete"
        );
    }
}

/// Story 60.3 — Hourly pending-refund reconciliation sweep (AC7).
///
/// Minimum age of a pending-refund row before the reconciliation sweep will
/// attempt to refund it. Must exceed the maximum provider call timeout (60s)
/// by a wide margin to avoid refunding in-flight runs.
pub const PENDING_REFUND_MIN_AGE_SECS: i64 = 600;

/// Re-issues any compensating refunds that were written to `pending_refunds`
/// before a provider call but never consumed (crash-recovery). Uses
/// `RefundTarget` (explicit split, no ledger IDs required) so the sweep works
/// even without the original `DebitReceipt`.  Idempotent: `RefundConflict`
/// (already refunded) is treated as success and the pending row is consumed.
///
/// Queries `organizations` without a GUC to list orgs, then sets the GUC per
/// org via `list_pending_refunds(org_id)` — safe under NOSUPERUSER NOBYPASSRLS.
pub async fn maybe_run_pending_refund_reconciliation(
    storage: &Storage,
    last_run: &mut Option<Instant>,
) {
    let due = match last_run {
        Some(last) => last.elapsed() >= BILLING_MAINT_INTERVAL,
        None => true,
    };
    if !due {
        return;
    }
    *last_run = Some(Instant::now());

    let pool = storage.pool();

    let org_ids: Vec<Uuid> = match sqlx::query_scalar("SELECT id FROM organizations")
        .fetch_all(pool)
        .await
    {
        Ok(ids) => ids,
        Err(err) => {
            tracing::warn!(
                event = "billing.pending_refund_recon_failed",
                error = %err,
                "pending-refund reconciliation: failed to query organizations; will retry"
            );
            return;
        }
    };

    use anseo_storage::repositories::credits::{CreditError, RefundTarget};

    let credits = storage.credits();
    let mut total_refunded = 0u32;

    for org_id in org_ids {
        let pending = match credits
            .list_pending_refunds(org_id, PENDING_REFUND_MIN_AGE_SECS)
            .await
        {
            Ok(rows) => rows,
            Err(err) => {
                tracing::warn!(
                    event = "billing.pending_refund_recon_list_failed",
                    %org_id,
                    error = %err,
                    "pending-refund reconciliation: failed to list pending refunds; skipping org"
                );
                continue;
            }
        };

        for row in pending {
            let target = RefundTarget {
                org_id: row.org_id,
                monthly_qcr: row.monthly_qcr,
                topup_qcr: row.topup_qcr,
                ref_id: row.ref_id.clone(),
            };

            let refund_result = credits.refund_credits_atomic(org_id, target).await;
            match refund_result {
                Ok(()) | Err(CreditError::RefundConflict(_)) => {
                    // Success or already-refunded (idempotent): consume the pending row.
                    if let Err(e) = credits.consume_pending_refund(org_id, &row.ref_id).await {
                        tracing::warn!(
                            event = "billing.pending_refund_recon_consume_failed",
                            %org_id,
                            ref_id = %row.ref_id,
                            error = %e,
                            "pending-refund reconciliation: failed to consume row (non-fatal)"
                        );
                    } else {
                        total_refunded += 1;
                    }
                }
                Err(err) => {
                    tracing::warn!(
                        event = "billing.pending_refund_recon_refund_failed",
                        %org_id,
                        ref_id = %row.ref_id,
                        error = %err,
                        "pending-refund reconciliation: refund failed; will retry next sweep"
                    );
                }
            }
        }
    }

    if total_refunded > 0 {
        tracing::info!(
            event = "billing.pending_refund_recon_swept",
            refunded = total_refunded,
            "pending-refund reconciliation sweep complete"
        );
    }
}

/// Build the [`DispatchContext`] from the deployment's `anseo.yaml`, the live
/// provider registry, and the supplied `run_quota`. Returns `None` when the
/// config is unreadable or the registry can't be built (degraded mode: reaper +
/// webhooks + ETL still run). Shared so `anseo serve` reuses the same wiring.
///
/// `run_quota` is typically `Arc::new(PlanRunQuota::new(storage.clone()))` from
/// the caller; story 57.14 will pass `Arc::new(Unlimited)` instead.
pub fn load_dispatch_context(
    config_path: &str,
    run_quota: Arc<dyn anseo_core::quota::RunQuota>,
) -> Option<DispatchContext> {
    let config: Option<anseo_core::Config> = std::fs::read_to_string(config_path)
        .ok()
        .and_then(|yaml| anseo_core::Config::from_yaml_str(&yaml).ok());
    let config = config?;
    let registry = match anseo_providers::registry::build_real_registry(&config) {
        Ok(reg) => reg,
        Err(err) => {
            tracing::warn!(
                event = "worker.provider_registry_unavailable",
                error = %err,
                "failed to build provider registry; scheduled ticks will not dispatch until resolved"
            );
            return None;
        }
    };

    // Story 41.2 — eagerly resolve the installed-plugin load report at worker
    // boot so each plugin's runtime activation decision (loaded | skipped |
    // load_error) is logged before the dispatch loop runs. Signature +
    // platform-sandbox gates live in the loader; per-plugin failures are
    // non-fatal so a corrupted plugin never blocks scheduled dispatch.
    if let Some(home) = anseo_plugin_host::loader::resolve_plugin_home() {
        let report = anseo_plugin_host::loader::scan_and_load(
            &home,
            &anseo_plugin_host::loader::LoadPolicy::default(),
        );
        tracing::info!(
            event = "worker.plugins_scanned",
            count = report.len(),
            loaded = report
                .iter()
                .filter(|p| p.status == anseo_plugin_host::loader::LoadStatus::Loaded)
                .count(),
            "scanned installed plugins at worker boot"
        );
    }
    Some(DispatchContext {
        config,
        registry,
        worker_id: format!("anseo-worker-{}", ulid::Ulid::new()),
        run_quota,
        credit_gate: None,
        hosted: hosted_from_auth_provider(std::env::var("ANSEO_AUTH_PROVIDER").ok().as_deref()),
    })
}
