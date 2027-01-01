//! Story 69.1 — Citation Intelligence governed analytics:
//!   GET  /analytics/recipes                      search recipes
//!   GET  /analytics/recipes/:recipe_id           one recipe
//!   POST /analytics/recipes/:recipe_id/run       run a recipe (0 credits, no LLM)
//!   GET  /analytics/metrics                      metric definitions
//!   POST /analytics/ask                          Analytics Agent
//!   POST|GET|DELETE /analytics/byok              Agency/Enterprise endpoint config
//!   POST /analytics/byok/use-managed-default     route questions to the default
//!
//! Mounted under `/v1` and `/api/v1` with the same auth layers. Capabilities
//! are enforced inside each handler; the `RequiredCapability` markers document
//! them for the surface coverage guard.

use std::future::Future;
use std::pin::Pin;

use anseo_analytics::semantic::{self, RecipeError, RunContext};
use anseo_core::access::{caps, CallerContext, Decision};
use anseo_core::Secret;
use axum::extract::rejection::JsonRejection;
use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::{Extension, Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::analytics_agent::client::{LlmClient, UpstreamError};
use crate::analytics_agent::config::ZeroEgress;
use crate::analytics_agent::orchestrator::{Agent, AgentError};
use crate::analytics_agent::{ssrf, LlmEndpoint};
use crate::extractors::ProjectScope;
use crate::key_limit::{key_forbidden, names_domain, KeyLimit};
use crate::middleware::auth::AuthenticatedProject;
use crate::middleware::authz::{enforce_capability, RequiredCapability};
use crate::recipe_access::{enforce_recipe, forbidden, granted_capabilities};
use crate::AppState;

const MAX_QUESTION_CHARS: usize = 2_000;
const DEFAULT_RETRY_AFTER: u64 = 30;

type Caller = Option<Extension<CallerContext>>;
type Key = Option<Extension<AuthenticatedProject>>;

/// Organization-wide read routes: `org:read` admits every organization role.
/// A recipe's `required_capability` can still refuse execution.
pub fn governed_router() -> Router<AppState> {
    let read = || Extension(RequiredCapability(caps::ORG_READ));
    Router::new()
        .route(
            "/analytics/recipes",
            get(search_recipes).route_layer(read()),
        )
        .route(
            "/analytics/recipes/:recipe_id",
            get(get_recipe).route_layer(read()),
        )
        .route(
            "/analytics/recipes/:recipe_id/run",
            post(run_recipe).route_layer(read()),
        )
        .route("/analytics/metrics", get(list_metrics).route_layer(read()))
        .route("/analytics/ask", post(ask).route_layer(read()))
}

/// Endpoint configuration, behind the unchanged tenant stack.
pub fn byok_router() -> Router<AppState> {
    Router::new()
        .route(
            "/analytics/byok",
            post(put_byok).route_layer(Extension(RequiredCapability(caps::API_KEY_CREATE))),
        )
        .route(
            "/analytics/byok",
            get(get_byok).route_layer(Extension(RequiredCapability(caps::API_KEY_LIST))),
        )
        .route(
            "/analytics/byok",
            axum::routing::delete(delete_byok)
                .route_layer(Extension(RequiredCapability(caps::API_KEY_REVOKE))),
        )
        .route(
            "/analytics/byok/use-managed-default",
            post(use_managed_default).route_layer(Extension(RequiredCapability(caps::ORG_UPDATE))),
        )
}

fn error(status: StatusCode, code: &str, message: &str) -> Response {
    (status, Json(json!({"error": code, "message": message}))).into_response()
}

fn internal(context: &'static str, e: impl std::fmt::Display) -> Response {
    tracing::error!(event = "analytics_agent.internal_error", context, error = %e);
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal_error",
        "the request could not be completed",
    )
}

fn llm_unavailable(retry_after: Option<u64>) -> Response {
    let mut response = error(
        StatusCode::SERVICE_UNAVAILABLE,
        "analytics_llm_unavailable",
        "the Analytics Agent is unavailable; governed recipes can still be run directly",
    );
    if let Some(seconds) = retry_after {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, seconds.into());
    }
    response
}

fn byok_forbidden() -> Response {
    error(
        StatusCode::FORBIDDEN,
        "byok_requires_agency_or_enterprise",
        "Bring-Your-Own-Key requires an Agency or Enterprise plan",
    )
}

