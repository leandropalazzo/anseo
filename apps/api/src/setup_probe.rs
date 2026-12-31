#![allow(clippy::doc_overindented_list_items)]
//! Story 15.1 — Synchronous probe functions for `GET /v1/setup/status`.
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
    /// Successful mock runs (`prompt_runs.source = 'mock'`) do not count.
    OnboardingComplete,
    /// At least one live prompt run has succeeded.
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

/// The database half of the activation derivation. `Default` (nothing present)
/// is the conservative answer used whenever the database cannot be read.
#[derive(Debug, Clone, Copy, Default)]
struct ActivationFacts {
    has_sentinel: bool,
    /// A `status = 'ok'` run with `source = 'live'` exists.
    has_successful_run: bool,
}

/// Reads [`ActivationFacts`], bounded by `DEFAULT_PROBE_TIMEOUT`. Any query
/// error or timeout yields the default, which derives to `needs_setup`. That
/// includes a missing `anseo_sentinel` table (`undefined_table`): the table is
/// created by the CLI preflight rather than by a migration.
async fn probe_activation_facts(state: &AppState) -> ActivationFacts {
    let pool = state.storage.pool();
    let fut = async {
        let has_sentinel: bool =
            sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM anseo_sentinel)")
                .fetch_one(pool)
                .await?;
        if !has_sentinel {
            return Ok(ActivationFacts::default());
        }
        // Only a real provider answer activates the instance; a mock run
        // succeeds by construction and proves nothing about the setup.
        let has_successful_run: bool = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (\
                 SELECT 1 FROM prompt_runs WHERE status = 'ok' AND source = 'live'\
             )",
        )
        .fetch_one(pool)
        .await?;
        Ok::<_, sqlx::Error>(ActivationFacts {
            has_sentinel,
            has_successful_run,
        })
    };
    match timeout(DEFAULT_PROBE_TIMEOUT, fut).await {
        Ok(Ok(facts)) => facts,
        Ok(Err(e)) => {
            tracing::debug!(error = %e, "activation probe failed; reporting needs_setup");
            ActivationFacts::default()
        }
        Err(_) => {
            tracing::debug!("activation probe timed out; reporting needs_setup");
            ActivationFacts::default()
        }
    }
}

/// Combines the database facts with the key inventory from [`probe_api_keys`].
/// An unreadable or timed-out secret store already reports every provider as
/// unconfigured there, so it can only hold the state back, never advance it.
fn activation_state_for(facts: ActivationFacts, api_keys: &[ApiKeyEntry]) -> ActivationState {
    derive_activation_state(
        facts.has_sentinel,
        api_keys.iter().any(|k| k.configured),
        facts.has_successful_run,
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
}
