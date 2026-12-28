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

use anseo_billing::Plan;
use anseo_core::access::caps;
use anseo_core::Secret;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::middleware::authz::RequiredCapability;
use crate::middleware::org_guc::OrgContext;
use crate::AppState;

const OPENROUTER_MODELS_URL: &str = "https://openrouter.ai/api/v1/models";

/// OpenRouter vendor prefixes that map to OpenGEO's first-class providers — the
/// only ones an operator can also configure standalone with a direct API key.
/// The catalog has 300+ models; narrowing to these keeps the create-schedule
/// dropdown to the vendors that matter for cross-provider consistency.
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

/// Mounts the three BYO key CRUD routes under `/v1/projects/:project_id/providers/byo-key`.
/// All three methods require `ORG_UPDATE` capability (checked by the global `check_authz`
/// middleware) PLUS the plan gate inside each handler (Agency/Enterprise only).
pub fn byo_key_router() -> Router<AppState> {
    Router::new()
        .route(
            "/projects/:project_id/providers/byo-key",
            axum::routing::post(upsert_byo_key)
                .get(list_byo_keys)
                .delete(delete_byo_key),
        )
        .route_layer(Extension(RequiredCapability(caps::ORG_UPDATE)))
}

#[derive(Debug, Deserialize)]
pub struct UpsertBYOKeyRequest {
    pub provider: String,
    pub key: String,
}

#[derive(Debug, Deserialize)]
pub struct DeleteBYOKeyRequest {
    pub provider: String,
}

#[derive(Debug, Serialize)]
pub struct UpsertBYOKeyResponse {
    pub provider: String,
    pub key_hint: String,
    pub created: bool,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct ByoKeyEntry {
    pub provider: String,
    pub key_hint: String,
    pub project_scoped: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct ListByoKeysResponse {
    pub keys: Vec<ByoKeyEntry>,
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

/// Verify that the calling org has an Agency or Enterprise plan.
/// Returns 403 `byok_requires_agency_or_enterprise` for Free/Starter/Pro.
async fn require_byok_plan(
    state: &AppState,
    org_id: Uuid,
) -> Result<(), (StatusCode, Json<serde_json::Value>)> {
    let entitlement = state
        .storage
        .org_entitlements()
        .get(org_id)
        .await
        .map_err(|e| internal_err(e.to_string()))?;

    let plan: Plan = entitlement
        .as_ref()
        .and_then(|e| e.plan.parse().ok())
        .unwrap_or(Plan::Free);

    if !plan.allows_byok() {
        return Err(byok_forbidden());
    }
    Ok(())
}

/// POST /v1/projects/:project_id/providers/byo-key — upsert (create or rotate) a BYO key.
async fn upsert_byo_key(
    Path(project_id): Path<Uuid>,
    State(state): State<AppState>,
    org_context: Option<Extension<OrgContext>>,
    Json(request): Json<UpsertBYOKeyRequest>,
) -> Result<(StatusCode, Json<UpsertBYOKeyResponse>), (StatusCode, Json<serde_json::Value>)> {
    let ctx = org_context.ok_or_else(byok_forbidden)?.0;
    require_byok_plan(&state, ctx.org_id).await?;

    let belongs = state
        .storage
        .org_provider_keys()
        .project_belongs_to_org(project_id, ctx.org_id)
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

    let secret = Secret::new(request.key);
    let (row, created) = state
        .storage
        .org_provider_keys()
        .upsert(ctx.org_id, Some(project_id), &request.provider, &secret)
        .await
        .map_err(|e| {
            use anseo_storage::repositories::org_provider_keys::OrgProviderKeyError;
            match &e {
                OrgProviderKeyError::InvalidProvider(_) | OrgProviderKeyError::InvalidKeyFormat => {
                    (
                        StatusCode::UNPROCESSABLE_ENTITY,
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
            provider: row.provider,
            key_hint: row.key_hint,
            created,
            updated_at: row.updated_at,
        }),
    ))
}

/// GET /v1/projects/:project_id/providers/byo-key — list key metadata (no plaintext).
async fn list_byo_keys(
    Path(project_id): Path<Uuid>,
    State(state): State<AppState>,
    org_context: Option<Extension<OrgContext>>,
) -> Result<Json<ListByoKeysResponse>, (StatusCode, Json<serde_json::Value>)> {
    let ctx = org_context.ok_or_else(byok_forbidden)?.0;
    require_byok_plan(&state, ctx.org_id).await?;

    let belongs = state
        .storage
        .org_provider_keys()
        .project_belongs_to_org(project_id, ctx.org_id)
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

    let rows = state
        .storage
        .org_provider_keys()
        .list_for_project(ctx.org_id, project_id)
        .await
        .map_err(|e| internal_err(e.to_string()))?;

    let keys = rows
        .into_iter()
        .map(|r| ByoKeyEntry {
            provider: r.provider,
            key_hint: r.key_hint,
            project_scoped: r.project_id.is_some(),
            created_at: r.created_at,
            updated_at: r.updated_at,
        })
        .collect();

    Ok(Json(ListByoKeysResponse { keys }))
}

/// DELETE /v1/projects/:project_id/providers/byo-key — hard-delete a key.
async fn delete_byo_key(
    Path(project_id): Path<Uuid>,
    State(state): State<AppState>,
    org_context: Option<Extension<OrgContext>>,
    Json(request): Json<DeleteBYOKeyRequest>,
) -> Result<StatusCode, (StatusCode, Json<serde_json::Value>)> {
    let ctx = org_context.ok_or_else(byok_forbidden)?.0;
    require_byok_plan(&state, ctx.org_id).await?;

    let belongs = state
        .storage
        .org_provider_keys()
        .project_belongs_to_org(project_id, ctx.org_id)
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

    let deleted = state
        .storage
        .org_provider_keys()
        .delete(ctx.org_id, Some(project_id), &request.provider)
        .await
        .map_err(|e| {
            use anseo_storage::repositories::org_provider_keys::OrgProviderKeyError;
            match &e {
                OrgProviderKeyError::InvalidProvider(_) => (
                    StatusCode::UNPROCESSABLE_ENTITY,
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