async fn require_cap(state: &AppState, caller: &Caller, cap: &str) -> Result<(), Response> {
    enforce_capability(state, caller.as_ref().map(|c| c.0), cap)
        .await
        .map(|_| ())
}

fn project_uuid(id: anseo_core::ProjectId) -> Uuid {
    Uuid::from_bytes(id.into_ulid().to_bytes())
}

/// The caller's organization: the composed caller context, else the owner of
/// the API key's project.
async fn org_of(state: &AppState, caller: &Caller, project: Uuid) -> Result<Uuid, Response> {
    if let Some(Extension(ctx)) = caller {
        return Ok(ctx.org_id);
    }
    state
        .storage
        .analytics_agent()
        .project_org(project)
        .await
        .map_err(|e| internal("org_lookup", e))?
        .ok_or_else(|| {
            error(
                StatusCode::NOT_FOUND,
                "project_not_found",
                "project not found",
            )
        })
}

async fn brand_decision(state: &AppState, caller: Option<CallerContext>, brand: Uuid) -> Decision {
    match caller {
        None => Decision::Allow { role: None },
        Some(ctx) => state.brand_access(&ctx, brand).await,
    }
}

async fn brand_visible(state: &AppState, caller: Option<CallerContext>, brand: Uuid) -> bool {
    matches!(
        brand_decision(state, caller, brand).await,
        Decision::Allow { .. }
    )
}

/// Brand-data check for a direct recipe run. These routes are not behind the
/// brand guard, so both the named brand and the header's default brand are
/// checked here. Organization-wide recipes need no brand access.
async fn require_brand_access(
    state: &AppState,
    caller: Option<CallerContext>,
    recipe_id: &str,
    parameters: &Value,
    default_brand: Uuid,
) -> Result<(), Response> {
    let brand_scoped = semantic::catalog()
        .map_err(|e| internal("catalog", e))?
        .recipe(recipe_id)
        .is_some_and(|r| r.brand_scoped);
    if !brand_scoped {
        return Ok(());
    }
    let (brand, named) = match parameters.get("brand_id") {
        None | Some(Value::Null) => (default_brand, false),
        // An unreadable id is rejected by parameter validation.
        Some(value) => match value.as_str().and_then(semantic::params::parse_id) {
            Some(brand) => (brand, true),
            None => return Ok(()),
        },
    };
    match brand_decision(state, caller, brand).await {
        Decision::Allow { .. } => Ok(()),
        Decision::Unavailable => Err(error(
            StatusCode::SERVICE_UNAVAILABLE,
            "service_unavailable",
            "brand access could not be checked",
        )),
        // No existence leak for a brand the caller named.
        Decision::Deny { .. } if named => Err(brand_not_found()),
        Decision::Deny { .. } => Err(error(
            StatusCode::FORBIDDEN,
            "brand_forbidden",
            "the selected brand is not visible to this operator",
        )),
    }
}

fn brand_not_found() -> Response {
    error(StatusCode::NOT_FOUND, "brand_not_found", "brand not found")
}

fn recipe_not_found() -> Response {
    error(StatusCode::NOT_FOUND, "recipe_not_found", "unknown recipe")
}

// ---------------------------------------------------------------------------
// Governed catalog and direct recipe execution
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct SearchParams {
    query: Option<String>,
    topic: Option<String>,
    limit: Option<usize>,
}

async fn search_recipes(
    State(state): State<AppState>,
    caller: Caller,
    params: Result<Query<SearchParams>, QueryRejection>,
) -> Result<Json<Value>, Response> {
    require_cap(&state, &caller, caps::ORG_READ).await?;
    let Query(params) = params.map_err(|_| {
        error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "query, topic and limit must match the documented types",
        )
    })?;
    semantic::search_recipes(
        params.query.as_deref(),
        params.topic.as_deref(),
        params.limit,
    )
    .map(Json)
    .map_err(|e| internal("catalog", e))
}

async fn get_recipe(
    State(state): State<AppState>,
    caller: Caller,
    recipe_id: Result<Path<String>, PathRejection>,
) -> Result<Json<Value>, Response> {
    let Path(recipe_id) = recipe_id.map_err(|_| {
        error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "path parameter is not valid UTF-8",
        )
    })?;
    require_cap(&state, &caller, caps::ORG_READ).await?;
    semantic::get_recipe(&recipe_id)
        .map_err(|e| internal("catalog", e))?
        .map(Json)
        .ok_or_else(recipe_not_found)
}

