#![allow(clippy::doc_overindented_list_items)]
//! Story 15.1 — Synchronous probe functions for `GET /v1/setup/status`, and
//! for `GET /v1/setup/funnel-stats` (Story 37.14), which shares the activation
//! probe and the key inventory.
//!
//! Each probe is "best effort": it returns a `Section` whose `state`
//! field is `"healthy"`, `"degraded"`, `"not_configured"`, `"running"`,
//! `"stopped"`, or `"unknown"`. On any I/O failure or timeout the probe
//! returns `state: "unknown"` with an `error` string. The `/status`
//! handler aggregates these and always returns HTTP 200 — a single
//! probe failure must never tank the whole status view.
//!
//! All probes are bounded by an `await_with_timeout(Duration)` helper.
//! Default per-probe budgets (per the story spec):
//!   - Postgres: 1s
//!   - ClickHouse: 1s
//!   - Worker: 1s
//!   - Webhook target: 1s
//!   - API keys: 1s
//!   - Docker:  500ms
//!
//! Real Docker / ClickHouse calls land in Story 15.3; for now we shell
//! out to `docker version` and ping the optional `CLICKHOUSE_URL` env
//! over HTTP. The shape returned here is the source-of-truth contract
//! the OpenAPI spec mirrors.

use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::Serialize;
use tokio::time::timeout;

use crate::AppState;

const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(1);
const DOCKER_PROBE_TIMEOUT: Duration = Duration::from_millis(500);
/// The age-file secret backend decrypts via scrypt with an auto-tuned work
/// factor targeting ~1s, so a cold read (cache miss at boot) can exceed the
/// default 1s budget. anseo_core caches the decrypted map by mtime, so only
/// the first read after boot pays this; give it headroom so it doesn't falsely
/// report every provider as `configured: false`.
const API_KEYS_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Top-level `/v1/setup/status` response. Every field is required so the
/// frontend can render skeletons without conditional checks.
#[derive(Debug, Serialize)]
pub struct SetupStatus {
    pub postgres: PostgresSection,
    pub clickhouse: ClickHouseSection,
    pub worker: WorkerSection,
    pub webhook_target: WebhookSection,
    pub api_keys: Vec<ApiKeyEntry>,
    pub docker: DockerSection,
    /// Story 37.12 — derived lifecycle state. Never null, never omitted.
    pub activation_state: ActivationState,
}

/// Where the instance is in the activation funnel. Computed fresh on every
/// request from existing state; see [`derive_activation_state`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivationState {
    /// No `anseo_sentinel` row, or the database could not be queried.
    NeedsSetup,
    /// Sentinel present, but no provider API key is configured.
    NeedsOnboarding,
    /// A provider key is configured, but no live prompt run has succeeded.
    /// Successful mock runs (`prompt_runs.source = 'mock'`) do not count, and
    /// neither do runs of the scaffold's placeholder text (Story 37.14); the
    /// rule is on [`first_live_run_at`].
    OnboardingComplete,
    /// At least one live prompt run that counts has succeeded.
    Activated,
}

