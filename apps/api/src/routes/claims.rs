//! Story 34.2 / 34.4 — brand-accuracy verdict API (OSS surface).
//!
//! `GET  /v1/brands/:brand_id/accuracy`
//!     List the stored accuracy verdicts for a brand (project), newest first
//!     (at most [`MAX_VERDICTS`]). Available on every plan: it only reads rows
//!     that already exist in `accuracy_verdicts`; it never triggers an
//!     evaluation. An empty `items` array is a valid answer (nothing has been
//!     evaluated yet, which is always the case on a build without the premium
//!     evaluator). Gated by `require_api_key`; the path brand MUST be the
//!     brand the key is scoped to (403 otherwise).
//!
//! `POST /v1/brands/:brand_id/accuracy/evaluate`
//!     Entitlement gate (Story 34.4). The OSS build ships no evaluator, so the
//!     request is answered with **HTTP 402 Payment Required** and an
//!     `upgrade_required` body rather than a 404, giving clients an explicit
//!     upgrade prompt. Claim *storage* stays available on every plan and lives
//!     in the storage layer, not in this module. When a premium evaluator is
//!     wired in, it replaces [`evaluate_gate`]; see
//!     `anseo_core::hallucination::HallucinationEvaluator`.
//!
//! `GET  /v1/operator/brands/:brand_id/accuracy`
//!     The same list for the admin console. The admin BFF only holds the global
//!     operator credential (`ANSEO_OPERATOR_API_KEY`), which the tenant
//!     `require_api_key` gate does not accept, so the list is also mounted on
//!     the operator surface (`require_operator_key`). Read-only.
//!
//! Row-level security: `accuracy_verdicts` has `FORCE ROW LEVEL SECURITY`
//! keyed on the `app.org` GUC. Both list handlers resolve the brand org
//! (`projects.org_id`; unknown brand -> 404) and read inside a transaction that
//! sets `app.org` transaction-locally ([`read_verdicts_in_org`]), so the read is
//! org-confined for any RLS-subject role. See `tests/accuracy_rls.rs`.
//!
//! Route paths are **relative to `/v1`**: `lib.rs` nests every router under
//! `/v1`. Registering an absolute `/v1/...` path here double-mounts the route
//! at `/v1/v1/...` (the Story 34.4 regression fixed alongside this module).
//!
//! All queries use runtime `sqlx::query*` (no compile-time macros), so this file
//! needs no `.sqlx` offline-cache entry.

use anseo_core::ProjectId;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::Serialize;
use uuid::Uuid;

use crate::middleware::auth::AuthenticatedProject;
use crate::routes::operator_plane1::org_ids;
use crate::AppState;

/// Upper bound on the number of verdicts returned by one list call.
pub const MAX_VERDICTS: i64 = 500;

type ApiError = (StatusCode, Json<serde_json::Value>);

/// Tenant-gated routes (`require_api_key`), nested under `/v1` by `lib.rs`.
pub fn v1_router() -> Router<AppState> {
    Router::new()
        .route("/brands/:brand_id/accuracy", get(list_verdicts))
        .route("/brands/:brand_id/accuracy/evaluate", post(evaluate_gate))
}

/// Operator-gated routes (`require_operator_key`), nested under `/v1` by
/// `lib.rs`. Read-only.
pub fn operator_router() -> Router<AppState> {
    Router::new().route(
        "/operator/brands/:brand_id/accuracy",
        get(operator_list_verdicts),
    )
}