#[derive(Deserialize)]
pub struct MetricParams {
    query: Option<String>,
}

async fn list_metrics(
    State(state): State<AppState>,
    caller: Caller,
    params: Result<Query<MetricParams>, QueryRejection>,
) -> Result<Json<Value>, Response> {
    require_cap(&state, &caller, caps::ORG_READ).await?;
    let Query(params) = params.map_err(|_| {
        error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "query must be a string",
        )
    })?;
    semantic::list_metrics(params.query.as_deref())
        .map(Json)
        .map_err(|e| internal("catalog", e))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunRequest {
    #[serde(default)]
    parameters: Option<Value>,
}

async fn run_recipe(
    State(state): State<AppState>,
    caller: Caller,
    key: Key,
    scope: ProjectScope,
    recipe_id: Result<Path<String>, PathRejection>,
    body: Result<Json<RunRequest>, JsonRejection>,
) -> Result<Response, Response> {
    let Path(recipe_id) = recipe_id.map_err(|_| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "invalid_parameters",
                "message": "path parameter is not valid UTF-8",
                "missing_parameters": [],
                "unused_parameters": [],
                "type_mismatches": [],
            })),
        )
            .into_response()
    })?;
    require_cap(&state, &caller, caps::ORG_READ).await?;
    let catalog = semantic::catalog().map_err(|e| internal("catalog", e))?;
    if let Some(recipe) = catalog.recipe(&recipe_id) {
        enforce_recipe(&state, caller.as_ref().map(|c| c.0), recipe).await?;
    }
    let Json(request) = body.map_err(|_| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "invalid_parameters",
                "message": "expected a JSON object with a `parameters` object",
                "missing_parameters": [],
                "unused_parameters": [],
                "type_mismatches": [],
            })),
        )
            .into_response()
    })?;
    let default_brand = project_uuid(scope.id());
    let key_project = key.map(|Extension(AuthenticatedProject(p))| project_uuid(p));
    let org_id = org_of(&state, &caller, key_project.unwrap_or(default_brand)).await?;
    let parameters = request.parameters.unwrap_or_else(|| json!({}));
    if names_domain(&parameters) && KeyLimit::of(&state, caller.as_ref().map(|c| c.0)).is_limited()
    {
        return Err(key_forbidden());
    }

    require_brand_access(
        &state,
        caller.map(|c| c.0),
        &recipe_id,
        &parameters,
        default_brand,
    )
    .await?;

    let outcome = semantic::run_recipe(
        &state.storage,
        state.analytics_agent.engine,
        RunContext {
            org_id,
            default_brand,
        },
        &recipe_id,
        &parameters,
    )
    .await;
    match outcome {
        Ok(outcome) => Ok(Json(outcome.widget).into_response()),
        Err(RecipeError::UnknownRecipe) => Err(recipe_not_found()),
        Err(RecipeError::InvalidParameters(report)) => Err((
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "invalid_parameters",
                "message": "invalid parameters",
                "missing_parameters": report.missing_parameters,
                "unused_parameters": report.unused_parameters,
                "type_mismatches": report.type_mismatches,
            })),
        )
            .into_response()),
        Err(RecipeError::NotFound("domain")) => Err(error(
            StatusCode::NOT_FOUND,
            "domain_not_found",
            "domain not found",
        )),
        Err(RecipeError::NotFound(_)) => Err(brand_not_found()),
        Err(RecipeError::Timeout) => Err(error(
            StatusCode::SERVICE_UNAVAILABLE,
            "recipe_timeout",
            "the recipe exceeded its time limit; narrow the window",
        )),
        Err(e) => Err(internal("recipe", e)),
    }
}

// ---------------------------------------------------------------------------
// Analytics Agent
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AskRequest {
    question: String,
}