#[derive(Debug, Serialize)]
pub struct PostgresSection {
    /// `"healthy" | "degraded" | "unknown"`.
    pub state: String,
    pub schema_version: Option<i64>,
    pub row_count_estimate: Option<i64>,
    pub last_write_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ClickHouseSection {
    /// `"healthy" | "degraded" | "not_configured" | "unknown"`.
    pub state: String,
    pub url: Option<String>,
    pub row_count: Option<i64>,
    pub etl_lag_seconds: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct WorkerSection {
    /// `"running" | "stopped" | "unknown"`.
    pub state: String,
    pub uptime_seconds: Option<i64>,
    pub queue_depth: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct WebhookSection {
    pub configured: bool,
    pub last_delivery_at: Option<DateTime<Utc>>,
    pub last_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ApiKeyEntry {
    pub provider: String,
    pub configured: bool,
    pub last_used_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize)]
pub struct DockerSection {
    pub present: bool,
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Aggregate probe — runs all sections in parallel within the per-probe
/// timeout budgets, then assembles the response.
pub async fn probe_all(state: &AppState) -> SetupStatus {
    let (postgres, clickhouse, worker, webhook_target, api_keys, docker, activation) = tokio::join!(
        probe_postgres(state),
        probe_clickhouse(),
        probe_worker(state),
        probe_webhook_target(state),
        probe_api_keys(),
        probe_docker(),
        probe_activation_facts(state),
    );
    // Derived from the same `api_keys` inventory that is returned below, so the
    // two can never disagree within one response.
    let activation_state = activation_state_for(activation, &api_keys);
    SetupStatus {
        postgres,
        clickhouse,
        worker,
        webhook_target,
        api_keys,
        docker,
        activation_state,
    }
}

// BEGIN funnel stats: `funnel_stats_block_names_no_network_client` reads the
// source between these two markers.

/// The database half of the activation derivation. One reader
/// ([`read_activation_facts`]) feeds both `GET /v1/setup/status` and
/// `GET /v1/setup/funnel-stats`, so the two cannot disagree about what counts
/// as a run. `Default` (nothing present) is the conservative answer used
/// whenever the database cannot be read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct ActivationFacts {
    /// Earliest `anseo_sentinel.created_at`. `None` when there is no row, or
    /// no table.
    init_at: Option<DateTime<Utc>>,
    /// Earliest `started_at` of the runs that count; see
    /// [`first_live_run_at`]. `None` when there is none.
    first_live_run_at: Option<DateTime<Utc>>,
}

/// `undefined_table`.
const SQLSTATE_UNDEFINED_TABLE: &str = "42P01";

/// When the instance was initialised: the earliest sentinel row.
///
/// The sentinel table is created by the CLI preflight (`anseo init`) rather
/// than by a migration, so "no such table" is the ordinary state of an
/// instance that was never initialised, and is `None` like "no row". Every
/// other failure is an error.
async fn sentinel_created_at(pool: &sqlx::PgPool) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    let read = sqlx::query_scalar::<_, Option<DateTime<Utc>>>(
        "SELECT MIN(created_at) FROM anseo_sentinel",
    )
    .fetch_one(pool)
    .await;
    match read {
        Err(sqlx::Error::Database(e)) if e.code().as_deref() == Some(SQLSTATE_UNDEFINED_TABLE) => {
            Ok(None)
        }
        other => other,
    }
}

/// When the first run that counts as a real one started. A run counts when
/// all of these hold:
///
/// - it succeeded (`status = 'ok'`);
/// - a real provider answered it (`source = 'live'`, Story 37.15);
/// - it did not use the scaffold's example prompt (`example_prompt`, recorded
///   when the run was stored);
/// - its project's brand is not the scaffold's placeholder.
///
/// The last two are the placeholder rule of Story 37.13, from the same
/// definition (`anseo_core::placeholder`): such a run is real provider
/// traffic, but it measured nothing of the user's. The brand is compared in
/// Rust, not in SQL, so that the definition stays in one place.
async fn first_live_run_at(pool: &sqlx::PgPool) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    let projects: Vec<(uuid::Uuid, String)> = sqlx::query_as("SELECT id, name FROM projects")
        .fetch_all(pool)
        .await?;
    let real_projects: Vec<uuid::Uuid> = projects
        .into_iter()
        .filter(|(_, name)| !anseo_core::placeholder::is_placeholder_brand_name(name))
        .map(|(id, _)| id)
        .collect();
    // One ordered probe per prompt, which the (prompt_id, started_at) index
    // serves, instead of reading every run.
    sqlx::query_scalar(
        "SELECT MIN(f.started_at) \
         FROM prompts p \
         CROSS JOIN LATERAL (\
             SELECT r.started_at FROM prompt_runs r \
             WHERE r.prompt_id = p.id \
               AND r.status = 'ok' AND r.source = 'live' AND NOT r.example_prompt \
             ORDER BY r.started_at LIMIT 1\
         ) f \
         WHERE p.project_id = ANY($1)",
    )
    .bind(real_projects)
    .fetch_one(pool)
    .await
}

/// Reads [`ActivationFacts`], bounded by `DEFAULT_PROBE_TIMEOUT`. The error is
/// a fixed message for the caller to report or log. It never holds the database
/// error text (that can name tables or the database user): the detail is logged
/// here and stays on the server.
async fn read_activation_facts(state: &AppState) -> Result<ActivationFacts, String> {
    let pool = state.storage.pool();
    let fut = async {
        Ok::<_, sqlx::Error>(ActivationFacts {
            init_at: sentinel_created_at(pool).await?,
            first_live_run_at: first_live_run_at(pool).await?,
        })
    };
    match timeout(DEFAULT_PROBE_TIMEOUT, fut).await {
        Ok(Ok(facts)) => Ok(facts),
        Ok(Err(e)) => {
            tracing::warn!(error = %e, "activation probe failed");
            Err("activation probe failed".to_string())
        }
        Err(_) => Err(format!(
            "activation probe timed out after {}ms",
            DEFAULT_PROBE_TIMEOUT.as_millis()
        )),
    }
}

/// [`read_activation_facts`] for `GET /v1/setup/status`, which has no field for
/// this failure: an error yields the default, which derives to `needs_setup`.
async fn probe_activation_facts(state: &AppState) -> ActivationFacts {
    read_activation_facts(state).await.unwrap_or_else(|e| {
        tracing::debug!(error = %e, "reporting needs_setup");
        ActivationFacts::default()
    })
}

/// `telemetry_mode` is this value and no other.
const TELEMETRY_MODE_LOCAL: &str = "local";

/// `GET /v1/setup/funnel-stats` (Story 37.14): how long this instance took
/// from `anseo init` to its first real result.
///
/// Instance-wide, like `activation_state`: the figures cover every project the
/// server stores, not only the caller's.
#[derive(Debug, Serialize)]
pub struct FunnelStats {
    /// Earliest `anseo_sentinel.created_at`. `anseo init --reinit` replaces
    /// the sentinel row, so after one this is the time of the re-init.
    pub init_at: Option<DateTime<Utc>>,
    /// Start of the first run that counts; the rule is on
    /// [`first_live_run_at`].
    pub first_live_run_at: Option<DateTime<Utc>>,
    /// Whole seconds between the two, never negative. `None` when either is.
    pub seconds_to_first_run: Option<i64>,
    /// The same derivation as `GET /v1/setup/status`.
    pub activation_state: ActivationState,
    /// Always `"local"`: the figures are computed on request and returned to
    /// the caller. Nothing sends them anywhere.
    pub telemetry_mode: &'static str,
    /// Set when the database could not be read. The figures are then null
    /// because they are unknown, not because nothing happened yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Computes [`FunnelStats`].
///
/// Privacy: this function reads this instance's own database and its own
/// secret-store chain (key presence only), and returns the result to the
/// authenticated caller. It makes no other call: it does not store the
/// figures, log them, or send them to Anseo or to anyone else.
///
/// Best effort, like [`probe_all`]: a database failure while reading the
/// figures is reported in `error` with HTTP 200, never as a silent null. A
/// failure before that, in the API-key or project check, is answered by those
/// checks (401 or 404) and never gets here. `error` is a fixed text; the
/// database error detail goes to this server's log only, never to the caller.
pub async fn probe_funnel_stats(state: &AppState) -> FunnelStats {
    let (facts, api_keys) = tokio::join!(read_activation_facts(state), probe_api_keys());
    funnel_stats_for(facts, &api_keys)
}

fn funnel_stats_for(
    facts: Result<ActivationFacts, String>,
    api_keys: &[ApiKeyEntry],
) -> FunnelStats {
    let (facts, error) = match facts {
        Ok(facts) => (facts, None),
        Err(e) => (ActivationFacts::default(), Some(e)),
    };
    FunnelStats {
        init_at: facts.init_at,
        first_live_run_at: facts.first_live_run_at,
        seconds_to_first_run: seconds_to_first_run(&facts),
        activation_state: activation_state_for(facts, api_keys),
        telemetry_mode: TELEMETRY_MODE_LOCAL,
        error,
    }
}

/// Zero, not a negative number, when the first run predates the sentinel: runs
/// stored before `anseo init` was given the database, or a later `--reinit`.
fn seconds_to_first_run(facts: &ActivationFacts) -> Option<i64> {
    let init_at = facts.init_at?;
    let first_live_run_at = facts.first_live_run_at?;
    Some((first_live_run_at - init_at).num_seconds().max(0))
}

// END funnel stats

/// Combines the database facts with the key inventory from [`probe_api_keys`].
/// An unreadable or timed-out secret store already reports every provider as
/// unconfigured there, so it can only hold the state back, never advance it.
fn activation_state_for(facts: ActivationFacts, api_keys: &[ApiKeyEntry]) -> ActivationState {
    derive_activation_state(
        facts.init_at.is_some(),
        api_keys.iter().any(|k| k.configured),
        facts.first_live_run_at.is_some(),
    )
}

/// First match wins, in funnel order.
fn derive_activation_state(
    has_sentinel: bool,
    has_provider_key: bool,
    has_successful_run: bool,
) -> ActivationState {
    if !has_sentinel {
        ActivationState::NeedsSetup
    } else if !has_provider_key {
        ActivationState::NeedsOnboarding
    } else if !has_successful_run {
        ActivationState::OnboardingComplete
    } else {
        ActivationState::Activated
    }
}

/// Postgres section. Reads `_sqlx_migrations` for `schema_version`,
/// `prompt_runs` reltuples for `row_count_estimate`, and `MAX(created_at)`
/// for `last_write_at`. Bounded at `DEFAULT_PROBE_TIMEOUT`.
pub async fn probe_postgres(state: &AppState) -> PostgresSection {
    let unknown = |err: String| PostgresSection {
        state: "unknown".to_string(),
        schema_version: None,
        row_count_estimate: None,
        last_write_at: None,
        error: Some(err),
    };
    let pool = state.storage.pool();
    let fut = async {
        // Latest applied migration version (sqlx migrator stores i64).
        // `MAX(version)` is itself nullable (empty table), so `fetch_one`
        // yields `Option<i64>`.
        let schema_version: Option<i64> =
            sqlx::query_scalar::<_, Option<i64>>("SELECT MAX(version) FROM _sqlx_migrations")
                .fetch_one(pool)
                .await?;
        // Cheap estimate from pg_class — exact COUNT(*) is too expensive
        // on a multi-million-row prompt_runs table.
        let row_count_estimate: Option<i64> = sqlx::query_scalar::<_, i64>(
            "SELECT COALESCE(reltuples::BIGINT, 0) FROM pg_class WHERE relname = 'prompt_runs'",
        )
        .fetch_optional(pool)
        .await?;
        let last_write_at: Option<DateTime<Utc>> = sqlx::query_scalar::<_, Option<DateTime<Utc>>>(
            "SELECT MAX(created_at) FROM prompt_runs",
        )
        .fetch_one(pool)
        .await?;
        Ok::<_, sqlx::Error>((schema_version, row_count_estimate, last_write_at))
    };
    match timeout(DEFAULT_PROBE_TIMEOUT, fut).await {
        Ok(Ok((schema_version, row_count_estimate, last_write_at))) => PostgresSection {
            state: "healthy".to_string(),
            schema_version,
            row_count_estimate,
            last_write_at,
            error: None,
        },
        Ok(Err(e)) => unknown(format!("postgres probe failed: {e}")),
        Err(_) => unknown(format!(
            "postgres probe timed out after {}ms",
            DEFAULT_PROBE_TIMEOUT.as_millis()
        )),
    }
}

/// ClickHouse section. If `CLICKHOUSE_URL` is unset → `not_configured`
/// (the happy path before story 15.3 installs anything). If set, we ping
/// `<url>/ping` with a 1s budget.
pub async fn probe_clickhouse() -> ClickHouseSection {
    let url = match std::env::var("CLICKHOUSE_URL") {
        Ok(u) if !u.trim().is_empty() => u,
        _ => {
            return ClickHouseSection {
                state: "not_configured".to_string(),
                url: None,
                row_count: None,
                etl_lag_seconds: None,
                error: None,
            };
        }
    };
    let ping_url = format!("{}/ping", url.trim_end_matches('/'));
    let fut = async {
        // We avoid pulling reqwest just for this probe; the stdlib + a
        // raw TCP open-check would be too coarse (no HTTP semantics).
        // Story 15.3 will land the real client; for now we shell out to
        // `curl --max-time 1 -s -o /dev/null -w "%{http_code}"` so the
        // probe surfaces a meaningful HTTP status without adding deps.
        let output = tokio::process::Command::new("curl")
            .args([
                "--max-time",
                "1",
                "-s",
                "-o",
                "/dev/null",
                "-w",
                "%{http_code}",
                &ping_url,
            ])
            .output()
            .await
            .map_err(|e| e.to_string())?;
        let code = String::from_utf8_lossy(&output.stdout).trim().to_string();
        Ok::<_, String>(code)
    };
    match timeout(DEFAULT_PROBE_TIMEOUT, fut).await {
        Ok(Ok(code)) if code == "200" => ClickHouseSection {
            state: "healthy".to_string(),
            url: Some(url),
            // Real row_count + lag come from `analytics_migration_state`
            // in Story 15.5. For 15.1 we only attest reachability.
            row_count: None,
            etl_lag_seconds: None,
            error: None,
        },
        Ok(Ok(code)) => ClickHouseSection {
            state: "degraded".to_string(),
            url: Some(url),
            row_count: None,
            etl_lag_seconds: None,
            error: Some(format!("ping returned HTTP {code}")),
        },
        Ok(Err(e)) => ClickHouseSection {
            state: "unknown".to_string(),
            url: Some(url),
            row_count: None,
            etl_lag_seconds: None,
            error: Some(format!("clickhouse probe failed: {e}")),
        },
        Err(_) => ClickHouseSection {
            state: "unknown".to_string(),
            url: Some(url),
            row_count: None,
            etl_lag_seconds: None,
            error: Some(format!(
                "clickhouse probe timed out after {}ms",
                DEFAULT_PROBE_TIMEOUT.as_millis()
            )),
        },
    }
}

/// Worker section. Reads queue depth (pending `schedule_ticks`) and
/// derives `state` from "did we see a tick in the last 5 minutes". A
/// proper worker heartbeat lands in a future story; for 15.1 we expose
/// the cheap signal.
pub async fn probe_worker(state: &AppState) -> WorkerSection {
    let unknown = |err: String| WorkerSection {
        state: "unknown".to_string(),
        uptime_seconds: None,
        queue_depth: None,
        error: Some(err),
    };
    let pool = state.storage.pool();
    let fut = async {
        let queue_depth: Option<i64> = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM schedule_ticks WHERE status = 'pending'",
        )
        .fetch_optional(pool)
        .await?;
        let last_tick: Option<DateTime<Utc>> = sqlx::query_scalar::<_, Option<DateTime<Utc>>>(
            "SELECT MAX(tick_ts) FROM schedule_ticks",
        )
        .fetch_one(pool)
        .await?;
        Ok::<_, sqlx::Error>((queue_depth, last_tick))
    };
    match timeout(DEFAULT_PROBE_TIMEOUT, fut).await {
        Ok(Ok((queue_depth, last_tick))) => {
            // "running" iff we saw a tick in the last 5 minutes. Otherwise
            // "stopped" (could also mean "no schedules declared yet" —
            // the UI disambiguates via the schedules count).
            let now = Utc::now();
            let running = last_tick
                .map(|t| (now - t).num_seconds() < 300)
                .unwrap_or(false);
            WorkerSection {
                state: if running { "running" } else { "stopped" }.to_string(),
                uptime_seconds: last_tick.map(|t| (now - t).num_seconds().max(0)),
                queue_depth,
                error: None,
            }
        }
        Ok(Err(e)) => unknown(format!("worker probe failed: {e}")),
        Err(_) => unknown(format!(
            "worker probe timed out after {}ms",
            DEFAULT_PROBE_TIMEOUT.as_millis()
        )),
    }
}

/// Webhook target section. Reads the most recent row from
/// `webhook_deliveries` to surface the last delivery timestamp + status.
pub async fn probe_webhook_target(state: &AppState) -> WebhookSection {
    let unknown = |err: String| WebhookSection {
        configured: false,
        last_delivery_at: None,
        last_status: None,
        error: Some(err),
    };
    let pool = state.storage.pool();
    let fut = async {
        // `webhooks` table holds the configured targets; presence of any
        // row = configured. We tolerate the table being absent (older
        // dev binds) by returning `configured: false`.
        let configured: bool =
            sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM webhooks LIMIT 1)")
                .fetch_one(pool)
                .await
                .unwrap_or(false);
        let last: Option<(DateTime<Utc>, i32)> = sqlx::query_as::<_, (DateTime<Utc>, i32)>(
            "SELECT delivered_at, status_code FROM webhook_deliveries \
             ORDER BY delivered_at DESC LIMIT 1",
        )
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
        Ok::<_, sqlx::Error>((configured, last))
    };
    match timeout(DEFAULT_PROBE_TIMEOUT, fut).await {
        Ok(Ok((configured, last))) => WebhookSection {
            configured,
            last_delivery_at: last.map(|(t, _)| t),
            last_status: last.map(|(_, c)| c.to_string()),
            error: None,
        },
        Ok(Err(e)) => unknown(format!("webhook probe failed: {e}")),
        Err(_) => unknown(format!(
            "webhook probe timed out after {}ms",
            DEFAULT_PROBE_TIMEOUT.as_millis()
        )),
    }
}

