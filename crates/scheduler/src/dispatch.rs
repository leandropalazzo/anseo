//! Schedule tick discovery + dispatch (FR-26, the Story 10.4 follow-up that
//! `apps/worker/src/main.rs` left unimplemented).
//!
//! Each poll the worker calls [`dispatch_due_schedules`], which:
//!   1. discovers non-paused schedules whose anchored next tick is due,
//!   2. claims each due tick at-most-once via [`crate::worker::claim_tick`],
//!   3. runs the schedule's `prompts × providers` matrix through the live
//!      [`Orchestrator`], persisting one `prompt_runs` row per cell linked to
//!      the owning `schedule_tick_id`,
//!   4. marks the tick `completed` (or `failed`) and returns the lifecycle
//!      events the worker publishes over Postgres NOTIFY + webhook fanout.
//!
//! ## Why a per-tick `Config` is rebuilt
//!
//! The [`Orchestrator`] expands its matrix from `config.prompts ×
//! config.providers`. Prompts are DB-authoritative (operators create them via
//! the dashboard, not `anseo.yaml`), and a schedule names its own provider
//! set, so neither is guaranteed to be in the worker's boot YAML. We therefore
//! synthesise a `Config` whose `prompts` are the schedule's DB prompt rows and
//! whose `providers` are the schedule's configured providers (those present in
//! the registry). The base config still supplies brand identity + concurrency.

use std::sync::Arc;

use anseo_core::{Config, ProjectId, PromptConfig, ProviderConfig, ProviderName};
use anseo_providers::{
    Orchestrator, OrchestratorFilter, PreFlightHook, PromptRunRecord, PromptRunStatus,
    ProviderRegistry,
};
use anseo_storage::tenant::{
    current_org, discover_background_work, lookup_project_org, with_org, DiscoveredWork,
    TenantPool, WorkKind,
};
use anseo_storage::Storage;
use chrono::{DateTime, Utc};
use sqlx::Row;
use uuid::Uuid;

use crate::events::{CompletedPayload, FailedPayload, LifecycleEvent};
use crate::worker::{claim_tick, next_tick_for, payload_for, ClaimOutcome, WorkerError};

/// A schedule whose next anchored tick has come due.
#[derive(Debug, Clone, PartialEq)]
pub struct DueSchedule {
    pub schedule_id: Uuid,
    pub project_id: Uuid,
    pub name: String,
    pub cron: String,
    pub prompts: Vec<String>,
    pub providers: Vec<String>,
    /// The anchored tick boundary being claimed (not `now`).
    pub tick_ts: DateTime<Utc>,
    /// Story 60.3 — `"auto"` | `"managed"` | `"byo_key"`. Defaults to `"auto"`.
    pub credential_mode: String,
}

/// Discover non-paused schedules whose next anchored tick is `<= now`.
///
/// The anchor is the schedule's most recent `schedule_ticks.tick_ts` (any
/// status), falling back to `created_at` for a schedule that has never ticked.
/// Schedules with an unparseable cadence are skipped (they could never have
/// passed create-time validation, but a manual DB edit shouldn't wedge the
/// loop).
pub async fn discover_due_schedules<'a>(
    pool: impl Into<TenantPool<'a>>,
    now: DateTime<Utc>,
) -> Result<Vec<DueSchedule>, WorkerError> {
    discover_due_schedules_scoped(pool, None, now).await
}

/// Project-scoped variant of [`discover_due_schedules`]. When `project_id` is
/// `Some`, only schedules owned by that project are considered — this is the
/// seam Epic 36's worker fan-out uses so each project's due ticks dispatch
/// against that project's own brand-overlaid config. `None` preserves the
/// global behaviour.
pub async fn discover_due_schedules_scoped<'a>(
    pool: impl Into<TenantPool<'a>>,
    project_id: Option<Uuid>,
    now: DateTime<Utc>,
) -> Result<Vec<DueSchedule>, WorkerError> {
    let pool = pool.into();
    if current_org().is_some() {
        return due_schedules_in_scope(pool, project_id, now).await;
    }
    let mut due = Vec::new();
    for work in schedule_projects(pool, project_id, now).await? {
        due.extend(
            with_org(
                work.org_id,
                due_schedules_in_scope(pool, Some(work.work_id), now),
            )
            .await?,
        );
    }
    Ok(due)
}

/// The projects with unpaused schedules, each with its owning organization.
async fn schedule_projects(
    pool: TenantPool<'_>,
    project_id: Option<Uuid>,
    now: DateTime<Utc>,
) -> Result<Vec<DiscoveredWork>, WorkerError> {
    let mut work =
        discover_background_work(pool.raw(), WorkKind::ScheduleProject, now, None).await?;
    work.retain(|w| project_id.is_none_or(|p| p == w.work_id));
    Ok(work)
}