// ─────────────────────────────────────────────────────────────────────────────
// Response types (wire contract — mirrored in `crates/wire-schema/openapi.json`
// as `AccuracyVerdict` / `AccuracyVerdictList`; `tests/accuracy_contract.rs`
// fails CI if the two drift apart).
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VerdictItem {
    pub id: Uuid,
    pub entity: String,
    pub status: String,
    pub rationale: String,
    pub matched_fact: Option<String>,
    pub provider: Option<String>,
    pub severity: String,
    pub evaluated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VerdictsResponse {
    pub items: Vec<VerdictItem>,
}

// Row type alias for `sqlx::query_as` — avoids the type_complexity clippy lint.
type VerdictRow = (
    Uuid,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    String,
    DateTime<Utc>,
);

impl From<VerdictRow> for VerdictItem {
    fn from(
        (id, entity, status, rationale, matched_fact, provider, severity, evaluated_at): VerdictRow,
    ) -> Self {
        Self {
            id,
            entity,
            status,
            rationale,
            matched_fact,
            provider,
            severity,
            evaluated_at,
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Handlers
// ─────────────────────────────────────────────────────────────────────────────

/// `GET /v1/brands/:brand_id/accuracy`
async fn list_verdicts(
    Path(brand_id): Path<Uuid>,
    Extension(AuthenticatedProject(authenticated)): Extension<AuthenticatedProject>,
    State(state): State<AppState>,
) -> Result<Json<VerdictsResponse>, ApiError> {
    // Cross-project guard (same contract as `events_stream`): the path brand
    // must equal the key's authenticated scope. Without it any valid key could
    // read another project's verdicts by guessing its id.
    if project_uuid(authenticated) != brand_id {
        return Err((
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "error": "forbidden",
                "message": "the API key is not scoped to this brand",
            })),
        ));
    }
    // The key's project *is* the brand, so its org is the tenant scope.
    list_for_brand(&state, brand_id).await.map(Json)
}

/// `GET /v1/operator/brands/:brand_id/accuracy` — operator-key variant. The
/// operator credential is global, so the RLS scope is the brand's own org.
async fn operator_list_verdicts(
    Path(brand_id): Path<Uuid>,
    State(state): State<AppState>,
) -> Result<Json<VerdictsResponse>, ApiError> {
    list_for_brand(&state, brand_id).await.map(Json)
}

/// `POST /v1/brands/:brand_id/accuracy/evaluate`
///
/// Returns 402 for every caller on the OSS build (no evaluator is linked).
async fn evaluate_gate(Path(brand_id): Path<Uuid>) -> (StatusCode, Json<serde_json::Value>) {
    tracing::debug!(
        event = "accuracy.evaluate_entitlement_check",
        brand_id = %brand_id,
        "OSS build — brand-accuracy evaluation requires a Pro or Enterprise plan"
    );
    (
        StatusCode::PAYMENT_REQUIRED,
        Json(serde_json::json!({
            "error": "upgrade_required",
            "feature": "hallucination_evaluation",
            "message": "Brand-accuracy evaluation requires a Pro or Enterprise plan. \
                        Claim storage and verdict listing are available on all plans.",
        })),
    )
}

// ─────────────────────────────────────────────────────────────────────────────
// Internals
// ─────────────────────────────────────────────────────────────────────────────

fn project_uuid(project_id: ProjectId) -> Uuid {
    Uuid::from_bytes(project_id.into_ulid().to_bytes())
}

fn storage_error(brand_id: Uuid, e: &sqlx::Error) -> ApiError {
    // The driver error can carry SQL / schema detail: log it, never return it.
    tracing::error!(event = "accuracy.list_error", error = %e, brand_id = %brand_id);
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({
            "error": "storage_error",
            "message": "failed to read accuracy verdicts",
        })),
    )
}

/// The organization owning a brand. `projects` is under forced row security, so
/// each organization is asked in turn (Story 66.1).
async fn find_brand_org(state: &AppState, brand_id: Uuid) -> Result<Option<Uuid>, sqlx::Error> {
    for org_id in org_ids(&state.storage).await? {
        let query = sqlx::query_scalar("SELECT org_id FROM projects WHERE id = $1 AND org_id = $2")
            .bind(brand_id)
            .bind(org_id)
            .fetch_optional(state.storage.tenant_pool());
        if let Some(found) = anseo_storage::tenant::with_org(org_id, query).await? {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

/// Resolve the brand's org, then read its verdicts under that org's RLS scope.
async fn list_for_brand(state: &AppState, brand_id: Uuid) -> Result<VerdictsResponse, ApiError> {
    let pool = state.storage.pool();
    let org_id = find_brand_org(state, brand_id)
        .await
        .map_err(|e| storage_error(brand_id, &e))?;
    let Some(org_id) = org_id else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "error": "brand_not_found",
                "message": "no brand with this id",
            })),
        ));
    };
    let items = read_verdicts_in_org(pool, org_id, brand_id)
        .await
        .map_err(|e| storage_error(brand_id, &e))?;
    Ok(VerdictsResponse { items })
}

/// Read a brand's verdicts (newest first, at most [`MAX_VERDICTS`]) inside a
/// transaction whose `app.org` GUC is set **transaction-locally** to `org_id`.
///
/// `accuracy_verdicts` has `FORCE ROW LEVEL SECURITY` with
/// `USING (org_id = current_setting('app.org', true)::uuid)`: for any role that
/// is subject to RLS (not superuser, no `BYPASSRLS`) an unset GUC yields zero
/// rows, and a set GUC confines the read to that org even if `brand_id`
/// belonged to another one. `set_config(..., true)` is the `SET LOCAL`
/// equivalent (same pattern as `org_branding` / `org_entitlements`), so the
/// GUC resets at COMMIT/ROLLBACK and never leaks to the next pool checkout.
///
/// Public so the RLS integration test exercises this exact query path as an
/// unprivileged role.
pub async fn read_verdicts_in_org(
    pool: &sqlx::PgPool,
    org_id: Uuid,
    brand_id: Uuid,
) -> Result<Vec<VerdictItem>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT set_config('app.org', $1, true)")
        .bind(org_id.to_string())
        .execute(&mut *tx)
        .await?;
    let rows: Vec<VerdictRow> = sqlx::query_as(
        r#"
        SELECT id, entity, status, rationale, matched_fact, provider, severity, evaluated_at
          FROM accuracy_verdicts
         WHERE project_id = $1
         ORDER BY evaluated_at DESC, id DESC
         LIMIT $2
        "#,
    )
    .bind(brand_id)
    .bind(MAX_VERDICTS)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows.into_iter().map(VerdictItem::from).collect())
}
