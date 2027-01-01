//! `GET /v1/providers/openrouter/models` — the OpenRouter model catalog.
//!
//! Proxies OpenRouter's public `GET https://openrouter.ai/api/v1/models`
//! (no key required for listing) so the create-schedule form can offer a
//! live dropdown of upstream `<vendor>/<model>` ids to pin. Returns a slim
//! `{ models: [{ id, name }] }` sorted by id.
//!
//! Story 60.3 — BYO API key vault CRUD surface:
//!   POST   /v1/projects/:project_id/providers/byo-key  — upsert (create or rotate)
//!   GET    /v1/projects/:project_id/providers/byo-key  — list metadata (no plaintext)
//!   DELETE /v1/projects/:project_id/providers/byo-key  — hard-delete a key
//!
//! Storing or rotating a key needs an Agency or Enterprise plan. Listing and
//! deleting do not, so a downgraded organization can see and remove the keys it
//! stored. The pre-flight hooks that resolve a stored key for a provider call
//! check the plan again and refuse to use it.

use anseo_billing::Plan;
use anseo_core::access::caps;
use anseo_core::Secret;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::middleware::auth::AuthenticatedProject;
use crate::middleware::authz::{enforce_capability, RequiredCapability};
use crate::middleware::org_guc::OrgContext;
use crate::AppState;

const OPENROUTER_MODELS_URL: &str = "https://openrouter.ai/api/v1/models";

/// OpenRouter vendor prefixes that map to Anseo's first-class providers.
const FIRST_CLASS_VENDORS: &[&str] = &[
    "openai/",
    "anthropic/",
    "google/",
    "perplexity/",
    "x-ai/",
    "mistralai/",
];

pub fn v1_router() -> Router<AppState> {
    Router::new().route("/providers/openrouter/models", get(list_openrouter_models))
}

#[derive(Debug, Clone, Serialize)]
pub struct OpenRouterModel {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct OpenRouterModelsResponse {
    pub models: Vec<OpenRouterModel>,
}

#[derive(Debug, Deserialize)]
struct UpstreamModel {
    id: String,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UpstreamResponse {
    data: Vec<UpstreamModel>,
}

// ---------------------------------------------------------------------------
// BYO key vault (Story 60.3)
// ---------------------------------------------------------------------------

/// Mounts the three BYO key CRUD routes with per-verb capabilities.
pub fn byo_key_router() -> Router<AppState> {
    Router::new()
        .route(
            "/projects/:project_id/providers/byo-key",
            axum::routing::post(upsert_byo_key)
                .route_layer(Extension(RequiredCapability(caps::API_KEY_CREATE))),
        )
        .route(
            "/projects/:project_id/providers/byo-key",
            get(list_byo_keys).route_layer(Extension(RequiredCapability(caps::API_KEY_LIST))),
        )
        .route(
            "/projects/:project_id/providers/byo-key",
            axum::routing::delete(delete_byo_key)
                .route_layer(Extension(RequiredCapability(caps::API_KEY_REVOKE))),
        )
}

/// POST body — `api_key` is never logged or printed; uses manual Debug.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpsertBYOKeyRequest {
    pub provider: String,
    pub api_key: String,
    pub scope: Option<String>,
}

impl std::fmt::Debug for UpsertBYOKeyRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UpsertBYOKeyRequest")
            .field("provider", &self.provider)
            .field("api_key", &"[REDACTED]")
            .field("scope", &self.scope)
            .finish()
    }
}

/// Query parameters for DELETE.
#[derive(Debug, Deserialize)]
pub struct DeleteByoKeyParams {
    pub provider: String,
    pub scope: Option<String>,
}

