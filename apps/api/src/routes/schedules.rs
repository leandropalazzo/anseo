#![allow(clippy::doc_overindented_list_items)]
//! Phase 2 Story 10.4 — REST surface for declared schedules.
//!
//! Endpoints (all `X-Anseo-API-Key`-gated):
//!
//! - `GET    /v1/schedules`         — list schedules for the authenticated project
//! - `GET    /v1/schedules/:id`     — fetch one schedule
//! - `POST   /v1/schedules`         — declare a new schedule (validates density
//!                                    + cost caps, mirrors the CLI's checks)
//! - `PUT    /v1/schedules/:id`     — update a schedule (today: pause/unpause +
//!                                    cost-ack timestamp)
//! - `DELETE /v1/schedules/:id`     — remove a schedule (cascades schedule_ticks)
//!
//! The write surface validates against the same `project_schedule_cost`
//! helper the CLI uses (`crates/scheduler/src/lib.rs`), so YAML-side and
//! API-side rejections agree.

use anseo_core::{ProjectId, ProviderName, ScheduleConfig};
use anseo_providers::cost::DEFAULT_PROJECT_MONTHLY_CAP_USD;
use anseo_scheduler::{project_schedule_cost, ScheduleValidationError};
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use uuid::Uuid;

use crate::middleware::auth::AuthenticatedProject;
use crate::middleware::org_guc::OrgContext;
use crate::AppState;

pub fn v1_router() -> Router<AppState> {
    Router::new()
        .route("/schedules", get(list_schedules).post(create_schedule))
        .route(
            "/schedules/:id",
            get(get_schedule)
                .put(update_schedule)
                .delete(delete_schedule),
        )
        .route("/schedules/:id/run", axum::routing::post(run_schedule_now))
}