/// Which endpoint answers this organization's question. No fallback: a
/// dedicated or BYOK organization never reaches another provider.
async fn resolve_client(state: &AppState, org_id: Uuid) -> Result<(LlmClient, Secret), Response> {
    let config = &state.analytics_agent;
    let build =
        |endpoint: LlmEndpoint, direct: bool, pin: Option<&(String, Vec<std::net::SocketAddr>)>| {
            let secret = endpoint.api_key.clone();
            LlmClient::new(endpoint, direct, pin)
                .map(|client| (client, secret))
                .map_err(|_| llm_unavailable(None))
        };

    match &config.zero_egress {
        ZeroEgress::Invalid => return Err(llm_unavailable(None)),
        ZeroEgress::Tenants(tenants) => {
            if let Some(dedicated) = tenants.get(&org_id) {
                let endpoint = dedicated.clone().ok_or_else(|| llm_unavailable(None))?;
                return build(endpoint, true, None);
            }
        }
    }

    let repo = state.storage.analytics_agent();
    let byok = repo.byok_config(org_id).await.map_err(|e| {
        tracing::error!(event = "analytics_agent.byok_lookup_failed", error = %e);
        llm_unavailable(None)
    })?;
    match byok {
        Some(byok) if !byok.use_managed_default => {
            // The plan is checked before the key is ever decrypted.
            require_byok_plan(state, org_id).await?;
            let vetted = ssrf::vet(
                &byok.base_url,
                config.resolver.as_ref(),
                config.allow_test_loopback,
            )
            .await
            .map_err(|e| {
                tracing::warn!(event = "analytics_agent.byok_endpoint_rejected", %org_id, reason = %e);
                llm_unavailable(None)
            })?;
            let api_key = repo
                .decrypt_byok_key(org_id)
                .await
                .map_err(|e| {
                    tracing::error!(event = "analytics_agent.byok_decrypt_failed", error = %e);
                    llm_unavailable(None)
                })?
                .ok_or_else(|| llm_unavailable(None))?;
            let endpoint = LlmEndpoint {
                base_url: vetted.base_url,
                api_key,
                model: byok.model,
            };
            build(endpoint, true, vetted.pin.as_ref())
        }
        _ => {
            let endpoint = config
                .default_endpoint
                .clone()
                .ok_or_else(|| llm_unavailable(None))?;
            build(endpoint, false, None)
        }
    }
}

async fn require_byok_plan(state: &AppState, org_id: Uuid) -> Result<(), Response> {
    crate::routes::providers::require_byok_plan(state, org_id)
        .await
        .map(|_| ())
        .map_err(|(status, _)| {
            if status == StatusCode::FORBIDDEN {
                byok_forbidden()
            } else {
                error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "service_unavailable",
                    "the plan could not be checked",
                )
            }
        })
}