/// Response for POST (201 on create, 200 on rotate).
#[derive(Debug, Serialize)]
pub struct UpsertBYOKeyResponse {
    pub id: Uuid,
    pub provider: String,
    pub project_id: Option<Uuid>,
    pub key_hint: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// One entry in the GET `{"keys":[...]}` list.
#[derive(Debug, Serialize)]
pub struct ByoKeyEntry {
    pub id: Uuid,
    pub provider: String,
    pub project_id: Option<Uuid>,
    pub key_hint: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct ListByoKeysResponse {
    pub keys: Vec<ByoKeyEntry>,
    /// `Some(false)` when the plan does not include own keys: the listed keys
    /// are stored but not used. Left out on Agency and Enterprise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usable_on_plan: Option<bool>,
}

fn byok_forbidden() -> (StatusCode, Json<serde_json::Value>) {
    (
        StatusCode::FORBIDDEN,
        Json(serde_json::json!({
            "error": "byok_requires_agency_or_enterprise",
            "message": "Bring-Your-Own-Key requires an Agency or Enterprise plan",
        })),
    )
}

fn internal_err(msg: String) -> (StatusCode, Json<serde_json::Value>) {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({
            "error": "internal_error",
            "message": msg,
        })),
    )
}

fn authz_err(r: axum::response::Response) -> (StatusCode, Json<serde_json::Value>) {
    let status = r.status();
    (status, Json(serde_json::json!({"error": "auth_forbidden"})))
}

/// Apply due subscription lifecycle helpers (cancellation / renewal) and
/// then read the org's current plan. An org without an entitlement is Free.
async fn current_plan(
    state: &AppState,
    org_id: Uuid,
) -> Result<Plan, (StatusCode, Json<serde_json::Value>)> {
    // Lazily apply due subscription transitions so an expired Agency sub is
    // downgraded before we read the plan (Story 60.2 lifecycle helpers).
    let pool = state.storage.pool();
    if let Ok(mut tx) = state.storage.begin_in_org(org_id).await {
        let billing = anseo_storage::repositories::billing::BillingRepo::new(pool);
        let _ = billing.expire_due_topups_in_tx(&mut tx, org_id).await;
        let _ = billing
            .lazy_apply_monthly_renewal_in_tx(&mut tx, org_id)
            .await;
        let _ = tx.commit().await;
    }

    let entitlement = state
        .storage
        .org_entitlements()
        .get(org_id)
        .await
        .map_err(|e| internal_err(e.to_string()))?;

    Ok(entitlement
        .as_ref()
        .and_then(|e| e.plan.parse().ok())
        .unwrap_or(Plan::Free))
}

/// The org's current plan, or `Err(403)` for Free/Starter/Pro.
pub(crate) async fn require_byok_plan(
    state: &AppState,
    org_id: Uuid,
) -> Result<Plan, (StatusCode, Json<serde_json::Value>)> {
    let plan = current_plan(state, org_id).await?;
    if !plan.allows_byok() {
        return Err(byok_forbidden());
    }
    Ok(plan)
}

/// Resolve `scope` string → `Option<Uuid>` for the project path parameter.
/// Returns `None` for org-wide scope, `Some(project_id)` for project scope.
/// Returns `Err(400)` for unknown scope values.
fn resolve_scope(
    scope: Option<&str>,
    project_id: Uuid,
) -> Result<Option<Uuid>, (StatusCode, Json<serde_json::Value>)> {
    match scope.unwrap_or("project") {
        "project" => Ok(Some(project_id)),
        "organization" => Ok(None),
        other => Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "invalid_scope",
                "message": format!("unknown scope `{other}`; must be `project` or `organization`"),
            })),
        )),
    }
}

/// Verify project belongs to the org via `BillingRepo::verify_project_org`.
/// Returns `Err(404)` for unknown or cross-tenant projects.
async fn verify_project(
    state: &AppState,
    project_id: Uuid,
    org_id: Uuid,
) -> Result<(), (StatusCode, Json<serde_json::Value>)> {
    let belongs = state
        .storage
        .billing()
        .verify_project_org(project_id, org_id)
        .await
        .map_err(|e| internal_err(e.to_string()))?;

    if !belongs {
        return Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "error": "project_not_found",
                "message": "project not found or does not belong to this org",
            })),
        ));
    }
    Ok(())
}