/// API key inventory. Reads provider names from the configured secret
/// store chain (`anseo_core::default_chain`). List-only: we report
/// "configured: true/false" per provider; we do NOT return the key
/// value. Bounded by the default timeout because the keyring backend
/// can block on macOS keychain prompts.
pub async fn probe_api_keys() -> Vec<ApiKeyEntry> {
    let providers = anseo_core::ProviderName::all_wire_names();
    let fut = tokio::task::spawn_blocking(move || {
        use anseo_core::SecretStore as _;
        let store = anseo_core::default_chain();
        let mut out = Vec::with_capacity(providers.len());
        for &name in providers {
            // We only check presence — `get` returns NotFound when the
            // key is absent; any other error is reported as "unknown".
            let configured = store.get(name).is_ok();
            out.push(ApiKeyEntry {
                provider: name.to_string(),
                configured,
                last_used_at: None,
            });
        }
        out
    });
    match timeout(API_KEYS_PROBE_TIMEOUT, fut).await {
        Ok(Ok(entries)) => entries,
        // Either timeout or join error — return a "best-effort empty"
        // list. The UI renders "unknown" when all entries are missing.
        Ok(Err(_)) | Err(_) => providers
            .iter()
            .map(|&name| ApiKeyEntry {
                provider: name.to_string(),
                configured: false,
                last_used_at: None,
            })
            .collect(),
    }
}