async fn ask(
    State(state): State<AppState>,
    caller: Caller,
    key: Key,
    scope: ProjectScope,
    body: Result<Json<AskRequest>, JsonRejection>,
) -> Result<Response, Response> {
    let key_project = key.map(|Extension(AuthenticatedProject(p))| project_uuid(p));
    let default_brand = project_uuid(scope.id());
    if caller.is_none() && key_project.is_none() {
        return Err(error(
            StatusCode::UNAUTHORIZED,
            "auth_required",
            "an API key is required",
        ));
    }
    require_cap(&state, &caller, caps::ORG_READ).await?;

    let invalid = || {
        error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "expected {\"question\": string} with 1 to 2000 characters",
        )
    };
    let Json(request) = body.map_err(|_| invalid())?;
    let question = request.question.trim();
    if question.is_empty() || request.question.chars().count() > MAX_QUESTION_CHARS {
        return Err(invalid());
    }

    let org_id = org_of(&state, &caller, key_project.unwrap_or(default_brand)).await?;
    let (client, llm_key) = resolve_client(&state, org_id).await?;

    let config = state.analytics_agent.clone();
    let fair_use = state
        .storage
        .analytics_agent()
        .admit(org_id, config.hourly_limit, config.daily_limit)
        .await
        .map_err(|e| {
            tracing::error!(event = "analytics_agent.fair_use_unavailable", error = %e);
            error(
                StatusCode::SERVICE_UNAVAILABLE,
                "analytics_fair_use_unavailable",
                "usage limits cannot be checked right now",
            )
        })?;
    if !fair_use.admitted {
        let reset_at = if fair_use.day.remaining() == 0 {
            fair_use.day.reset_at
        } else {
            fair_use.hour.reset_at
        };
        let retry = (reset_at - fair_use.now).num_seconds().max(1);
        return Ok((
            StatusCode::TOO_MANY_REQUESTS,
            [(header::RETRY_AFTER, retry.to_string())],
            Json(json!({
                "error": "analytics_fair_use_limit_exceeded",
                "message": "your organization has reached its Analytics Agent question limit",
                "retry_after_seconds": retry,
                "credits_charged": 0,
            })),
        )
            .into_response());
    }

    let ctx = caller.map(|c| c.0);
    let granted = granted_capabilities(&state, ctx).await?;
    let visibility_state = state.clone();
    let visible = move |brand: Uuid| -> Pin<Box<dyn Future<Output = bool> + Send>> {
        let state = visibility_state.clone();
        Box::pin(async move { brand_visible(&state, ctx, brand).await })
    };
    let agent = Agent {
        storage: &state.storage,
        config: &config,
        client,
        context: RunContext {
            org_id,
            default_brand,
        },
        brand_visible: &visible,
        key_bound: KeyLimit::of(&state, ctx).is_limited(),
        granted,
        secrets: vec![llm_key],
    };
    let answer = agent.answer(question).await.map_err(|e| {
        tracing::warn!(event = "analytics_agent.ask_failed", %org_id, reason = ?e);
        match e {
            AgentError::Upstream(
                UpstreamError::Timeout | UpstreamError::Connect | UpstreamError::Status(502..=504),
            ) => llm_unavailable(None),
            AgentError::Upstream(UpstreamError::RateLimited {
                retry_after_seconds,
            }) => llm_unavailable(Some(retry_after_seconds.unwrap_or(DEFAULT_RETRY_AFTER))),
            AgentError::Upstream(_) => error(
                StatusCode::BAD_GATEWAY,
                "analytics_llm_error",
                "the language model returned an unusable response",
            ),
            AgentError::RecipeForbidden => {
                forbidden("the answer needs data this operator is not permitted to read")
            }
            AgentError::RecipeUnavailable => error(
                StatusCode::SERVICE_UNAVAILABLE,
                "recipe_unavailable",
                "a governed recipe could not be executed",
            ),
        }
    })?;

    let lineage = answer.widget.as_ref().map(|w| &w.lineage);
    Ok(Json(json!({
        "status": if answer.widget.is_some() { "ok" } else { "no_match" },
        "answer": answer.answer,
        "widget": &answer.widget,
        "lineage": lineage,
        "credits_charged": 0,
        "fair_use": {
            "limit": fair_use.hour.limit,
            "remaining": fair_use.hour.remaining(),
            "reset_at": fair_use.hour.reset_at,
            "daily_limit": fair_use.day.limit,
            "daily_remaining": fair_use.day.remaining(),
            "daily_reset_at": fair_use.day.reset_at,
        },
        "suggested_recipes": answer.suggested_recipes,
    }))
    .into_response())
}

// ---------------------------------------------------------------------------
// BYOK (Agency and Enterprise)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ByokRequest {
    base_url: String,
    api_key: Secret,
    model: String,
}

/// Capability and plan gate for storing and removing the configuration.
async fn byok_gate(state: &AppState, caller: &Caller, cap: &str) -> Result<Uuid, Response> {
    let ctx = caller.as_ref().ok_or_else(byok_forbidden)?.0;
    require_cap(state, caller, cap).await?;
    require_cap(state, caller, caps::ORG_UPDATE).await?;
    require_byok_plan(state, ctx.org_id).await?;
    Ok(ctx.org_id)
}

/// Gate for reading the configuration's metadata: the capability that lists
/// provider-key metadata, and the plan. A hosted project API key acts as an
/// operator and holds that capability too, but this configuration belongs to
/// the whole organization, so a key is still asked for `org:update`, which an
/// operator lacks.
async fn byok_read_gate(state: &AppState, caller: &Caller) -> Result<Uuid, Response> {
    let ctx = caller.as_ref().ok_or_else(byok_forbidden)?.0;
    require_cap(state, caller, caps::API_KEY_LIST).await?;
    if KeyLimit::of(state, Some(ctx)).is_limited() {
        require_cap(state, caller, caps::ORG_UPDATE).await?;
    }
    require_byok_plan(state, ctx.org_id).await?;
    Ok(ctx.org_id)
}

fn vault_unavailable() -> Response {
    error(
        StatusCode::SERVICE_UNAVAILABLE,
        "vault_unavailable",
        "key vault is not configured; set ANSEO_PROVIDER_KEY_MASTER_KEY",
    )
}