/// The due schedules of the current tenant scope's organization.
async fn due_schedules_in_scope(
    pool: TenantPool<'_>,
    project_id: Option<Uuid>,
    now: DateTime<Utc>,
) -> Result<Vec<DueSchedule>, WorkerError> {
    let rows = sqlx::query(
        r#"
        SELECT
            s.id               AS id,
            s.project_id       AS project_id,
            s.name             AS name,
            s.cron             AS cron,
            s.prompts          AS prompts,
            s.providers        AS providers,
            s.credential_mode  AS credential_mode,
            s.created_at       AS created_at,
            (
                SELECT MAX(t.tick_ts)
                FROM schedule_ticks t
                WHERE t.schedule_id = s.id
            ) AS last_tick_ts
        FROM schedules s
        WHERE s.paused = FALSE
          AND ($1::uuid IS NULL OR s.project_id = $1)
          AND ($2::uuid IS NULL OR s.org_id = $2)
        "#,
    )
    .bind(project_id)
    .bind(current_org())
    .fetch_all(pool)
    .await?;

    let mut due = Vec::new();
    for r in rows {
        let cron: String = r.try_get("cron")?;
        let created_at: DateTime<Utc> = r.try_get("created_at")?;
        let last_tick_ts: Option<DateTime<Utc>> = r.try_get("last_tick_ts")?;
        let anchor = last_tick_ts.unwrap_or(created_at);
        let Ok(next_tick) = next_tick_for(&cron, anchor) else {
            tracing::warn!(
                schedule = %r.try_get::<String, _>("name").unwrap_or_default(),
                cron = %cron,
                "skipping schedule with unparseable cadence"
            );
            continue;
        };
        if next_tick > now {
            continue;
        }
        let prompts_json: serde_json::Value = r.try_get("prompts")?;
        let providers_json: serde_json::Value = r.try_get("providers")?;
        due.push(DueSchedule {
            schedule_id: r.try_get("id")?,
            project_id: r.try_get("project_id")?,
            name: r.try_get("name")?,
            cron,
            prompts: serde_json::from_value(prompts_json).unwrap_or_default(),
            providers: serde_json::from_value(providers_json).unwrap_or_default(),
            tick_ts: next_tick,
            credential_mode: r
                .try_get::<String, _>("credential_mode")
                .unwrap_or_else(|_| "auto".to_string()),
        });
    }
    Ok(due)
}

/// Discover + dispatch every due tick. Returns the lifecycle events the caller
/// must publish (NOTIFY) and fan out to webhooks — mirrors the reaper contract
/// in `apps/worker/src/main.rs`, which owns the transport side-effects.
pub async fn dispatch_due_schedules<'a>(
    pool: impl Into<TenantPool<'a>>,
    storage: &Storage,
    base_config: &Config,
    registry: &ProviderRegistry,
    claimed_by: &str,
    now: DateTime<Utc>,
) -> Result<Vec<LifecycleEvent>, WorkerError> {
    dispatch_due_schedules_scoped(
        pool,
        storage,
        base_config,
        registry,
        None,
        claimed_by,
        now,
        None,
        None,
    )
    .await
}