#[derive(Debug, Serialize)]
pub struct ScheduleSummary {
    pub id: Uuid,
    pub name: String,
    pub cron: String,
    pub prompts: Vec<String>,
    pub providers: Vec<String>,
    pub debounce_minutes: i32,
    pub projected_monthly_usd: Option<f64>,
    pub projection_acknowledged_at: Option<DateTime<Utc>>,
    pub paused: bool,
    pub created_at: DateTime<Utc>,
    pub credential_mode: String,
    pub last_tick_at: Option<DateTime<Utc>>,
    pub last_tick_status: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ListSchedulesResponse {
    pub schedules: Vec<ScheduleSummary>,
}

#[derive(Debug, Deserialize)]
pub struct CreateScheduleRequest {
    pub name: String,
    pub cron: String,
    pub prompts: Vec<String>,
    /// Provider wire names (e.g. `"openai"`, `"anthropic"`); validated
    /// against `ProviderName::parse`.
    pub providers: Vec<String>,
    #[serde(default = "default_debounce")]
    pub debounce_minutes: u32,
    /// Set to `true` to ack a projected monthly cost above the project
    /// cap. Mirrors the CLI's `--allow-expensive`.
    #[serde(default)]
    pub allow_expensive: bool,
    /// `"auto"` | `"managed"` | `"byo_key"`. Defaults to `"auto"` when omitted.
    #[serde(default)]
    pub credential_mode: Option<String>,
}

fn default_debounce() -> u32 {
    anseo_core::DEFAULT_SCHEDULE_DEBOUNCE_MINUTES
}

#[derive(Debug, Deserialize)]
pub struct UpdateScheduleRequest {
    /// Toggle the paused flag. `None` = leave unchanged.
    #[serde(default)]
    pub paused: Option<bool>,
    /// Re-ack a projected monthly cost (e.g. after a cap change).
    /// Sets `projection_acknowledged_at` to `now()` when `true`.
    #[serde(default)]
    pub acknowledge_projection: Option<bool>,
    /// `"auto"` | `"managed"` | `"byo_key"`. Defaults to `"auto"` when omitted.
    #[serde(default)]
    pub credential_mode: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ProjectionPreview {
    pub ticks_per_day: f64,
    pub projected_monthly_usd: f64,
    pub above_cap: bool,
    pub cap_usd: f64,
}

fn err(status: StatusCode, error: &str, message: &str) -> (StatusCode, Json<serde_json::Value>) {
    (
        status,
        Json(serde_json::json!({ "error": error, "message": message })),
    )
}

async fn list_schedules(
    Extension(AuthenticatedProject(project_id)): Extension<AuthenticatedProject>,
    State(state): State<AppState>,
) -> Result<Json<ListSchedulesResponse>, (StatusCode, Json<serde_json::Value>)> {
    let schedules = fetch_schedules(&state, project_id, None).await?;
    Ok(Json(ListSchedulesResponse { schedules }))
}

async fn get_schedule(
    Extension(AuthenticatedProject(project_id)): Extension<AuthenticatedProject>,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ScheduleSummary>, (StatusCode, Json<serde_json::Value>)> {
    let mut schedules = fetch_schedules(&state, project_id, Some(id)).await?;
    schedules.pop().map(Json).ok_or_else(|| {
        err(
            StatusCode::NOT_FOUND,
            "schedule_not_found",
            "no schedule with that id is declared in this project",
        )
    })
}

async fn create_schedule(
    Extension(AuthenticatedProject(project_id)): Extension<AuthenticatedProject>,
    State(state): State<AppState>,
    Json(request): Json<CreateScheduleRequest>,
) -> Result<(StatusCode, Json<ScheduleSummary>), (StatusCode, Json<serde_json::Value>)> {
    let name = request.name.trim().to_string();
    if name.is_empty() {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "invalid_name",
            "`name` is required",
        ));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "invalid_name",
            "`name` must be slug-safe (lowercase ASCII + digits + hyphens)",
        ));
    }
    if request.prompts.is_empty() {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "missing_prompts",
            "`prompts` must list at least one declared prompt name",
        ));
    }
    if request.providers.is_empty() {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "missing_providers",
            "`providers` must list at least one provider",
        ));
    }
    // Providers are wire names (e.g. `"openai"`) plus an OpenRouter-only
    // pinned-model form `"openrouter:<vendor>/<model>"` — each pinned model is
    // its own run, mirroring how standalone providers fan out. The raw strings
    // are persisted verbatim; here we only resolve a `ProviderName` per entry
    // for the cost projection (pinned OpenRouter models each count as a cell).
    let mut parsed_providers: Vec<ProviderName> = Vec::with_capacity(request.providers.len());
    for p in &request.providers {
        let parsed = if let Some(model) = p.strip_prefix("openrouter:") {
            if model.trim().is_empty() {
                return Err(err(
                    StatusCode::BAD_REQUEST,
                    "invalid_provider",
                    &format!("`{p}` is missing an OpenRouter model after the colon"),
                ));
            }
            ProviderName::Openrouter
        } else {
            let Some(parsed) = ProviderName::parse(p) else {
                return Err(err(
                    StatusCode::BAD_REQUEST,
                    "invalid_provider",
                    &format!(
                        "unsupported provider `{p}`; expected one of {} (or `openrouter:<vendor>/<model>`)",
                        ProviderName::all_wire_names().join(", ")
                    ),
                ));
            };
            parsed
        };
        parsed_providers.push(parsed);
    }

    let candidate = ScheduleConfig {
        name: name.clone(),
        cron: request.cron.clone(),
        prompts: request.prompts.clone(),
        providers: parsed_providers,
        debounce_minutes: request.debounce_minutes,
        projection_acknowledged_at: None,
    };
    let projection = project_schedule_cost(&candidate).map_err(map_validation_error)?;
    let above_cap = projection.cost.projected_monthly_usd > DEFAULT_PROJECT_MONTHLY_CAP_USD;
    if above_cap && !request.allow_expensive {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "projection_above_cap",
            &format!(
                "projected monthly cost ${:.2} exceeds cap ${:.2}; resubmit with `allow_expensive: true` to acknowledge",
                projection.cost.projected_monthly_usd, DEFAULT_PROJECT_MONTHLY_CAP_USD
            ),
        ));
    }

    // Validate credential_mode
    let credential_mode = match request.credential_mode.as_deref().unwrap_or("auto") {
        "auto" | "managed" | "byo_key" => request
            .credential_mode
            .as_deref()
            .unwrap_or("auto")
            .to_string(),
        other => {
            return Err(err(
                StatusCode::BAD_REQUEST,
                "invalid_credential_mode",
                &format!(
                    "`credential_mode` must be one of `auto`, `managed`, `byo_key`; got `{other}`"
                ),
            ))
        }
    };

    let id = Uuid::new_v4();
    let acknowledged_at = if above_cap { Some(Utc::now()) } else { None };
    let prompts_json = serde_json::to_value(&candidate.prompts).expect("Vec<String> serializes");
    // Persist the raw provider strings so OpenRouter pinned-model entries
    // (`openrouter:<vendor>/<model>`) survive the round-trip; the dispatcher
    // re-interprets them at tick time.
    let providers_json = serde_json::to_value(&request.providers).expect("Vec<String> serializes");

    let inserted = sqlx::query(
        r#"
        INSERT INTO schedules (
            id, project_id, name, cron, prompts, providers,
            debounce_minutes, projected_monthly_usd,
            projection_acknowledged_at, paused, credential_mode, org_id
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, FALSE, $10,
                COALESCE((SELECT org_id FROM projects WHERE id = $2), default_org_id()))
        "#,
    )
    .bind(id)
    .bind(project_id)
    .bind(&name)
    .bind(&candidate.cron)
    .bind(&prompts_json)
    .bind(&providers_json)
    .bind(candidate.debounce_minutes as i32)
    .bind(projection.cost.projected_monthly_usd)
    .bind(acknowledged_at)
    .bind(&credential_mode)
    .execute(state.storage.tenant_pool())
    .await;

    if let Err(sqlx::Error::Database(db_err)) = &inserted {
        if db_err.code().as_deref() == Some("23505") {
            return Err(err(
                StatusCode::CONFLICT,
                "duplicate_schedule",
                &format!("schedule `{name}` already exists in this project"),
            ));
        }
    }
    inserted.map_err(|e| {
        tracing::error!(error = %e, "schedule insert failed");
        err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "schedule insert failed",
        )
    })?;

    let mut schedules = fetch_schedules(&state, project_id, Some(id)).await?;
    let summary = schedules.pop().ok_or_else(|| {
        err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "schedule was inserted but immediately disappeared",
        )
    })?;
    Ok((StatusCode::CREATED, Json(summary)))
}