async fn byok_metadata(state: &AppState, org_id: Uuid) -> Result<Value, Response> {
    let row = state
        .storage
        .analytics_agent()
        .byok_config(org_id)
        .await
        .map_err(|e| internal("byok_read", e))?;
    Ok(match row {
        Some(row) => json!({
            "configured": true,
            "base_url": row.base_url,
            "model": row.model,
            "key_hint": row.key_hint,
            "use_managed_default": row.use_managed_default,
            "updated_at": row.updated_at,
        }),
        None => json!({"configured": false}),
    })
}

async fn put_byok(
    State(state): State<AppState>,
    caller: Caller,
    body: Result<Json<ByokRequest>, JsonRejection>,
) -> Result<Json<Value>, Response> {
    let org_id = byok_gate(&state, &caller, caps::API_KEY_CREATE).await?;
    // The rejection text could quote the submitted body: never forward it.
    let Json(request) = body.map_err(|_| {
        error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "expected {\"base_url\", \"api_key\", \"model\"}",
        )
    })?;
    let model = request.model.trim();
    if model.is_empty() || model.len() > 200 || !model.chars().all(|c| c.is_ascii_graphic()) {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "validation_failed",
            "model must be 1 to 200 printable characters",
        ));
    }
    let config = &state.analytics_agent;
    let vetted = ssrf::vet(
        &request.base_url,
        config.resolver.as_ref(),
        config.allow_test_loopback,
    )
    .await
    .map_err(|e| error(StatusCode::BAD_REQUEST, "invalid_endpoint", &e.to_string()))?;
    if anseo_core::vault_cipher::master_key_from_env().is_err() {
        return Err(vault_unavailable());
    }
    state
        .storage
        .analytics_agent()
        .upsert_byok(org_id, &vetted.base_url, model, &request.api_key)
        .await
        .map_err(|e| {
            use anseo_storage::repositories::analytics_agent::AnalyticsAgentError as E;
            match e {
                E::InvalidKeyFormat => {
                    error(StatusCode::BAD_REQUEST, "validation_failed", &e.to_string())
                }
                E::Cipher(_) => vault_unavailable(),
                E::Database(_) => internal("byok_write", e),
            }
        })?;
    tracing::info!(event = "analytics_agent.byok_configured", %org_id);
    byok_metadata(&state, org_id).await.map(Json)
}

async fn get_byok(State(state): State<AppState>, caller: Caller) -> Result<Json<Value>, Response> {
    let org_id = byok_read_gate(&state, &caller).await?;
    byok_metadata(&state, org_id).await.map(Json)
}

async fn delete_byok(
    State(state): State<AppState>,
    caller: Caller,
) -> Result<StatusCode, Response> {
    let org_id = byok_gate(&state, &caller, caps::API_KEY_REVOKE).await?;
    let deleted = state
        .storage
        .analytics_agent()
        .delete_byok(org_id)
        .await
        .map_err(|e| internal("byok_delete", e))?;
    if !deleted {
        return Err(error(
            StatusCode::NOT_FOUND,
            "byok_not_configured",
            "no analytics endpoint is configured",
        ));
    }
    tracing::info!(event = "analytics_agent.byok_deleted", %org_id);
    Ok(StatusCode::NO_CONTENT)
}

/// Deliberately not plan-gated, so a downgraded organization can move back to
/// the managed default. Neither reads nor decrypts the key.
async fn use_managed_default(
    State(state): State<AppState>,
    caller: Caller,
) -> Result<Json<Value>, Response> {
    let ctx = caller.as_ref().ok_or_else(byok_forbidden)?.0;
    require_cap(&state, &caller, caps::ORG_UPDATE).await?;
    require_cap(&state, &caller, caps::API_KEY_REVOKE).await?;
    let updated = state
        .storage
        .analytics_agent()
        .use_managed_default(ctx.org_id)
        .await
        .map_err(|e| internal("byok_switch", e))?;
    if !updated {
        return Err(error(
            StatusCode::NOT_FOUND,
            "byok_not_configured",
            "no analytics endpoint is configured",
        ));
    }
    tracing::info!(event = "analytics_agent.byok_switched_to_default", org_id = %ctx.org_id);
    Ok(Json(json!({"use_managed_default": true})))
}