/// Docker detection. Shells out to `docker version --format
/// '{{.Client.Version}}'` with a 500ms budget. The 500ms is per OQ-P3-22
/// considerations: the install flow that follows is async, so we never
/// want the status probe to block on a slow Docker socket.
pub async fn probe_docker() -> DockerSection {
    let fut = async {
        let output = tokio::process::Command::new("docker")
            .args(["version", "--format", "{{.Client.Version}}"])
            .output()
            .await
            .map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err(format!(
                "docker exited with status {:?}",
                output.status.code()
            ));
        }
        let version = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if version.is_empty() {
            return Err("docker returned empty version".to_string());
        }
        Ok::<_, String>(version)
    };
    match timeout(DOCKER_PROBE_TIMEOUT, fut).await {
        Ok(Ok(version)) => DockerSection {
            present: true,
            version: Some(version),
            error: None,
        },
        Ok(Err(e)) => DockerSection {
            present: false,
            version: None,
            error: Some(e),
        },
        Err(_) => DockerSection {
            present: false,
            version: None,
            error: Some(format!(
                "docker probe timed out after {}ms",
                DOCKER_PROBE_TIMEOUT.as_millis()
            )),
        },
    }
}

#[cfg(test)]
mod activation_tests {
    //! Key-present states are exercised by handing [`activation_state_for`] an
    //! explicit key inventory, so no test depends on the developer's keychain,
    //! secret files or environment.

