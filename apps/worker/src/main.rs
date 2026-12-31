//! Anseo background worker (FR-26, ARCH-21).
//!
//! Polls due Schedule ticks, claims them at-most-once against
//! `schedule_ticks (schedule_id, tick_ts)`, publishes ARCH-17 lifecycle
//! events via Postgres NOTIFY so the API process can fan them out to SSE /
//! webhook / notification subscribers, and reaps abandoned `claimed` rows
//! after the 5-min idle window.
//!
//! Phase 2 single-host shape per architecture §6: one worker process per
//! Compose stack; multi-host distribution is Phase 4.
//!
//! The poll loop itself lives in [`anseo_worker::run`] so the same
//! implementation is reused in-process by `anseo serve` (Story 37.1). This
//! binary is the standalone entrypoint: it wires telemetry + SIGINT/SIGTERM and
//! delegates to [`anseo_worker::run::run_poll_loop`].

use std::sync::Arc;

use anseo_core::telemetry::init_tracing;
use anseo_scheduler::worker::REAPER_IDLE_SECONDS;
use anseo_storage::Storage;
use anseo_worker::boot::{db_role_readiness, ensure_migrated, is_production};
use anseo_worker::dispatch::{default_run_quota, BillingCreditGate};
use anseo_worker::run::{load_dispatch_context, run_poll_loop, POLL_INTERVAL_SECONDS};
use anyhow::Context;
use tokio::signal;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    init_tracing("anseo-worker")?;
    tracing::info!(
        event = "service.boot",
        service = "anseo-worker",
        poll_interval_seconds = POLL_INTERVAL_SECONDS,
        reaper_idle_seconds = REAPER_IDLE_SECONDS,
        "starting worker"
    );

    let database_url =
        std::env::var("DATABASE_URL").context("DATABASE_URL must be set for anseo-worker")?;
    let storage = Storage::connect(&database_url)
        .await
        .context("failed to open postgres pool")?;
    ensure_migrated(&storage).await?;
    let production = is_production(
        std::env::var("ANSEO_AUTH_PROVIDER").ok().as_deref(),
        std::env::var("ANSEO_ENV").ok().as_deref(),
    );
    db_role_readiness(&storage, production).await?;
    let storage = Arc::new(storage);

    // Schedule dispatch substrate: load the base config + provider registry the
    // same way `apps/api` does so scheduled ticks drive live providers through
    // the orchestrator. Provider keys + concurrency come from `anseo.yaml`;
    // brand identity is overlaid per project each tick by the fan-out.
    let config_path =
        anseo_core::legacy_compat::config_path_env().unwrap_or_else(|| "anseo.yaml".into());
    // Story 57.3: PlanRunQuota is the transitional default; story 57.14 swaps
    // in Unlimited when the OSS binary no longer enforces plan-based caps.
    let run_quota = default_run_quota(Arc::clone(&storage));
    let mut dispatch = load_dispatch_context(&config_path, run_quota);
    if dispatch.is_none() {
        tracing::warn!(
            event = "worker.dispatch_disabled",
            "no readable config or provider registry; schedule tick dispatch is inert (reaper + webhooks still run)"
        );
    }

    // Story 60.3 — wire the billing credit gate into the dispatch context.
    // `BillingCreditGate` debits credits before each managed LLM provider call
    // and issues compensating refunds on provider errors.
    if let Some(ref mut ctx) = dispatch {
        ctx.credit_gate = Some(Arc::new(BillingCreditGate::new(Arc::clone(&storage))));
    }

    run_poll_loop(&storage, dispatch.as_ref(), shutdown_signal()).await
}

async fn shutdown_signal() {
    let ctrl_c = async {
        signal::ctrl_c()
            .await
            .expect("failed to install ctrl_c handler");
    };
    #[cfg(unix)]
    let terminate = async {
        signal::unix::signal(signal::unix::SignalKind::terminate())
            .expect("failed to install SIGTERM handler")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}
