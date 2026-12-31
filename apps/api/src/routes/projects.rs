//! `/v1/projects` — operator-scoped project registry (Story 36.3, ADR-004).
//!
//! Single-operator multi-project: these endpoints manage the *set* of projects
//! a deployment hosts. They are **project-agnostic** — unlike the rest of
//! `/v1/*`, they are NOT gated by the `X-Anseo-Project` header (you can't
//! select a project before you've listed/created one). They remain behind the
//! `require_api_key` auth gate. There is no org/tenant scoping (single
//! operator).
//!
//! - `GET /v1/projects` — list active (non-archived) projects.
//! - `POST /v1/projects` — create from a brand; returns the derived `project_id`.
//! - `GET /v1/projects/{id}` — fetch one project by id.
//! - `POST /v1/projects/{id}/archive` — soft-delete (idempotent).
//!
//! Backed by the Story 36.1 storage methods on `ProjectRepo`.

use std::str::FromStr;

use anseo_billing::plan_limits;
use anseo_core::access::CallerContext;
use anseo_core::{BrandConfig, ProjectId};
use anseo_storage::models::ProjectRow;
use anseo_storage::tenant::current_org;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde::{Deserialize, Serialize};

use crate::key_limit::KeyLimit;
use crate::middleware::authz::CallerRoleSlug;
use crate::middleware::workos_auth::needs_brand_grant;
use crate::routes::prompt_bulk::current_plan;
use crate::AppState;

pub fn v1_router() -> Router<AppState> {
    Router::new()
        .route("/projects", get(list_projects).post(create_project))
        .route("/projects/:id", get(get_project))
        .route("/projects/:id/archive", post(archive_project))
}