    use std::sync::Arc;

    use anseo_core::ProjectId;
    use sqlx::PgPool;

    use super::*;

    fn keys(configured: bool) -> Vec<ApiKeyEntry> {
        [("openai", false), ("anthropic", configured)]
            .into_iter()
            .map(|(provider, configured)| ApiKeyEntry {
                provider: provider.to_string(),
                configured,
                last_used_at: None,
            })
            .collect()
    }

    fn state_for(pool: PgPool) -> AppState {
        let storage = Arc::new(anseo_storage::Storage::from_pool(pool));
        let (events, _rx) = anseo_scheduler::worker::event_channel();
        anseo_core::forbid_keyring();
        AppState::new(
            storage,
            ProjectId::new(),
            events,
            Arc::new("default".to_string()),
        )
    }

    async fn derived(pool: &PgPool, has_key: bool) -> ActivationState {
        let facts = probe_activation_facts(&state_for(pool.clone())).await;
        activation_state_for(facts, &keys(has_key))
    }

    /// Same DDL as the CLI preflight (`apps/cli/src/preflight.rs`); no
    /// migration creates this table.
    async fn create_sentinel_table(pool: &PgPool) {
        sqlx::query(
            "CREATE TABLE anseo_sentinel (\
                id            TEXT        PRIMARY KEY DEFAULT 'instance',\
                instance_uuid UUID        NOT NULL,\
                created_at    TIMESTAMPTZ NOT NULL DEFAULT now()\
            )",
        )
        .execute(pool)
        .await
        .expect("create anseo_sentinel");
    }