/// POST /v1/projects/:project_id/providers/byo-key — upsert (create or rotate) a BYO key.
async fn upsert_byo_key(
    Path(project_id): Path<Uuid>,
    State(state): State<AppState>,
    org_context: Option<Extension<OrgContext>>,
    authed_project: Option<Extension<AuthenticatedProject>>,
    Json(request): Json<UpsertBYOKeyRequest>,
) -> Result<(StatusCode, Json<UpsertBYOKeyResponse>), (StatusCode, Json<serde_json::Value>)> {
    let ctx = org_context.ok_or_else(byok_forbidden)?.0;

    // 403: project-scoped API key must match the path project_id.
    if let Some(Extension(AuthenticatedProject(authed_pid))) = authed_project {
        let authed_uuid = Uuid::from_bytes(authed_pid.into_ulid().to_bytes());
        if authed_uuid != project_id {
            return Err((
                StatusCode::FORBIDDEN,
                Json(serde_json::json!({
                    "error": "project_key_forbidden",
                    "message": "this API key is scoped to a different project",
                })),
            ));
        }
    }

    // Enforce POST-specific capability.
    enforce_capability(&state, Some(ctx), caps::API_KEY_CREATE)
        .await
        .map_err(authz_err)?;

    require_byok_plan(&state, ctx.org_id).await?;

    // Verify path project_id belongs to this org unconditionally.
    verify_project(&state, project_id, ctx.org_id).await?;

    // Resolve scope → project_id_for_vault.
    let resolved_project_id = resolve_scope(request.scope.as_deref(), project_id)?;

    // When creating an org-wide key, also require ORG_UPDATE.
    if resolved_project_id.is_none() {
        enforce_capability(&state, Some(ctx), caps::ORG_UPDATE)
            .await
            .map_err(authz_err)?;
    }

    // Fail closed if master key is missing or invalid.
    if let Err(e) = anseo_core::vault_cipher::master_key_from_env() {
        tracing::error!(event = "byo_key.master_key_unavailable", error = %e);
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "error": "vault_unavailable",
                "message": "key vault is not configured; set ANSEO_PROVIDER_KEY_MASTER_KEY",
            })),
        ));
    }

    let secret = Secret::new(request.api_key);
    let (row, created) = state
        .storage
        .org_provider_keys()
        .upsert(ctx.org_id, resolved_project_id, &request.provider, &secret)
        .await
        .map_err(|e| {
            use anseo_storage::repositories::org_provider_keys::OrgProviderKeyError;
            match &e {
                OrgProviderKeyError::InvalidProvider(_) | OrgProviderKeyError::InvalidKeyFormat => {
                    (
                        StatusCode::BAD_REQUEST,
                        Json(serde_json::json!({
                            "error": "validation_failed",
                            "message": e.to_string(),
                        })),
                    )
                }
                _ => internal_err(e.to_string()),
            }
        })?;

    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((
        status,
        Json(UpsertBYOKeyResponse {
            id: row.id,
            provider: row.provider,
            project_id: row.project_id,
            key_hint: row.key_hint,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }),
    ))
}

/// GET /v1/projects/:project_id/providers/byo-key — list key metadata (no plaintext).
///
/// Allowed on every plan. `usable_on_plan` is `false` when the plan does not
/// include using the listed keys.
async fn list_byo_keys(
    Path(project_id): Path<Uuid>,
    State(state): State<AppState>,
    org_context: Option<Extension<OrgContext>>,
    authed_project: Option<Extension<AuthenticatedProject>>,
) -> Result<Json<ListByoKeysResponse>, (StatusCode, Json<serde_json::Value>)> {
    let ctx = org_context.ok_or_else(byok_forbidden)?.0;

    // 403: project-scoped API key must match the path project_id.
    if let Some(Extension(AuthenticatedProject(authed_pid))) = authed_project {
        let authed_uuid = Uuid::from_bytes(authed_pid.into_ulid().to_bytes());
        if authed_uuid != project_id {
            return Err((
                StatusCode::FORBIDDEN,
                Json(serde_json::json!({
                    "error": "project_key_forbidden",
                    "message": "this API key is scoped to a different project",
                })),
            ));
        }
    }

    enforce_capability(&state, Some(ctx), caps::API_KEY_LIST)
        .await
        .map_err(authz_err)?;

    verify_project(&state, project_id, ctx.org_id).await?;
    let plan = current_plan(&state, ctx.org_id).await?;

    let rows = state
        .storage
        .org_provider_keys()
        .list_for_project(ctx.org_id, project_id)
        .await
        .map_err(|e| internal_err(e.to_string()))?;

    let keys = rows
        .into_iter()
        .map(|r| ByoKeyEntry {
            id: r.id,
            provider: r.provider,
            project_id: r.project_id,
            key_hint: r.key_hint,
            created_at: r.created_at,
            updated_at: r.updated_at,
        })
        .collect();

    Ok(Json(ListByoKeysResponse {
        keys,
        usable_on_plan: (!plan.allows_byok()).then_some(false),
    }))
}