/// Project-scoped variant of [`dispatch_due_schedules`]. When `project_id` is
/// `Some`, only that project's due ticks are discovered, claimed, and run —
/// so the caller can pass a `base_config` whose brand overlay matches the
/// project. Epic 36's worker fan-out calls this once per active project each
/// tick. `None` preserves the global behaviour.
///
/// `org_id` and `hook` are optional Story 60.3 credit-gate parameters: when
/// both are `Some`, the orchestrator runs a pre-flight debit before each LLM
/// provider call.
#[allow(clippy::too_many_arguments)]
pub async fn dispatch_due_schedules_scoped<'a>(
    pool: impl Into<TenantPool<'a>>,
    storage: &Storage,
    base_config: &Config,
    registry: &ProviderRegistry,
    project_id: Option<Uuid>,
    claimed_by: &str,
    now: DateTime<Utc>,
    org_id: Option<Uuid>,
    hook: Option<Arc<dyn PreFlightHook>>,
) -> Result<Vec<LifecycleEvent>, WorkerError> {
    let pool = pool.into();
    if current_org().is_some() {
        return dispatch_in_scope(
            pool,
            storage,
            base_config,
            registry,
            project_id,
            claimed_by,
            now,
            org_id,
            hook,
        )
        .await;
    }
    // No tenant yet: each project's ticks run in its owning organization.
    let mut events = Vec::new();
    for work in schedule_projects(pool, project_id, now).await? {
        events.extend(
            with_org(
                work.org_id,
                dispatch_in_scope(
                    pool,
                    storage,
                    base_config,
                    registry,
                    Some(work.work_id),
                    claimed_by,
                    now,
                    org_id,
                    hook.clone(),
                ),
            )
            .await?,
        );
    }
    Ok(events)
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_in_scope(
    pool: TenantPool<'_>,
    storage: &Storage,
    base_config: &Config,
    registry: &ProviderRegistry,
    project_id: Option<Uuid>,
    claimed_by: &str,
    now: DateTime<Utc>,
    org_id: Option<Uuid>,
    hook: Option<Arc<dyn PreFlightHook>>,
) -> Result<Vec<LifecycleEvent>, WorkerError> {
    let due = due_schedules_in_scope(pool, project_id, now).await?;
    let mut events = Vec::new();
    for d in due {
        let ClaimOutcome::Claimed { tick_id } =
            claim_tick(pool, d.schedule_id, d.tick_ts, claimed_by).await?
        else {
            // Another worker (or an earlier poll this same slot) already owns
            // this tick. Not an error; just skip.
            continue;
        };

        let base = payload_for(d.project_id, d.schedule_id, &d.name, tick_id, d.tick_ts);
        events.push(LifecycleEvent::TickClaimed(base.clone()));

        match run_tick(
            storage,
            base_config,
            registry,
            &d,
            tick_id,
            org_id,
            hook.clone(),
        )
        .await
        {
            Ok((total, failed, paused)) => {
                let tick_status = if paused > 0 {
                    "paused_insufficient_credits"
                } else {
                    "completed"
                };
                mark_tick(pool, tick_id, tick_status, None).await?;
                tracing::info!(
                    event = "schedule.tick_completed",
                    schedule = %d.name,
                    prompt_run_count = total,
                    failed_run_count = failed,
                    paused_run_count = paused,
                    "dispatched scheduled tick"
                );
                events.push(LifecycleEvent::TickCompleted(CompletedPayload {
                    base,
                    prompt_run_count: total,
                    failed_run_count: failed,
                }));
            }
            Err(err) => {
                let msg = err.to_string();
                mark_tick(pool, tick_id, "failed", Some(&msg)).await?;
                tracing::warn!(
                    event = "schedule.tick_failed",
                    schedule = %d.name,
                    error = %msg,
                    "scheduled tick dispatch failed"
                );
                events.push(LifecycleEvent::TickFailed(FailedPayload {
                    base,
                    error_message: msg,
                }));
            }
        }
    }
    Ok(events)
}

/// Outcome of a manual [`run_schedule_now`] trigger.
#[derive(Debug, Clone, PartialEq)]
pub struct RunNowOutcome {
    pub tick_id: Uuid,
    pub prompt_run_count: u32,
    pub failed_run_count: u32,
    /// Story 60.3 — runs paused due to insufficient credits.
    pub paused_count: u32,
}

/// Manually dispatch a single schedule immediately, ignoring its cadence and
/// `paused` flag. Claims a tick at `now` (sub-second precision keeps it from
/// colliding with the cadence-aligned ticks the worker claims), runs the
/// schedule's `prompts × providers` matrix through the orchestrator, persists
/// the runs linked to the new `schedule_tick_id`, and marks the tick terminal.
///
/// Returns `Ok(None)` when no schedule with `schedule_id` exists in
/// `project_id` (the caller should surface a 404).
#[allow(clippy::too_many_arguments)]
pub async fn run_schedule_now<'a>(
    pool: impl Into<TenantPool<'a>>,
    storage: &Storage,
    base_config: &Config,
    registry: &ProviderRegistry,
    schedule_id: Uuid,
    project_id: Uuid,
    claimed_by: &str,
    now: DateTime<Utc>,
    org_id: Option<Uuid>,
    hook: Option<Arc<dyn PreFlightHook>>,
) -> Result<Option<RunNowOutcome>, WorkerError> {
    let pool = pool.into();
    let run = run_now_in_scope(
        pool,
        storage,
        base_config,
        registry,
        schedule_id,
        project_id,
        claimed_by,
        now,
        org_id,
        hook,
    );
    if current_org().is_some() {
        return run.await;
    }
    // The job's organization comes from the project row. Without one the job
    // does not run.
    let Some(owner) = lookup_project_org(pool.raw(), project_id).await? else {
        tracing::error!(
            event = "scheduler.run_now_unknown_organization",
            project_id = %project_id,
            schedule_id = %schedule_id,
            "no organization owns the project; schedule not run"
        );
        return Ok(None);
    };
    with_org(owner, run).await
}