    async fn seed_sentinel(pool: &PgPool) {
        create_sentinel_table(pool).await;
        sqlx::query("INSERT INTO anseo_sentinel (instance_uuid) VALUES ($1)")
            .bind(uuid::Uuid::new_v4())
            .execute(pool)
            .await
            .expect("seed sentinel row");
    }

    /// A run from a real provider: `seed_run_with_source` writes `'live'`
    /// explicitly when no source is given. The column default itself is
    /// covered by `crates/storage/tests/prompt_runs_source.rs`.
    async fn seed_run(pool: &PgPool, status: &str) {
        seed_run_with_source(pool, status, None).await;
    }

    async fn seed_mock_run(pool: &PgPool, status: &str) {
        seed_run_with_source(pool, status, Some("mock")).await;
    }

    async fn seed_run_with_source(pool: &PgPool, status: &str, source: Option<&str>) {
        let project_id = uuid::Uuid::new_v4();
        let prompt_id = uuid::Uuid::new_v4();
        sqlx::query("INSERT INTO projects (id, name) VALUES ($1, $2)")
            .bind(project_id)
            .bind(format!("proj-{project_id}"))
            .execute(pool)
            .await
            .expect("seed project");
        sqlx::query("INSERT INTO prompts (id, project_id, name, text) VALUES ($1, $2, 'p', 't')")
            .bind(prompt_id)
            .bind(project_id)
            .execute(pool)
            .await
            .expect("seed prompt");
        sqlx::query(
            "INSERT INTO prompt_runs \
                 (id, prompt_id, provider, provider_model_version, started_at, status, source) \
             VALUES ($1, $2, 'openai', 'test-model', now(), $3, COALESCE($4, 'live'))",
        )
        .bind(uuid::Uuid::new_v4())
        .bind(prompt_id)
        .bind(status)
        .bind(source)
        .execute(pool)
        .await
        .expect("seed prompt run");
    }

    #[test]
    fn derivation_is_first_match_wins() {
        use ActivationState::*;
        for (sentinel, key, run, expected) in [
            (false, false, false, NeedsSetup),
            (false, false, true, NeedsSetup),
            (false, true, false, NeedsSetup),
            (false, true, true, NeedsSetup),
            (true, false, false, NeedsOnboarding),
            (true, false, true, NeedsOnboarding),
            (true, true, false, OnboardingComplete),
            (true, true, true, Activated),
        ] {
            assert_eq!(
                derive_activation_state(sentinel, key, run),
                expected,
                "sentinel={sentinel} key={key} run={run}"
            );
        }
    }

    #[test]
    fn states_serialize_as_snake_case() {
        for (state, wire) in [
            (ActivationState::NeedsSetup, "needs_setup"),
            (ActivationState::NeedsOnboarding, "needs_onboarding"),
            (ActivationState::OnboardingComplete, "onboarding_complete"),
            (ActivationState::Activated, "activated"),
        ] {
            assert_eq!(serde_json::to_value(state).unwrap(), wire);
        }
    }

    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    async fn needs_setup_when_sentinel_table_is_missing(pool: PgPool) {
        seed_run(&pool, "ok").await;
        assert_eq!(derived(&pool, true).await, ActivationState::NeedsSetup);
    }

    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    async fn needs_setup_when_sentinel_table_is_empty(pool: PgPool) {
        create_sentinel_table(&pool).await;
        seed_run(&pool, "ok").await;
        assert_eq!(derived(&pool, true).await, ActivationState::NeedsSetup);
    }

    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    async fn needs_onboarding_when_sentinel_but_no_key(pool: PgPool) {
        seed_sentinel(&pool).await;
        assert_eq!(
            derived(&pool, false).await,
            ActivationState::NeedsOnboarding
        );
        // A successful run does not skip past the missing key.
        seed_run(&pool, "ok").await;
        assert_eq!(
            derived(&pool, false).await,
            ActivationState::NeedsOnboarding
        );
    }

    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    async fn onboarding_complete_when_key_but_no_successful_run(pool: PgPool) {
        seed_sentinel(&pool).await;
        assert_eq!(
            derived(&pool, true).await,
            ActivationState::OnboardingComplete
        );
        seed_run(&pool, "failed").await;
        assert_eq!(
            derived(&pool, true).await,
            ActivationState::OnboardingComplete
        );
    }

    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    async fn activated_when_key_and_successful_run(pool: PgPool) {
        seed_sentinel(&pool).await;
        seed_run(&pool, "failed").await;
        seed_run(&pool, "ok").await;
        assert_eq!(derived(&pool, true).await, ActivationState::Activated);
    }

    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    async fn onboarding_complete_when_only_mock_runs_succeeded(pool: PgPool) {
        seed_sentinel(&pool).await;
        seed_mock_run(&pool, "ok").await;
        seed_mock_run(&pool, "ok").await;
        assert_eq!(
            derived(&pool, true).await,
            ActivationState::OnboardingComplete
        );
        // A failed live run is not a successful one either.
        seed_run(&pool, "failed").await;
        assert_eq!(
            derived(&pool, true).await,
            ActivationState::OnboardingComplete
        );
    }

    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    async fn activated_by_one_live_run_among_mock_runs(pool: PgPool) {
        seed_sentinel(&pool).await;
        seed_mock_run(&pool, "ok").await;
        assert_eq!(
            derived(&pool, true).await,
            ActivationState::OnboardingComplete
        );
        seed_run_with_source(&pool, "ok", Some("live")).await;
        assert_eq!(derived(&pool, true).await, ActivationState::Activated);
    }