async fn update_schedule(
    Extension(AuthenticatedProject(project_id)): Extension<AuthenticatedProject>,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(request): Json<UpdateScheduleRequest>,
) -> Result<Json<ScheduleSummary>, (StatusCode, Json<serde_json::Value>)> {
    if request.paused.is_none()
        && request.acknowledge_projection.is_none()
        && request.credential_mode.is_none()
    {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "no_op",
            "at least one of `paused`, `acknowledge_projection`, or `credential_mode` is required",
        ));
    }

    // Validate credential_mode if provided
    if let Some(ref cm) = request.credential_mode {
        if !matches!(cm.as_str(), "auto" | "managed" | "byo_key") {
            return Err(err(
                StatusCode::BAD_REQUEST,
                "invalid_credential_mode",
                &format!(
                    "`credential_mode` must be one of `auto`, `managed`, `byo_key`; got `{cm}`"
                ),
            ));
        }
    }

    let now = Utc::now();
    let result = sqlx::query(
        r#"
        UPDATE schedules
        SET
            paused = COALESCE($3, paused),
            projection_acknowledged_at = CASE
                WHEN $4::boolean IS TRUE THEN $5
                ELSE projection_acknowledged_at
            END,
            credential_mode = COALESCE($6, credential_mode)
        WHERE id = $1 AND project_id = $2
        "#,
    )
    .bind(id)
    .bind(project_id)
    .bind(request.paused)
    .bind(request.acknowledge_projection)
    .bind(now)
    .bind(request.credential_mode)
    .execute(state.storage.tenant_pool())
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "schedule update failed");
        err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "schedule update failed",
        )
    })?;
    if result.rows_affected() == 0 {
        return Err(err(
            StatusCode::NOT_FOUND,
            "schedule_not_found",
            "no schedule with that id is declared in this project",
        ));
    }
    let mut schedules = fetch_schedules(&state, project_id, Some(id)).await?;
    schedules.pop().map(Json).ok_or_else(|| {
        err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "schedule disappeared after update",
        )
    })
}