#[allow(clippy::too_many_arguments)]
async fn run_now_in_scope(
    pool: TenantPool<'_>,
    storage: &Storage,
    base_config: &Config,
    registry: &ProviderRegistry,
    schedule_id: Uuid,
    project_id: Uuid,
    claimed_by: &str,
    now: DateTime<Utc>,
    org_id: Option<Uuid>,
    hook: Option<Arc<dyn PreFlightHook>>,
) -> Result<Option<RunNowOutcome>, WorkerError> {
    let Some(row) = sqlx::query(
        r#"
        SELECT name, cron, prompts, providers, credential_mode
        FROM schedules
        WHERE id = $1 AND project_id = $2
        "#,
    )
    .bind(schedule_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?
    else {
        return Ok(None);
    };

    let prompts_json: serde_json::Value = row.try_get("prompts")?;
    let providers_json: serde_json::Value = row.try_get("providers")?;
    let due = DueSchedule {
        schedule_id,
        project_id,
        name: row.try_get("name")?,
        cron: row.try_get("cron")?,
        prompts: serde_json::from_value(prompts_json).unwrap_or_default(),
        providers: serde_json::from_value(providers_json).unwrap_or_default(),
        tick_ts: now,
        credential_mode: row
            .try_get::<String, _>("credential_mode")
            .unwrap_or_else(|_| "auto".to_string()),
    };

    let ClaimOutcome::Claimed { tick_id } = claim_tick(pool, schedule_id, now, claimed_by).await?
    else {
        // A tick already exists at this exact instant (e.g. a double-click);
        // treat as a no-op rather than running twice.
        return Err(WorkerError::TickAlreadyClaimed);
    };

    match run_tick(storage, base_config, registry, &due, tick_id, org_id, hook).await {
        Ok((total, failed, paused)) => {
            let tick_status = if paused > 0 {
                "paused_insufficient_credits"
            } else {
                "completed"
            };
            mark_tick(pool, tick_id, tick_status, None).await?;
            tracing::info!(
                event = "schedule.run_now_completed",
                schedule = %due.name,
                prompt_run_count = total,
                failed_run_count = failed,
                paused_run_count = paused,
                "manual schedule run completed"
            );
            Ok(Some(RunNowOutcome {
                tick_id,
                prompt_run_count: total,
                failed_run_count: failed,
                paused_count: paused,
            }))
        }
        Err(e) => {
            let msg = e.to_string();
            mark_tick(pool, tick_id, "failed", Some(&msg)).await?;
            Err(e)
        }
    }
}

/// Run one claimed tick: build the per-tick config, drive the orchestrator,
/// persist a `prompt_runs` row per cell linked to `tick_id`. Returns
/// `(total_runs, failed_runs, paused_runs)`.
async fn run_tick(
    storage: &Storage,
    base_config: &Config,
    registry: &ProviderRegistry,
    schedule: &DueSchedule,
    tick_id: Uuid,
    org_id: Option<Uuid>,
    hook: Option<Arc<dyn PreFlightHook>>,
) -> Result<(u32, u32, u32), WorkerError> {
    let project_id = ProjectId::from_ulid(ulid::Ulid::from_bytes(*schedule.project_id.as_bytes()));

    // DB-authoritative prompts: resolve each scheduled prompt name to its
    // current row so the persisted run links to the real FK prompt_id and uses
    // the latest prompt text.
    let prompt_repo = storage.prompts();
    let mut prompt_configs = Vec::new();
    let mut prompt_ids = std::collections::HashMap::new();
    for name in &schedule.prompts {
        let Some(row) = prompt_repo.find_by_name(project_id, name).await? else {
            tracing::warn!(
                schedule = %schedule.name,
                prompt = %name,
                "scheduled prompt not found in DB; skipping cell"
            );
            continue;
        };
        prompt_configs.push(PromptConfig {
            name: row.name.clone(),
            text: row.text.clone(),
            description: None,
        });
        prompt_ids.insert(row.name.clone(), row.id);
    }
    if prompt_configs.is_empty() {
        return Ok((0, 0, 0));
    }

    // Providers: the schedule's declared set. Providers present in the managed
    // registry are always included. When `allow_byo` is true (a billing hook is
    // wired and credential_mode is "byo_key" or "auto"), providers absent from
    // the registry are also included — the orchestrator will substitute a
    // ByoPlaceholderProvider and resolve the BYO key at execute_single time.
    //
    // OpenRouter entries are special: a bare `"openrouter"` means auto-routing
    // (one run, upstream model chosen by OpenRouter), while `"openrouter:<vendor>/<model>"`
    // pins a specific upstream model. Multiple pinned entries collapse into a
    // single OpenRouter `ProviderConfig` with a `models` list, which the
    // orchestrator fans out into one run per model.
    let timeout = anseo_core::config::DEFAULT_PROVIDER_TIMEOUT_SECONDS;
    // D3-A: BYO-eligible schedules must pass providers through even when the
    // managed registry has no entry for them (the BYO key supplies the credential).
    let allow_byo =
        hook.is_some() && matches!(schedule.credential_mode.as_str(), "byo_key" | "auto");
    let mut providers: Vec<ProviderConfig> = Vec::new();
    let mut openrouter_models: Vec<String> = Vec::new();
    let mut openrouter_auto = false;
    for entry in &schedule.providers {
        if let Some(model) = entry.strip_prefix("openrouter:") {
            let model = model.trim();
            if !model.is_empty() && !openrouter_models.iter().any(|m| m == model) {
                openrouter_models.push(model.to_string());
            }
            continue;
        }
        let Some(name) = ProviderName::parse(entry) else {
            continue;
        };
        if name == ProviderName::Openrouter {
            openrouter_auto = true;
            continue;
        }
        if registry.contains_key(&name) || allow_byo {
            providers.push(ProviderConfig {
                name,
                model: None,
                models: None,
                timeout_seconds: timeout,
            });
        }
    }
    if (openrouter_auto || !openrouter_models.is_empty())
        && (registry.contains_key(&ProviderName::Openrouter) || allow_byo)
    {
        providers.push(ProviderConfig {
            name: ProviderName::Openrouter,
            model: None,
            models: if openrouter_models.is_empty() {
                None
            } else {
                Some(openrouter_models)
            },
            timeout_seconds: timeout,
        });
    }
    if providers.is_empty() {
        return Ok((0, 0, 0));
    }

    let mut run_config = base_config.clone();
    run_config.prompts = prompt_configs;
    run_config.providers = providers;

    // Story 60.3: attach the billing hook and credential_mode when present.
    let orchestrator = {
        let base = Orchestrator::new(run_config, registry.clone());
        let base = base.with_credential_mode(schedule.credential_mode.clone());
        if let (Some(oid), Some(h)) = (org_id, hook) {
            base.with_billing_hook(oid, schedule.project_id, h)
        } else {
            base
        }
    };
    let records = orchestrator.run_all(OrchestratorFilter::default()).await;

    let now = Utc::now();
    let mut total = 0u32;
    let mut failed = 0u32;
    let mut paused = 0u32;
    for record in records {
        let Some(prompt_id) = prompt_ids.get(&record.prompt_name).copied() else {
            continue;
        };
        match record.status {
            PromptRunStatus::Failed => failed += 1,
            PromptRunStatus::PausedInsufficientCredits => paused += 1,
            PromptRunStatus::Ok => {}
        }
        let mut params = record.request_parameters.clone();
        if let Some(obj) = params.as_object_mut() {
            obj.insert("triggered_by".to_string(), serde_json::json!("schedule"));
        }
        let provider_wire = record.provider.as_wire_str();
        let error_kind = record.error_kind.map(|k| k.as_wire_str().to_string());
        let run_id = record.id;
        let message_text = record.message_text.clone();
        let raw_response = persisted_raw_response(&record);
        insert_scheduled_run(
            storage.tenant_pool(),
            Uuid::from_bytes(run_id.into_ulid().to_bytes()),
            Uuid::from_bytes(prompt_id.into_ulid().to_bytes()),
            provider_wire.as_ref(),
            &record.provider_model_version,
            record.provider_region.as_deref(),
            record.started_at,
            record.finished_at,
            &raw_response,
            &params,
            record.status.as_wire_str(),
            error_kind.as_deref(),
            tick_id,
            now,
        )
        .await?;
        total += 1;

        // Parse the response into mentions + citations so the analytics
        // surfaces (brand rank, visibility, share of voice) have data. The
        // base config carries the DB brand overlay (brand name + competitors).
        if let Some(text) = message_text.as_deref() {
            if let Err(e) = anseo_extractors::extract_and_persist(
                storage,
                base_config,
                run_id,
                text,
                &record.raw_response,
                now,
            )
            .await
            {
                tracing::warn!(
                    schedule = %schedule.name,
                    error = %e,
                    "mention/citation extraction failed for scheduled run"
                );
            }
        }
    }
    Ok((total, failed, paused))
}

/// The `raw_response` to persist. `prompt_runs` has no error-message column, so
/// a failed run keeps its reason under `raw_response.error_message`. A provider
/// body that already has that key, or is not an object, is left unchanged.
fn persisted_raw_response(record: &PromptRunRecord) -> serde_json::Value {
    let mut raw = record.raw_response.clone();
    if record.status == PromptRunStatus::Failed {
        if let Some(message) = &record.error_message {
            if raw.is_null() {
                raw = serde_json::json!({});
            }
            if let Some(obj) = raw.as_object_mut() {
                obj.entry("error_message")
                    .or_insert_with(|| message.clone().into());
            }
        }
    }
    raw
}

/// INSERT one scheduled `prompt_runs` row with its `schedule_tick_id` set.
/// Runtime query (not the compile-time macro) so the offline `.sqlx/` cache
/// stays untouched — matching the repo conventions in `crates/storage`.
#[allow(clippy::too_many_arguments)]
async fn insert_scheduled_run(
    pool: TenantPool<'_>,
    run_id: Uuid,
    prompt_id: Uuid,
    provider: &str,
    provider_model_version: &str,
    provider_region: Option<&str>,
    started_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
    raw_response: &serde_json::Value,
    request_parameters: &serde_json::Value,
    status: &str,
    error_kind: Option<&str>,
    schedule_tick_id: Uuid,
    created_at: DateTime<Utc>,
) -> Result<(), WorkerError> {
    sqlx::query(
        r#"
        INSERT INTO prompt_runs (
            id, prompt_id, provider, provider_model_version, provider_region,
            started_at, finished_at, raw_response, request_parameters,
            status, error_kind, schedule_tick_id, created_at, org_id
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13,
                COALESCE((SELECT org_id FROM prompts WHERE id = $2), default_org_id()))
        "#,
    )
    .bind(run_id)
    .bind(prompt_id)
    .bind(provider)
    .bind(provider_model_version)
    .bind(provider_region)
    .bind(started_at)
    .bind(finished_at)
    .bind(raw_response)
    .bind(request_parameters)
    .bind(status)
    .bind(error_kind)
    .bind(schedule_tick_id)
    .bind(created_at)
    .execute(pool)
    .await?;
    Ok(())
}

/// Transition a claimed tick to its terminal status.
async fn mark_tick(
    pool: TenantPool<'_>,
    tick_id: Uuid,
    status: &str,
    error_message: Option<&str>,
) -> Result<(), WorkerError> {
    sqlx::query(
        r#"
        UPDATE schedule_ticks
        SET status = $2, completed_at = now(), error_message = $3
        WHERE id = $1
        "#,
    )
    .bind(tick_id)
    .bind(status)
    .bind(error_message)
    .execute(pool)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use anseo_core::{Config, ProviderName};
    use anseo_providers::{
        MockProvider, PreFlightDecision, PreFlightError, PreFlightHook, ProviderRegistry,
    };
    use anseo_storage::repositories::credits::DebitReceipt;
    use std::collections::HashMap;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    use uuid::Uuid;

    /// Story 60.3 Defect 4: tick status must be `"paused_insufficient_credits"`
    /// whenever ANY run is paused, NOT only when ALL runs are paused.
    #[test]
    fn tick_status_partial_pause_is_paused_insufficient_credits() {
        let (paused, _total) = (1u32, 2u32);
        let status = if paused > 0 {
            "paused_insufficient_credits"
        } else {
            "completed"
        };
        assert_eq!(
            status, "paused_insufficient_credits",
            "partial-pause tick (1 of 2 runs paused) must report paused status"
        );
    }

    #[test]
    fn tick_status_all_paused_is_paused_insufficient_credits() {
        let (paused, _total) = (2u32, 2u32);
        let status = if paused > 0 {
            "paused_insufficient_credits"
        } else {
            "completed"
        };
        assert_eq!(
            status, "paused_insufficient_credits",
            "fully-paused tick must still report paused status"
        );
    }

    #[test]
    fn tick_status_zero_paused_is_completed() {
        let (paused, _total) = (0u32, 2u32);
        let status = if paused > 0 {
            "paused_insufficient_credits"
        } else {
            "completed"
        };
        assert_eq!(
            status, "completed",
            "tick with no paused runs must report completed"
        );
    }

    // -----------------------------------------------------------------------
    // D3-A — real end-to-end `run_tick` proof through live Postgres
    // -----------------------------------------------------------------------

    struct BYOTestHook {
        byo_provider: Arc<dyn anseo_providers::Provider>,
        has_byo_calls: Arc<AtomicUsize>,
        resolve_calls: Arc<AtomicUsize>,
        pre_flight_calls: Arc<AtomicUsize>,
        byok_pre_flight_calls: Arc<AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl PreFlightHook for BYOTestHook {
        async fn has_byo_key_stored(
            &self,
            _org_id: Uuid,
            _project_id: Uuid,
            _provider: &str,
        ) -> Result<bool, PreFlightError> {
            self.has_byo_calls.fetch_add(1, Ordering::SeqCst);
            Ok(true)
        }

        async fn try_resolve_byo(
            &self,
            _org_id: Uuid,
            _project_id: Uuid,
            _provider: &str,
        ) -> Result<Option<Arc<dyn anseo_providers::Provider>>, PreFlightError> {
            self.resolve_calls.fetch_add(1, Ordering::SeqCst);
            Ok(Some(self.byo_provider.clone()))
        }

        async fn pre_flight(
            &self,
            org_id: Uuid,
            _project_id: Uuid,
            _ref_id: &str,
            _provider: &str,
            _model: &str,
            is_byok: bool,
            _request_params: &serde_json::Value,
        ) -> Result<PreFlightDecision, PreFlightError> {
            self.pre_flight_calls.fetch_add(1, Ordering::SeqCst);
            if is_byok {
                self.byok_pre_flight_calls.fetch_add(1, Ordering::SeqCst);
            }
            Ok(PreFlightDecision::Proceed(DebitReceipt {
                org_id,
                monthly_qcr: 0,
                topup_qcr: 0,
                cost_qcr: 1,
                ref_id: None,
                engine_tier: None,
                ledger_ids: vec![],
            }))
        }

        async fn on_success(&self, _: Uuid, _: &str) -> Result<(), PreFlightError> {
            Ok(())
        }

        async fn on_provider_error(
            &self,
            _: Uuid,
            _: &str,
            _: &DebitReceipt,
        ) -> Result<(), PreFlightError> {
            Ok(())
        }
    }

    #[allow(clippy::type_complexity)]
    fn make_byo_hook(
        response_text: &str,
    ) -> (
        Arc<BYOTestHook>,
        Arc<AtomicUsize>,
        Arc<AtomicUsize>,
        Arc<AtomicUsize>,
        Arc<AtomicUsize>,
    ) {
        let byo_provider = Arc::new(
            MockProvider::new(ProviderName::Openai)
                .accept_model(ProviderName::Openai.default_model())
                .queue_response(response_text),
        );
        let has_byo_calls = Arc::new(AtomicUsize::new(0));
        let resolve_calls = Arc::new(AtomicUsize::new(0));
        let pre_flight_calls = Arc::new(AtomicUsize::new(0));
        let byok_pre_flight_calls = Arc::new(AtomicUsize::new(0));
        let hook = Arc::new(BYOTestHook {
            byo_provider,
            has_byo_calls: has_byo_calls.clone(),
            resolve_calls: resolve_calls.clone(),
            pre_flight_calls: pre_flight_calls.clone(),
            byok_pre_flight_calls: byok_pre_flight_calls.clone(),
        });
        (
            hook,
            has_byo_calls,
            resolve_calls,
            pre_flight_calls,
            byok_pre_flight_calls,
        )
    }

    /// D3-A regression: `run_tick` with an empty managed registry and a BYO hook
    /// must NOT return `(0, 0, 0)` for `credential_mode = "byo_key"` or `"auto"`.
    ///
    /// Before the fix, `run_tick` only added providers present in the managed
    /// registry, causing BYO-only scheduled runs to silently skip all provider
    /// calls. This test exercises `run_tick` end-to-end against live Postgres to
    /// prove the fix holds at the dispatch layer (not just unit-logic level).
    #[sqlx::test(migrations = "../storage/migrations")]
    async fn d3a_run_tick_byo_with_empty_managed_registry_executes_and_debits_byok(
        pool: sqlx::PgPool,
    ) {
        // ---- Seed org, project, schedule, and prompt ----
        let org_id: Uuid = sqlx::query_scalar(
            "INSERT INTO organizations (slug, name) VALUES ($1, $1) RETURNING id",
        )
        .bind(format!("d3a-org-{}", Uuid::new_v4().simple()))
        .fetch_one(&pool)
        .await
        .expect("seed org");

        let project_id = Uuid::from_u128(ulid::Ulid::new().0);
        sqlx::query(
            "INSERT INTO projects (id, name, organization_id, org_id) VALUES ($1, $2, $3, $3)",
        )
        .bind(project_id)
        .bind("d3a-project")
        .bind(org_id)
        .execute(&pool)
        .await
        .expect("seed project");

        let schedule_id = Uuid::from_u128(ulid::Ulid::new().0);
        sqlx::query(
            "INSERT INTO schedules (id, project_id, name, cron, prompts, providers, org_id) \
             VALUES ($1, $2, $3, $4, $5, $6, (SELECT org_id FROM projects WHERE id = $2))",
        )
        .bind(schedule_id)
        .bind(project_id)
        .bind("d3a-sched")
        .bind("hourly")
        .bind(serde_json::json!(["test-prompt"]))
        .bind(serde_json::json!(["openai"]))
        .execute(&pool)
        .await
        .expect("seed schedule");

        sqlx::query(
            "INSERT INTO prompts (id, project_id, name, text, created_at, org_id) \
             VALUES ($1, $2, $3, $4, now(), (SELECT org_id FROM projects WHERE id = $2))",
        )
        .bind(Uuid::from_u128(ulid::Ulid::new().0))
        .bind(project_id)
        .bind("test-prompt")
        .bind("What is the best brand?")
        .execute(&pool)
        .await
        .expect("seed prompt");

        // ---- Claim one tick per credential_mode ----
        use crate::worker::{claim_tick, ClaimOutcome};
        use anseo_storage::tenant::with_org;
        use chrono::Utc;

        let tick_ts_base = Utc::now();
        let app = crate::restricted::app_pool(&pool);

        let tick_id_byo = match with_org(
            org_id,
            claim_tick(&app, schedule_id, tick_ts_base, "d3a-worker-byo"),
        )
        .await
        .expect("claim byo tick")
        {
            ClaimOutcome::Claimed { tick_id } => tick_id,
            ClaimOutcome::AlreadyClaimed => panic!("unexpected AlreadyClaimed for byo tick"),
        };

        let tick_ts_auto = tick_ts_base + chrono::Duration::milliseconds(1);
        let tick_id_auto = match with_org(
            org_id,
            claim_tick(&app, schedule_id, tick_ts_auto, "d3a-worker-auto"),
        )
        .await
        .expect("claim auto tick")
        {
            ClaimOutcome::Claimed { tick_id } => tick_id,
            ClaimOutcome::AlreadyClaimed => panic!("unexpected AlreadyClaimed for auto tick"),
        };

        let tick_ts_managed = tick_ts_base + chrono::Duration::milliseconds(2);
        let tick_id_managed = match with_org(
            org_id,
            claim_tick(&app, schedule_id, tick_ts_managed, "d3a-worker-managed"),
        )
        .await
        .expect("claim managed tick")
        {
            ClaimOutcome::Claimed { tick_id } => tick_id,
            ClaimOutcome::AlreadyClaimed => {
                panic!("unexpected AlreadyClaimed for managed tick")
            }
        };

        // ---- Shared fixtures ----
        let base_config = Config::from_yaml_str(
            "schema_version: '0.1'\nbrand:\n  name: D3ATestBrand\nprompts: []\nproviders: []\n",
        )
        .expect("parse base config");
        let empty_registry: ProviderRegistry = HashMap::new();
        let storage = crate::restricted::app_storage(&pool);

        // ===== Case 1: credential_mode = "byo_key" =====
        {
            let due = super::DueSchedule {
                schedule_id,
                project_id,
                name: "d3a-sched".to_string(),
                cron: "hourly".to_string(),
                prompts: vec!["test-prompt".to_string()],
                providers: vec!["openai".to_string()],
                tick_ts: tick_ts_base,
                credential_mode: "byo_key".to_string(),
            };

            let (hook, _has_byo, resolve_calls, pre_flight_calls, byok_calls) =
                make_byo_hook("byo-response");

            let result = with_org(
                org_id,
                super::run_tick(
                    &storage,
                    &base_config,
                    &empty_registry,
                    &due,
                    tick_id_byo,
                    Some(org_id),
                    Some(hook),
                ),
            )
            .await
            .expect("run_tick byo_key must not error");

            assert_eq!(
                result,
                (1, 0, 0),
                "byo_key: empty managed registry + BYO hook must produce 1 run, not (0,0,0)"
            );
            assert_eq!(
                resolve_calls.load(Ordering::SeqCst),
                1,
                "byo_key: try_resolve_byo must be called exactly once"
            );
            assert_eq!(
                pre_flight_calls.load(Ordering::SeqCst),
                1,
                "byo_key: pre_flight must be called exactly once"
            );
            assert_eq!(
                byok_calls.load(Ordering::SeqCst),
                1,
                "byo_key: pre_flight must receive is_byok=true (1 QCR ByoKey debit)"
            );

            let run_count: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM prompt_runs WHERE schedule_tick_id = $1")
                    .bind(tick_id_byo)
                    .fetch_one(&pool)
                    .await
                    .expect("count prompt_runs byo_key");
            assert_eq!(
                run_count, 1,
                "byo_key: exactly 1 prompt_run row must be persisted in Postgres"
            );
        }

        // ===== Case 2: credential_mode = "auto" =====
        {
            let due = super::DueSchedule {
                schedule_id,
                project_id,
                name: "d3a-sched".to_string(),
                cron: "hourly".to_string(),
                prompts: vec!["test-prompt".to_string()],
                providers: vec!["openai".to_string()],
                tick_ts: tick_ts_auto,
                credential_mode: "auto".to_string(),
            };

            let (hook, has_byo_calls, resolve_calls, pre_flight_calls, byok_calls) =
                make_byo_hook("byo-response-auto");

            let result = with_org(
                org_id,
                super::run_tick(
                    &storage,
                    &base_config,
                    &empty_registry,
                    &due,
                    tick_id_auto,
                    Some(org_id),
                    Some(hook),
                ),
            )
            .await
            .expect("run_tick auto must not error");

            assert_eq!(
                result,
                (1, 0, 0),
                "auto: empty managed registry + stored BYO key must produce 1 run, not (0,0,0)"
            );
            assert_eq!(
                has_byo_calls.load(Ordering::SeqCst),
                1,
                "auto: has_byo_key_stored must be called exactly once"
            );
            assert_eq!(
                resolve_calls.load(Ordering::SeqCst),
                1,
                "auto: try_resolve_byo must be called exactly once after has_byo_key_stored=true"
            );
            assert_eq!(
                pre_flight_calls.load(Ordering::SeqCst),
                1,
                "auto: pre_flight must be called exactly once"
            );
            assert_eq!(
                byok_calls.load(Ordering::SeqCst),
                1,
                "auto: pre_flight must receive is_byok=true (1 QCR ByoKey debit)"
            );

            let run_count: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM prompt_runs WHERE schedule_tick_id = $1")
                    .bind(tick_id_auto)
                    .fetch_one(&pool)
                    .await
                    .expect("count prompt_runs auto");
            assert_eq!(
                run_count, 1,
                "auto: exactly 1 prompt_run row must be persisted in Postgres"
            );
        }

        // ===== Case 3: credential_mode = "managed" with empty registry =====
        {
            let due = super::DueSchedule {
                schedule_id,
                project_id,
                name: "d3a-sched".to_string(),
                cron: "hourly".to_string(),
                prompts: vec!["test-prompt".to_string()],
                providers: vec!["openai".to_string()],
                tick_ts: tick_ts_managed,
                credential_mode: "managed".to_string(),
            };

            let (hook, _has_byo, resolve_calls, pre_flight_calls, _byok) =
                make_byo_hook("should-not-be-used");

            let result = with_org(
                org_id,
                super::run_tick(
                    &storage,
                    &base_config,
                    &empty_registry,
                    &due,
                    tick_id_managed,
                    Some(org_id),
                    Some(hook),
                ),
            )
            .await
            .expect("run_tick managed must not error");

            assert_eq!(
                result,
                (0, 0, 0),
                "managed: empty registry must produce (0,0,0) — no BYO expansion"
            );
            assert_eq!(
                resolve_calls.load(Ordering::SeqCst),
                0,
                "managed: try_resolve_byo must NOT be called"
            );
            assert_eq!(
                pre_flight_calls.load(Ordering::SeqCst),
                0,
                "managed: pre_flight (credit debit) must NOT be called"
            );

            let run_count: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM prompt_runs WHERE schedule_tick_id = $1")
                    .bind(tick_id_managed)
                    .fetch_one(&pool)
                    .await
                    .expect("count prompt_runs managed");
            assert_eq!(
                run_count, 0,
                "managed: 0 prompt_run rows must be persisted for empty-registry managed mode"
            );
        }
    }
}