    /// Mock runs hold the state back but never push it below what the key
    /// inventory and sentinel already established.
    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    async fn mock_runs_do_not_skip_earlier_funnel_steps(pool: PgPool) {
        seed_mock_run(&pool, "ok").await;
        assert_eq!(derived(&pool, true).await, ActivationState::NeedsSetup);
        seed_sentinel(&pool).await;
        assert_eq!(
            derived(&pool, false).await,
            ActivationState::NeedsOnboarding
        );
    }

    /// End to end through `probe_all`, against the machine's real secret
    /// chain: with only mock runs the state can never be `activated`.
    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    async fn probe_all_never_activates_on_mock_runs(pool: PgPool) {
        seed_sentinel(&pool).await;
        seed_mock_run(&pool, "ok").await;
        let status = probe_all(&state_for(pool)).await;
        let expected = if status.api_keys.iter().any(|k| k.configured) {
            ActivationState::OnboardingComplete
        } else {
            ActivationState::NeedsOnboarding
        };
        assert_eq!(status.activation_state, expected);
    }

    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    async fn needs_setup_when_run_query_fails(pool: PgPool) {
        seed_sentinel(&pool).await;
        sqlx::query("ALTER TABLE prompt_runs RENAME TO prompt_runs_gone")
            .execute(&pool)
            .await
            .expect("rename prompt_runs");
        assert_eq!(derived(&pool, true).await, ActivationState::NeedsSetup);
    }

    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    async fn needs_setup_when_probe_times_out(pool: PgPool) {
        seed_sentinel(&pool).await;
        let mut blocker = pool.begin().await.expect("begin");
        sqlx::query("LOCK TABLE anseo_sentinel IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *blocker)
            .await
            .expect("lock sentinel");
        assert_eq!(derived(&pool, true).await, ActivationState::NeedsSetup);
        blocker.rollback().await.expect("rollback");
    }

    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    async fn needs_setup_when_pool_is_closed(pool: PgPool) {
        seed_sentinel(&pool).await;
        let state = state_for(pool.clone());
        pool.close().await;
        let status = probe_all(&state).await;
        assert_eq!(status.activation_state, ActivationState::NeedsSetup);
    }

    /// Runs the real secret-store chain, whose contents differ per machine, so
    /// it asserts the relation between `api_keys` and `activation_state`.
    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    async fn probe_all_agrees_with_its_own_key_inventory(pool: PgPool) {
        seed_sentinel(&pool).await;
        seed_run(&pool, "ok").await;
        let status = probe_all(&state_for(pool)).await;
        let expected = if status.api_keys.iter().any(|k| k.configured) {
            ActivationState::Activated
        } else {
            ActivationState::NeedsOnboarding
        };
        assert_eq!(status.activation_state, expected);
    }

    // ─── Story 37.14 — funnel stats and the placeholder rule ─────────────────

    use anseo_core::placeholder::PLACEHOLDER_BRAND;

    fn at(rfc3339: &str) -> DateTime<Utc> {
        rfc3339.parse().expect("timestamp")
    }

    /// The same pair of reads as [`probe_funnel_stats`], with an explicit key
    /// inventory in place of the machine's secret store.
    async fn funnel(pool: &PgPool, has_key: bool) -> FunnelStats {
        let facts = read_activation_facts(&state_for(pool.clone())).await;
        funnel_stats_for(facts, &keys(has_key))
    }

    /// One successful live run of a new project called `brand`.
    async fn seed_live_run(
        pool: &PgPool,
        brand: &str,
        example_prompt: bool,
        started_at: DateTime<Utc>,
    ) {
        let (project_id, prompt_id) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        sqlx::query("INSERT INTO projects (id, name) VALUES ($1, $2)")
            .bind(project_id)
            .bind(brand)
            .execute(pool)
            .await
            .expect("seed project");
        sqlx::query("INSERT INTO prompts (id, project_id, name, text) VALUES ($1, $2, 'p', 't')")
            .bind(prompt_id)
            .bind(project_id)
            .execute(pool)
            .await
            .expect("seed prompt");
        sqlx::query(
            "INSERT INTO prompt_runs \
                 (id, prompt_id, provider, provider_model_version, started_at, status, source, \
                  example_prompt) \
             VALUES ($1, $2, 'openai', 'test-model', $3, 'ok', 'live', $4)",
        )
        .bind(uuid::Uuid::new_v4())
        .bind(prompt_id)
        .bind(started_at)
        .bind(example_prompt)
        .execute(pool)
        .await
        .expect("seed run");
    }

    async fn set_init_at(pool: &PgPool, init_at: DateTime<Utc>) {
        sqlx::query("UPDATE anseo_sentinel SET created_at = $1")
            .bind(init_at)
            .execute(pool)
            .await
            .expect("set sentinel time");
    }

    #[test]
    fn seconds_to_first_run_is_whole_never_negative_and_null_without_both_ends() {
        let t = at("2026-06-01T10:00:00Z");
        let millis = |ms: i64| Some(t + chrono::Duration::milliseconds(ms));
        for (init_at, first_live_run_at, expected) in [
            (Some(t), millis(90_000), Some(90)),
            (Some(t), millis(1_999), Some(1)),
            (Some(t), millis(0), Some(0)),
            (Some(t), millis(-500), Some(0)),
            (Some(t), millis(-3_600_000), Some(0)),
            (Some(t), None, None),
            (None, Some(t), None),
            (None, None, None),
        ] {
            let facts = ActivationFacts {
                init_at,
                first_live_run_at,
            };
            assert_eq!(seconds_to_first_run(&facts), expected, "{facts:?}");
        }
    }

    /// Placeholder runs hold the state at `onboarding_complete` with a key
    /// configured, and the funnel says the same; the first run that counts
    /// moves both.
    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    async fn placeholder_runs_never_activate_or_set_first_live_run_at(pool: PgPool) {
        seed_sentinel(&pool).await;
        let init_at = at("2026-06-01T10:00:00Z");
        set_init_at(&pool, init_at).await;
        let early = at("2026-06-01T10:00:10Z");
        seed_live_run(&pool, "Acme", true, early).await;
        seed_live_run(&pool, PLACEHOLDER_BRAND, false, early).await;
        seed_live_run(&pool, "  your BRAND ", false, early).await;
        seed_live_run(&pool, PLACEHOLDER_BRAND, true, early).await;

        let stats = funnel(&pool, true).await;
        assert_eq!(stats.error, None);
        assert_eq!(stats.init_at, Some(init_at));
        assert_eq!(stats.first_live_run_at, None);
        assert_eq!(stats.seconds_to_first_run, None);
        assert_eq!(stats.activation_state, ActivationState::OnboardingComplete);
        assert_eq!(
            derived(&pool, true).await,
            ActivationState::OnboardingComplete
        );

        let counted = at("2026-06-01T10:05:00Z");
        seed_live_run(&pool, "Beta", false, at("2026-06-01T11:00:00Z")).await;
        seed_live_run(&pool, "Acme Two", false, counted).await;
        let stats = funnel(&pool, true).await;
        assert_eq!(stats.first_live_run_at, Some(counted));
        assert_eq!(stats.seconds_to_first_run, Some(300));
        assert_eq!(stats.activation_state, ActivationState::Activated);
        assert_eq!(derived(&pool, true).await, ActivationState::Activated);
    }

    /// A database failure is named, never passed off as "nothing yet".
    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    async fn funnel_reports_timeouts_and_query_failures(pool: PgPool) {
        seed_sentinel(&pool).await;
        seed_run(&pool, "ok").await;

        let assert_unknown = |stats: FunnelStats, expected: &str| {
            let error = stats.error.expect("error must be set");
            assert_eq!(error, expected);
            assert_eq!(stats.init_at, None);
            assert_eq!(stats.first_live_run_at, None);
            assert_eq!(stats.seconds_to_first_run, None);
            assert_eq!(stats.activation_state, ActivationState::NeedsSetup);
        };

        let mut blocker = pool.begin().await.expect("begin");
        sqlx::query("LOCK TABLE anseo_sentinel IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *blocker)
            .await
            .expect("lock sentinel");
        assert_unknown(
            funnel(&pool, true).await,
            "activation probe timed out after 1000ms",
        );
        blocker.rollback().await.expect("rollback");

        // `undefined_table` is an ordinary null for the sentinel table only.
        sqlx::query("ALTER TABLE prompt_runs RENAME TO prompt_runs_gone")
            .execute(&pool)
            .await
            .expect("rename prompt_runs");
        assert_unknown(funnel(&pool, true).await, "activation probe failed");
    }

    /// A tripwire, not a proof: it reads the source of the funnel block and of
    /// the key inventory it calls, and fails when either names a network
    /// client, a URL or a subprocess. It does not see what `sqlx` or the secret
    /// store do; the first talks to this instance's own database.
    #[test]
    fn funnel_stats_block_names_no_network_client() {
        const OUTBOUND: [&str; 7] = [
            "reqwest",
            "hyper",
            "TcpStream",
            "UdpSocket",
            "http://",
            "https://",
            "Command",
        ];
        let names = |source: &str| -> Vec<&str> {
            OUTBOUND
                .into_iter()
                .filter(|needle| source.contains(needle))
                .collect()
        };
        let source = include_str!("setup_probe.rs");
        let between = |start: &str, end: &str| -> &str {
            let from = source.find(start).expect("start marker");
            let len = source[from..].find(end).expect("end marker");
            &source[from..from + len]
        };
        let funnel = between("\n// BEGIN funnel stats", "\n// END funnel stats");
        assert!(funnel.contains("pub async fn probe_funnel_stats"));
        assert!(funnel.contains("async fn read_activation_facts"));
        assert_eq!(names(funnel), Vec::<&str>::new());
        let key_inventory = between("\npub async fn probe_api_keys", "\n}\n");
        assert_eq!(names(key_inventory), Vec::<&str>::new());
        // The needles do match this file's real outbound probe.
        let docker = between("\npub async fn probe_docker", "\n}\n");
        assert_eq!(names(docker), vec!["Command"]);
    }
}