async fn delete_schedule(
    Extension(AuthenticatedProject(project_id)): Extension<AuthenticatedProject>,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, (StatusCode, Json<serde_json::Value>)> {
    let result = sqlx::query(r#"DELETE FROM schedules WHERE id = $1 AND project_id = $2"#)
        .bind(id)
        .bind(project_id)
        .execute(state.storage.tenant_pool())
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "schedule delete failed");
            err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "schedule delete failed",
            )
        })?;
    if result.rows_affected() == 0 {
        return Err(err(
            StatusCode::NOT_FOUND,
            "schedule_not_found",
            "no schedule with that id is declared in this project",
        ));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Serialize)]
pub struct RunNowResponse {
    pub tick_id: Uuid,
    pub prompt_run_count: u32,
    pub failed_run_count: u32,
    pub paused_count: u32,
}

/// `POST /v1/schedules/:id/run` — dispatch a schedule immediately, ignoring its
/// cadence + paused flag. Runs synchronously through the same orchestrator the
/// worker uses, persisting `prompt_runs` linked to a fresh `schedule_tick`.
async fn run_schedule_now(
    Extension(AuthenticatedProject(project_id)): Extension<AuthenticatedProject>,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    org_context: Option<Extension<OrgContext>>,
) -> Result<Json<RunNowResponse>, (StatusCode, Json<serde_json::Value>)> {
    let Some(config) = state.config.as_ref() else {
        // A hosted user has no access to the server's config file.
        let message = if state.auth_provider.is_workos() {
            "this server is not configured to run schedules"
        } else {
            "no project config loaded; cannot run schedules until `anseo.yaml` is readable"
        };
        return Err(err(
            StatusCode::SERVICE_UNAVAILABLE,
            "config_unavailable",
            message,
        ));
    };
    let Some(registry) = state.provider_registry.as_ref() else {
        return Err(err(
            StatusCode::SERVICE_UNAVAILABLE,
            "registry_unavailable",
            "provider registry unavailable; configure at least one provider key first",
        ));
    };

    // Story 60.3 — in hosted mode (OrgContext present), debit credits before
    // LLM calls. Fail closed if no credit gate is wired.
    let (gate_org_id, gate_hook) = if let Some(Extension(ctx)) = org_context {
        match state.credit_gate.as_ref() {
            Some(gate) => (Some(ctx.org_id), Some(std::sync::Arc::clone(gate))),
            None => {
                return Err(err(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "credit_gate_unavailable",
                    "credit gate is required for hosted schedule runs but is not configured",
                ));
            }
        }
    } else {
        (None, None)
    };

    let project_config = crate::project_config::project_config(&state, config, project_id)
        .await
        .map_err(|e| {
            tracing::error!(error = %e, "project configuration lookup failed");
            err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "failed to load the project configuration",
            )
        })?;
    let config = &project_config;

    let project_uuid = Uuid::from_bytes(project_id.into_ulid().to_bytes());
    let outcome = anseo_scheduler::dispatch::run_schedule_now(
        state.storage.tenant_pool(),
        &state.storage,
        config,
        registry,
        id,
        project_uuid,
        "api-run-now",
        Utc::now(),
        gate_org_id,
        gate_hook,
    )
    .await
    .map_err(|e| match e {
        anseo_scheduler::worker::WorkerError::TickAlreadyClaimed => err(
            StatusCode::CONFLICT,
            "tick_already_claimed",
            "a run for this schedule is already in flight; try again in a moment",
        ),
        other => {
            tracing::error!(error = %other, schedule_id = %id, "manual schedule run failed");
            err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "run_failed",
                "schedule run failed",
            )
        }
    })?;

    match outcome {
        Some(o) => Ok(Json(RunNowResponse {
            tick_id: o.tick_id,
            prompt_run_count: o.prompt_run_count,
            failed_run_count: o.failed_run_count,
            paused_count: o.paused_count,
        })),
        None => Err(err(
            StatusCode::NOT_FOUND,
            "schedule_not_found",
            "no schedule with that id is declared in this project",
        )),
    }
}