/// Wire view of a single project row.
#[derive(Debug, Serialize)]
pub struct ProjectView {
    pub project_id: String,
    pub name: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

impl From<ProjectRow> for ProjectView {
    fn from(row: ProjectRow) -> Self {
        Self {
            project_id: row.id.to_string(),
            name: row.name,
            created_at: row.created_at,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct ProjectListResponse {
    pub projects: Vec<ProjectView>,
}

/// Create a project from a brand. `project_id` is derived from `name` (the same
/// identity the YAML boot path uses), so the operator does not supply it.
#[derive(Debug, Deserialize)]
pub struct CreateProjectRequest {
    pub name: String,
    #[serde(default)]
    pub variants: Vec<String>,
    #[serde(default)]
    pub site_url: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct CreateProjectResponse {
    pub project_id: String,
    pub name: String,
}

fn err(code: StatusCode, error: &str, message: String) -> (StatusCode, Json<serde_json::Value>) {
    (
        code,
        Json(serde_json::json!({ "error": error, "message": message })),
    )
}

/// Parse a path id into a `ProjectId`, mapping a malformed id to 404 (an
/// undecodable id can never name an existing project).
fn parse_id(raw: &str) -> Result<ProjectId, (StatusCode, Json<serde_json::Value>)> {
    ProjectId::from_str(raw).map_err(|_| {
        err(
            StatusCode::NOT_FOUND,
            "project_not_found",
            format!("`{raw}` is not a valid project id"),
        )
    })
}

/// The rows a hosted caller may list (Story 70.3): an API key sees its own
/// project; a user sees the organization's, and `operator` and `viewer` only
/// the brands granted to them. Self-host has no caller and lists everything.
async fn visible_rows(
    state: &AppState,
    caller: Option<(CallerContext, String)>,
    mut rows: Vec<ProjectRow>,
) -> Result<Vec<ProjectRow>, anseo_storage::Error> {
    match KeyLimit::of(state, caller.as_ref().map(|(ctx, _)| *ctx)) {
        KeyLimit::Unlimited => {}
        KeyLimit::Project(key_project) => {
            rows.retain(|row| uuid::Uuid::from_bytes(row.id.0.to_bytes()) == key_project);
            return Ok(rows);
        }
        KeyLimit::Unbound => return Ok(Vec::new()),
    }
    let Some((ctx, role)) = caller else {
        return Ok(rows);
    };
    let identity = state.storage.identity();
    let mut visible = Vec::with_capacity(rows.len());
    for row in rows {
        if !identity.project_in_org(ctx.org_id, row.id).await? {
            continue;
        }
        if let Some(operator_id) = ctx.operator_id.filter(|_| needs_brand_grant(&role)) {
            if !identity
                .has_brand_grant(ctx.org_id, operator_id, row.id)
                .await?
            {
                continue;
            }
        }
        visible.push(row);
    }
    Ok(visible)
}

async fn list_projects(
    State(state): State<AppState>,
    caller: Option<Extension<CallerContext>>,
    role: Option<Extension<CallerRoleSlug>>,
) -> Result<Json<ProjectListResponse>, (StatusCode, Json<serde_json::Value>)> {
    let storage_error = |e: anseo_storage::Error| {
        err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            e.to_string(),
        )
    };
    let rows = state
        .storage
        .projects()
        .list_projects()
        .await
        .map_err(storage_error)?;
    let caller = caller
        .zip(role)
        .map(|(Extension(ctx), Extension(role))| (ctx, role.0));
    let rows = visible_rows(&state, caller, rows)
        .await
        .map_err(storage_error)?;
    Ok(Json(ProjectListResponse {
        projects: rows.into_iter().map(ProjectView::from).collect(),
    }))
}

async fn create_project(
    State(state): State<AppState>,
    caller: Option<Extension<CallerContext>>,
    role: Option<Extension<CallerRoleSlug>>,
    Json(req): Json<CreateProjectRequest>,
) -> Result<(StatusCode, Json<CreateProjectResponse>), (StatusCode, Json<serde_json::Value>)> {
    let name = req.name.trim().to_string();
    if name.is_empty() {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "project name must not be empty".to_string(),
        ));
    }

    let brand = BrandConfig {
        name: name.clone(),
        variants: req.variants,
        site_url: req.site_url,
    };
    let id = anseo_core::project_id_for_name(&brand.name);

    // Creating an existing project is a conflict — the id is derived from the
    // name, so two creates with the same name collide deterministically.
    match state.storage.projects().get_project(id).await {
        Ok(Some(_)) => {
            return Err(err(
                StatusCode::CONFLICT,
                "project_exists",
                format!("a project named `{name}` already exists"),
            ));
        }
        Ok(None) => {}
        Err(e) => {
            return Err(err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            ));
        }
    }

    let hosted = state.auth_provider.is_workos();
    let storage_error = |e: anseo_storage::Error| {
        err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            e.to_string(),
        )
    };
    // A creator whose role needs brand grants keeps access to what it made.
    let grantee = match (hosted, caller, role) {
        (true, Some(Extension(ctx)), Some(Extension(CallerRoleSlug(role))))
            if needs_brand_grant(&role) =>
        {
            ctx.operator_id.map(|operator_id| (ctx.org_id, operator_id))
        }
        _ => None,
    };
    // Story 61.1 — hosted organizations are held to their plan's site limit.
    // Self-host is not plan-metered.
    let site_limit = match current_org().or(caller.map(|Extension(ctx)| ctx.org_id)) {
        Some(org_id) if hosted => {
            let plan = current_plan(&state, org_id).await.map_err(storage_error)?;
            plan_limits(plan).max_sites.map(|max| (org_id, max))
        }
        None if hosted => {
            return Err(err(
                StatusCode::SERVICE_UNAVAILABLE,
                "service_unavailable",
                "the organization of this request is unknown".to_string(),
            ));
        }
        _ => None,
    };
    let created = match (site_limit, grantee) {
        (Some((org_id, max_sites)), grantee) => {
            state
                .storage
                .orgs()
                .create_project_within_limit(
                    org_id,
                    max_sites,
                    grantee.map(|(_, operator_id)| operator_id),
                    &brand,
                )
                .await
        }
        (None, Some((org_id, operator_id))) => state
            .storage
            .orgs()
            .create_project_with_grant(org_id, operator_id, &brand)
            .await
            .map(Some),
        (None, None) => state
            .storage
            .projects()
            .create_project(&brand)
            .await
            .map(Some),
    };
    let created = created.map_err(|e| {
        // Another organization's project of the same name is hidden from
        // the lookup above and only shows up as a unique violation.
        if hosted && is_unique_violation(&e) {
            err(
                StatusCode::CONFLICT,
                "project_exists",
                format!("the project name `{name}` is not available"),
            )
        } else {
            storage_error(e)
        }
    })?;
    let Some(id) = created else {
        return Err(err(
            StatusCode::FORBIDDEN,
            "site_limit_reached",
            "the organization's plan allows no more sites".to_string(),
        ));
    };