/// DELETE /v1/projects/:project_id/providers/byo-key — hard-delete a key.
///
/// Allowed on every plan, so a downgraded organization can remove its keys.
async fn delete_byo_key(
    Path(project_id): Path<Uuid>,
    State(state): State<AppState>,
    org_context: Option<Extension<OrgContext>>,
    authed_project: Option<Extension<AuthenticatedProject>>,
    Query(params): Query<DeleteByoKeyParams>,
) -> Result<StatusCode, (StatusCode, Json<serde_json::Value>)> {
    let ctx = org_context.ok_or_else(byok_forbidden)?.0;

    // 403: project-scoped API key must match the path project_id.
    if let Some(Extension(AuthenticatedProject(authed_pid))) = authed_project {
        let authed_uuid = Uuid::from_bytes(authed_pid.into_ulid().to_bytes());
        if authed_uuid != project_id {
            return Err((
                StatusCode::FORBIDDEN,
                Json(serde_json::json!({
                    "error": "project_key_forbidden",
                    "message": "this API key is scoped to a different project",
                })),
            ));
        }
    }

    enforce_capability(&state, Some(ctx), caps::API_KEY_REVOKE)
        .await
        .map_err(authz_err)?;

    // Verify path project_id belongs to this org unconditionally.
    verify_project(&state, project_id, ctx.org_id).await?;

    // Resolve scope.
    let resolved_project_id = resolve_scope(params.scope.as_deref(), project_id)?;

    // When deleting an org-wide key, also require ORG_UPDATE.
    if resolved_project_id.is_none() {
        enforce_capability(&state, Some(ctx), caps::ORG_UPDATE)
            .await
            .map_err(authz_err)?;
    }

    let deleted = state
        .storage
        .org_provider_keys()
        .delete(ctx.org_id, resolved_project_id, &params.provider)
        .await
        .map_err(|e| {
            use anseo_storage::repositories::org_provider_keys::OrgProviderKeyError;
            match &e {
                OrgProviderKeyError::InvalidProvider(_) => (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({
                        "error": "validation_failed",
                        "message": e.to_string(),
                    })),
                ),
                _ => internal_err(e.to_string()),
            }
        })?;

    if deleted {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "error": "key_not_found",
                "message": "no BYO key found for the given provider",
            })),
        ))
    }
}

async fn list_openrouter_models(
) -> Result<Json<OpenRouterModelsResponse>, (StatusCode, Json<serde_json::Value>)> {
    let upstream_err = |msg: &str| {
        (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({
                "error": "openrouter_catalog_unavailable",
                "message": msg,
            })),
        )
    };

    let resp = reqwest::Client::new()
        .get(OPENROUTER_MODELS_URL)
        .send()
        .await
        .map_err(|e| {
            tracing::warn!(error = %e, "OpenRouter models fetch failed");
            upstream_err("could not reach the OpenRouter model catalog")
        })?;

    if !resp.status().is_success() {
        let code = resp.status();
        tracing::warn!(status = %code, "OpenRouter models returned non-2xx");
        return Err(upstream_err(&format!(
            "OpenRouter model catalog returned HTTP {code}"
        )));
    }

    let parsed: UpstreamResponse = resp.json().await.map_err(|e| {
        tracing::warn!(error = %e, "OpenRouter models response did not parse");
        upstream_err("OpenRouter model catalog returned an unexpected shape")
    })?;

    let mut models: Vec<OpenRouterModel> = parsed
        .data
        .into_iter()
        .filter(|m| FIRST_CLASS_VENDORS.iter().any(|v| m.id.starts_with(v)))
        .map(|m| OpenRouterModel {
            name: m.name.unwrap_or_else(|| m.id.clone()),
            id: m.id,
        })
        .collect();
    models.sort_by(|a, b| a.id.cmp(&b.id));

    Ok(Json(OpenRouterModelsResponse { models }))
}