fn map_validation_error(e: ScheduleValidationError) -> (StatusCode, Json<serde_json::Value>) {
    match &e {
        ScheduleValidationError::UnsupportedCadence(expr) => err(
            StatusCode::BAD_REQUEST,
            "unsupported_cadence",
            &format!("`cron` `{expr}` is not a supported cadence"),
        ),
        ScheduleValidationError::PerScheduleHourlyCap {
            ticks_per_hour,
            cap,
            ..
        } => err(
            StatusCode::BAD_REQUEST,
            "schedule_density_cap",
            &format!(
                "schedule would tick {ticks_per_hour:.2}×/hour, above the cap of {cap:.2}/hour"
            ),
        ),
        ScheduleValidationError::ProviderDailyCap {
            provider,
            ticks_per_day,
            cap,
            ..
        } => err(
            StatusCode::BAD_REQUEST,
            "provider_density_cap",
            &format!(
                "provider `{}` would tick {ticks_per_day:.2}×/day, above the cap of {cap:.2}/day",
                provider.as_wire_str()
            ),
        ),
    }
}

async fn fetch_schedules(
    state: &AppState,
    project_id: ProjectId,
    only_id: Option<Uuid>,
) -> Result<Vec<ScheduleSummary>, (StatusCode, Json<serde_json::Value>)> {
    let project_uuid = Uuid::from_bytes(project_id.into_ulid().to_bytes());

    let raw = sqlx::query(
        r#"
        SELECT
            s.id                              AS id,
            s.name                            AS name,
            s.cron                            AS cron,
            s.prompts                         AS prompts,
            s.providers                       AS providers,
            s.debounce_minutes                AS debounce_minutes,
            s.projected_monthly_usd           AS projected_monthly_usd,
            s.projection_acknowledged_at      AS projection_acknowledged_at,
            s.paused                          AS paused,
            s.created_at                      AS created_at,
            s.credential_mode                 AS credential_mode,
            (
                SELECT MAX(t.tick_ts)
                FROM schedule_ticks t
                WHERE t.schedule_id = s.id
            ) AS last_tick_at,
            (
                SELECT t.status
                FROM schedule_ticks t
                WHERE t.schedule_id = s.id
                ORDER BY t.tick_ts DESC
                LIMIT 1
            ) AS last_tick_status
        FROM schedules s
        WHERE s.project_id = $1
          AND ($2::uuid IS NULL OR s.id = $2)
        ORDER BY s.created_at DESC
        LIMIT 500
        "#,
    )
    .bind(project_uuid)
    .bind(only_id)
    .fetch_all(state.storage.tenant_pool())
    .await
    .map_err(|e| {
        tracing::error!(error = %e, route = "schedules", "fetch failed");
        err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "schedule fetch failed",
        )
    })?;

    raw.iter()
        .map(
            |r| -> Result<ScheduleSummary, (StatusCode, Json<serde_json::Value>)> {
                let prompts_val: serde_json::Value = r.try_get("prompts").map_err(|e| {
                    tracing::error!(error = %e, "schedule prompts decode failed");
                    err(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "internal_error",
                        "schedule decode failed",
                    )
                })?;
                let providers_val: serde_json::Value = r.try_get("providers").map_err(|e| {
                    tracing::error!(error = %e, "schedule providers decode failed");
                    err(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "internal_error",
                        "schedule decode failed",
                    )
                })?;
                Ok(ScheduleSummary {
                    id: r.try_get("id").map_err(|e| {
                        tracing::error!(error = %e);
                        err(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "internal_error",
                            "schedule decode failed",
                        )
                    })?,
                    name: r.try_get("name").map_err(|e| {
                        tracing::error!(error = %e);
                        err(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "internal_error",
                            "schedule decode failed",
                        )
                    })?,
                    cron: r.try_get("cron").map_err(|e| {
                        tracing::error!(error = %e);
                        err(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "internal_error",
                            "schedule decode failed",
                        )
                    })?,
                    prompts: serde_json::from_value(prompts_val).unwrap_or_default(),
                    providers: serde_json::from_value(providers_val).unwrap_or_default(),
                    debounce_minutes: r.try_get("debounce_minutes").map_err(|e| {
                        tracing::error!(error = %e);
                        err(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "internal_error",
                            "schedule decode failed",
                        )
                    })?,
                    projected_monthly_usd: r.try_get("projected_monthly_usd").unwrap_or(None),
                    projection_acknowledged_at: r
                        .try_get("projection_acknowledged_at")
                        .unwrap_or(None),
                    paused: r.try_get("paused").map_err(|e| {
                        tracing::error!(error = %e);
                        err(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "internal_error",
                            "schedule decode failed",
                        )
                    })?,
                    created_at: r.try_get("created_at").map_err(|e| {
                        tracing::error!(error = %e);
                        err(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "internal_error",
                            "schedule decode failed",
                        )
                    })?,
                    credential_mode: r
                        .try_get::<String, _>("credential_mode")
                        .unwrap_or_else(|_| "auto".to_string()),
                    last_tick_at: r.try_get("last_tick_at").unwrap_or(None),
                    last_tick_status: r.try_get("last_tick_status").unwrap_or(None),
                })
            },
        )
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AuthProvider;

    /// The answer to Run now from a server that has no config loaded. The
    /// config is checked before the database is used, so the pool never connects.
    async fn run_now_without_config(provider: AuthProvider) -> (StatusCode, serde_json::Value) {
        let pool = sqlx::PgPool::connect_lazy("postgres://anseo:anseo@127.0.0.1:1/__schedules__")
            .expect("connect_lazy does no IO");
        let project = ProjectId::new();
        let (events, _) = tokio::sync::broadcast::channel(1);
        let state = AppState::new(
            std::sync::Arc::new(anseo_storage::Storage::from_pool(pool)),
            project,
            events,
            std::sync::Arc::new("test".to_string()),
        )
        .with_auth_provider(provider);
        let (status, Json(body)) = run_schedule_now(
            Extension(AuthenticatedProject(project)),
            State(state),
            Path(Uuid::new_v4()),
            None,
        )
        .await
        .expect_err("no config is loaded");
        (status, body)
    }

    #[tokio::test]
    async fn run_now_without_config_names_no_file_when_hosted() {
        let (status, body) = run_now_without_config(AuthProvider::Workos).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            body,
            serde_json::json!({
                "error": "config_unavailable",
                "message": "this server is not configured to run schedules",
            })
        );
    }

    #[tokio::test]
    async fn run_now_without_config_names_the_file_in_self_host() {
        let (status, body) = run_now_without_config(AuthProvider::Legacy).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            body,
            serde_json::json!({
                "error": "config_unavailable",
                "message": "no project config loaded; cannot run schedules until `anseo.yaml` is readable",
            })
        );
    }

    /// D4: `RunNowResponse` must serialize `paused_count` in the JSON wire
    /// format so callers can distinguish paused-insufficient-credits cells from
    /// failed cells.
    #[test]
    fn run_now_response_serializes_paused_count() {
        let r = RunNowResponse {
            tick_id: uuid::Uuid::new_v4(),
            prompt_run_count: 2,
            failed_run_count: 0,
            paused_count: 3,
        };
        let json = serde_json::to_value(&r).expect("must serialize");
        assert_eq!(
            json["paused_count"], 3,
            "paused_count must be present in JSON: {json}"
        );
        assert_eq!(json["prompt_run_count"], 2);
        assert_eq!(json["failed_run_count"], 0);
        assert!(
            json.get("tick_id").is_some(),
            "tick_id must be present in JSON"
        );
    }

    /// D4 partial-pause scenario: a mix of paused and successful cells produces
    /// a correct `paused_count` in the response shape.
    #[test]
    fn run_now_response_partial_pause_shape() {
        // 1 success + 2 paused → paused_count = 2
        let r = RunNowResponse {
            tick_id: uuid::Uuid::new_v4(),
            prompt_run_count: 1,
            failed_run_count: 0,
            paused_count: 2,
        };
        let json = serde_json::to_value(&r).expect("must serialize");
        assert_eq!(
            json["paused_count"], 2,
            "partial-pause: paused_count must be 2"
        );
        // A partial-pause tick must have both paused_count >= 1 and prompt_run_count >= 1.
        assert!(
            json["paused_count"].as_u64().unwrap() >= 1,
            "paused_count must be >= 1 on partial pause"
        );
        assert!(
            json["prompt_run_count"].as_u64().unwrap() >= 1,
            "prompt_run_count must be >= 1 on partial success"
        );
    }
}