    Ok((
        StatusCode::CREATED,
        Json(CreateProjectResponse {
            project_id: id.to_string(),
            name,
        }),
    ))
}

pub(crate) fn is_unique_violation(error: &anseo_storage::Error) -> bool {
    matches!(
        error,
        anseo_storage::Error::Sqlx(sqlx::Error::Database(db)) if db.code().as_deref() == Some("23505")
    )
}

async fn get_project(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
) -> Result<Json<ProjectView>, (StatusCode, Json<serde_json::Value>)> {
    let id = parse_id(&raw_id)?;
    match state.storage.projects().get_project(id).await {
        Ok(Some(row)) => Ok(Json(ProjectView::from(row))),
        Ok(None) => Err(err(
            StatusCode::NOT_FOUND,
            "project_not_found",
            format!("no project with id `{raw_id}`"),
        )),
        Err(e) => Err(err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            e.to_string(),
        )),
    }
}

async fn archive_project(
    State(state): State<AppState>,
    Path(raw_id): Path<String>,
) -> Result<StatusCode, (StatusCode, Json<serde_json::Value>)> {
    let id = parse_id(&raw_id)?;
    // 404 on an unknown id so archive is not a silent no-op against a typo.
    // (archive_project itself is idempotent for an already-archived project.)
    match state.storage.projects().get_project(id).await {
        Ok(Some(_)) => {}
        Ok(None) => {
            return Err(err(
                StatusCode::NOT_FOUND,
                "project_not_found",
                format!("no project with id `{raw_id}`"),
            ));
        }
        Err(e) => {
            return Err(err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            ));
        }
    }
    state
        .storage
        .projects()
        .archive_project(id)
        .await
        .map_err(|e| {
            err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                e.to_string(),
            )
        })?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use anseo_core::ProjectId;
    use anseo_storage::models::ProjectRow;

    #[test]
    fn project_view_from_row_maps_fields() {
        let id = ProjectId::new();
        let now = chrono::Utc::now();
        let row = ProjectRow {
            id,
            name: "Acme Corp".to_string(),
            organization_id: None,
            tenant_id: None,
            created_at: now,
        };
        let view = ProjectView::from(row);
        assert_eq!(view.project_id, id.to_string());
        assert_eq!(view.name, "Acme Corp");
        assert_eq!(view.created_at, now);
    }

    #[test]
    fn parse_id_rejects_garbage() {
        let result = parse_id("not-a-valid-id");
        assert!(result.is_err());
        let (code, _) = result.unwrap_err();
        assert_eq!(code, StatusCode::NOT_FOUND);
    }

    #[test]
    fn create_project_request_deserializes_defaults() {
        let json = r#"{"name": "My Brand"}"#;
        let req: CreateProjectRequest = serde_json::from_str(json).unwrap();
        assert_eq!(req.name, "My Brand");
        assert!(req.variants.is_empty());
        assert!(req.site_url.is_none());
    }
}
