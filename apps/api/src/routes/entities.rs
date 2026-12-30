//! Entity registry API — Story 43.1 / 43.3 / 43.4.
//!
//! `GET /v1/entities/:domain` — internal lookup by normalized domain.
//! Returns the full entity record (display_name, role, claim_status, etc.)
//! or 404 if the domain is not registered.
//!
//! `POST /v1/entities` — register a new entity (upsert-on-conflict).
//! Returns 200 + existing record when the domain is already registered,
//! with `inserted: false` in the body (Story 43.3 AC-1 collision detection).
//!
//! `GET /v1/benchmark/leaderboard` — public leaderboard surface (Story 43.4).
//! Returns domains ranked by citation frequency, enriched with entity
//! registry state (display_name + claim_status).
//!
//! `GET /v1/benchmark/profile/:domain` — brand/source profile page backend
//! (Story 43.4 AC-4). Returns full entity profile with rank history,
//! contributor count, role, and owner-managed blurb.

use anseo_storage::repositories::entities::{
    display_name_similarity, EntityRecord, AUTO_MERGE_THRESHOLD, REVIEW_QUEUE_THRESHOLD,
};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use sqlx::Row as _;

use crate::AppState;

pub fn v1_router() -> Router<AppState> {
    Router::new()
        .route("/entities/:domain", get(get_entity))
        .route("/entities", post(create_entity))
        .route("/benchmark/leaderboard", get(get_leaderboard))
        .route("/benchmark/profile/:domain", get(get_brand_profile))
}

// ─────────────────────────────────────────────────────────────────────────────
// GET /v1/entities/:domain
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Serialize)]
pub struct EntityView {
    pub domain: String,
    pub display_name: String,
    pub role: String,
    pub claim_status: String,
    pub verified_at: Option<chrono::DateTime<chrono::Utc>>,
    pub verification_method: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

impl From<EntityRecord> for EntityView {
    fn from(r: EntityRecord) -> Self {
        Self {
            domain: r.domain,
            display_name: r.display_name,
            role: r.role,
            claim_status: r.claim_status,
            verified_at: r.verified_at,
            verification_method: r.verification_method,
            created_at: r.created_at,
            updated_at: r.updated_at,
        }
    }
}

async fn get_entity(
    Path(raw_domain): Path<String>,
    State(state): State<AppState>,
) -> Result<Json<EntityView>, (StatusCode, Json<serde_json::Value>)> {
    let domain = anseo_storage::repositories::entities::EntityRepo::normalize_domain(&raw_domain);
    match state.storage.entities().get(&domain).await {
        Ok(Some(record)) => Ok(Json(EntityView::from(record))),
        Ok(None) => Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "error": "entity_not_found",
                "domain": domain,
            })),
        )),
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": "storage_error", "message": e.to_string() })),
        )),
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// POST /v1/entities
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct CreateEntityRequest {
    pub domain: String,
    pub display_name: String,
    #[serde(default = "default_role")]
    pub role: String,
}

fn default_role() -> String {
    "source".to_string()
}

#[derive(Debug, Serialize)]
pub struct CreateEntityResponse {
    pub entity: EntityView,
    /// `true` when the entity was freshly created; `false` when the domain was
    /// already registered (collision — caller should inspect `merge_suggestion`).
    pub inserted: bool,
    /// Present when `inserted = false` and the existing display_name differs
    /// from the requested one. Callers should surface this to operators.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merge_suggestion: Option<MergeSuggestion>,
}

#[derive(Debug, Serialize)]
pub struct MergeSuggestion {
    pub existing_name: String,
    pub requested_name: String,
    pub similarity_score: u8,
    /// If the score is in the review-queue band, an entry has been created.
    pub queued_for_review: bool,
}

async fn create_entity(
    State(state): State<AppState>,
    Json(body): Json<CreateEntityRequest>,
) -> Result<(StatusCode, Json<CreateEntityResponse>), (StatusCode, Json<serde_json::Value>)> {
    let domain = anseo_storage::repositories::entities::EntityRepo::normalize_domain(&body.domain);
    let display_name = body.display_name.trim().to_string();
    let role = body.role.trim().to_string();

    if display_name.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "empty_display_name" })),
        ));
    }

    let repo = state.storage.entities();

    let (record, was_inserted) = repo
        .upsert(&domain, &display_name, &role)
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": "storage_error", "message": e.to_string() })),
            )
        })?;

    let merge_suggestion = if !was_inserted && record.display_name != display_name {
        let score = display_name_similarity(&record.display_name, &display_name);
        let queued_for_review = (REVIEW_QUEUE_THRESHOLD..AUTO_MERGE_THRESHOLD).contains(&score);

        if queued_for_review {
            // Enqueue for human review (Story 43.3 AC-2).
            let _ = repo
                .enqueue_dedup_review(
                    &domain,
                    &domain,
                    &display_name,
                    score as i16,
                    "cross_operator_name_mismatch",
                )
                .await;
        }

        Some(MergeSuggestion {
            existing_name: record.display_name.clone(),
            requested_name: display_name,
            similarity_score: score,
            queued_for_review,
        })
    } else {
        None
    };

    let status = if was_inserted {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };

    Ok((
        status,
        Json(CreateEntityResponse {
            entity: EntityView::from(record),
            inserted: was_inserted,
            merge_suggestion,
        }),
    ))
}

// ─────────────────────────────────────────────────────────────────────────────
// GET /v1/benchmark/leaderboard (Story 43.4)
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Serialize)]
pub struct LeaderboardResponse {
    pub items: Vec<LeaderboardEntry>,
    /// Mandatory header copy for the UI (Story 43.4 AC-3).
    pub statement: &'static str,
}

#[derive(Debug, Serialize)]
pub struct LeaderboardEntry {
    pub rank: i64,
    pub domain: String,
    pub display_name: String,
    pub claim_status: String,
    pub role: Option<String>,
    pub citation_count: i64,
    pub verified_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// The project a hosted API key is limited to. A hosted key without a project
/// is refused. Self-host and every other caller get `None`.
fn citation_scope(
    state: &AppState,
    caller: Option<axum::Extension<anseo_core::access::CallerContext>>,
) -> Result<Option<uuid::Uuid>, (StatusCode, Json<serde_json::Value>)> {
    use crate::key_limit::KeyLimit;
    match KeyLimit::of(state, caller.map(|c| c.0)) {
        KeyLimit::Unlimited => Ok(None),
        KeyLimit::Project(project) => Ok(Some(project)),
        KeyLimit::Unbound => Err((
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "error": "project_key_forbidden",
                "message": "this API key is limited to its own project",
                "detail": "this API key is limited to its own project",
            })),
        )),
    }
}

/// The citations of one project, for a hosted API key. The project is bound
/// as the query parameter named by the macro call.
macro_rules! project_citations {
    ($param:literal) => {
        concat!(
            r#"WITH project_citations AS (
             SELECT c.domain, c.frequency, pr.id AS run_id
             FROM citations c
             JOIN prompt_runs pr ON pr.id = c.prompt_run_id
             JOIN prompts p ON p.id = pr.prompt_id
             WHERE p.project_id = "#,
            $param,
            r#" AND c.org_id = pr.org_id AND p.org_id = pr.org_id
             ) "#
        )
    };
}

async fn get_leaderboard(
    State(state): State<AppState>,
    caller: Option<axum::Extension<anseo_core::access::CallerContext>>,
) -> Result<Json<LeaderboardResponse>, (StatusCode, Json<serde_json::Value>)> {
    let scope = citation_scope(&state, caller)?;
    // Aggregate citation counts from the citations table (cross-project).
    // For each domain, look up entity registry enrichment.
    let query = if let Some(project) = scope {
        sqlx::query(concat!(
            project_citations!("$1"),
            r#"
            SELECT
                domain,
                SUM(frequency)::bigint AS citation_count
            FROM project_citations
            GROUP BY domain
            ORDER BY citation_count DESC, domain
            LIMIT 100
            "#
        ))
        .bind(project)
    } else {
        sqlx::query(
            r#"
            SELECT
                domain,
                SUM(frequency)::bigint AS citation_count
            FROM citations
            GROUP BY domain
            ORDER BY citation_count DESC
            LIMIT 100
            "#,
        )
    };
    let rows = query
        .fetch_all(state.storage.tenant_pool())
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": "storage_error", "message": e.to_string() })),
            )
        })?;

    let repo = state.storage.entities();
    let mut items = Vec::with_capacity(rows.len());
    for (i, row) in rows.iter().enumerate() {
        let raw_domain: String = row.get("domain");
        let citation_count: i64 = row.get("citation_count");
        let normalized =
            anseo_storage::repositories::entities::EntityRepo::normalize_domain(&raw_domain);
        let (display_name, claim_status) =
            repo.resolve_display(&normalized).await.map_err(|e| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(serde_json::json!({ "error": "storage_error", "message": e.to_string() })),
                )
            })?;

        // Fetch role + verified_at from entity registry if present.
        let (role, verified_at) = match repo.get(&normalized).await {
            Ok(Some(e)) => (Some(e.role), e.verified_at),
            _ => (None, None),
        };

        items.push(LeaderboardEntry {
            rank: (i as i64) + 1,
            domain: normalized,
            display_name,
            claim_status,
            role,
            citation_count,
            verified_at,
        });
    }

    Ok(Json(LeaderboardResponse {
        items,
        statement: "Rankings are based on measured data. Entities cannot influence their own rank.",
    }))
}

// ─────────────────────────────────────────────────────────────────────────────
// GET /v1/benchmark/profile/:domain (Story 43.4 AC-4)
// ─────────────────────────────────────────────────────────────────────────────

/// Full brand/source profile. Returned for both verified and unclaimed
/// states. When unclaimed, `owner_managed_blurb` is empty and
/// `verification_method` is null.
///
/// Design constraint (Story 43.4 AC-4): "Verified (identity)" and
/// "Ranked (performance)" must be visually distinct in the UI — the
/// `claim_status` field and `current_rank` are kept as separate fields
/// so the frontend cannot accidentally place the ✓ chip adjacent to the
/// rank number.
#[derive(Debug, Serialize)]
pub struct BrandProfileResponse {
    pub domain: String,
    pub display_name: String,
    pub role: Option<String>,
    /// "unclaimed" | "verified" | "pending" | etc.
    pub claim_status: String,
    pub verification_method: Option<String>,
    pub verified_at: Option<chrono::DateTime<chrono::Utc>>,
    /// Current citation rank (null if not in top 100).
    pub current_rank: Option<i64>,
    /// Total citation count across all time.
    pub total_citations: i64,
    /// Number of contributing deployments that have cited this domain.
    pub contributor_count: i64,
    /// Owner-managed blurb; empty string when unclaimed (Story 43.4 AC-4).
    pub owner_managed_blurb: String,
    /// "Rankings are based on measured data. Entities cannot influence their own rank."
    /// Mandatory per AC-4.
    pub statement: &'static str,
    /// Link to methodology page (Story 43.4 AC-4 "methodology link").
    pub methodology_url: &'static str,
}

async fn get_brand_profile(
    Path(raw_domain): Path<String>,
    State(state): State<AppState>,
    caller: Option<axum::Extension<anseo_core::access::CallerContext>>,
) -> Result<Json<BrandProfileResponse>, (StatusCode, Json<serde_json::Value>)> {
    let scope = citation_scope(&state, caller)?;
    let domain = anseo_storage::repositories::entities::EntityRepo::normalize_domain(&raw_domain);

    // Fetch entity record (may not exist for unclaimed domains).
    let entity = state.storage.entities().get(&domain).await.map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": "storage_error", "message": e.to_string() })),
        )
    })?;

    // Citation stats from the citations table.
    let stats_query = if let Some(project) = scope {
        sqlx::query(concat!(
            project_citations!("$2"),
            r#"
            SELECT
                SUM(frequency)::bigint AS total_citations,
                COUNT(DISTINCT run_id)::bigint AS contributor_count
            FROM project_citations
            WHERE domain = $1
            "#
        ))
        .bind(&domain)
        .bind(project)
    } else {
        sqlx::query(
            r#"
            SELECT
                SUM(frequency)::bigint AS total_citations,
                COUNT(DISTINCT pr.id)::bigint AS contributor_count
            FROM citations c
            JOIN prompt_runs pr ON pr.id = c.prompt_run_id
            WHERE c.domain = $1
            "#,
        )
        .bind(&domain)
    };
    let stats_row = stats_query
        .fetch_optional(state.storage.tenant_pool())
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": "storage_error", "message": e.to_string() })),
            )
        })?;

    let total_citations: i64 = stats_row
        .as_ref()
        .and_then(|r| {
            r.try_get::<Option<i64>, _>("total_citations")
                .ok()
                .flatten()
        })
        .unwrap_or(0);
    let contributor_count: i64 = stats_row
        .as_ref()
        .and_then(|r| {
            r.try_get::<Option<i64>, _>("contributor_count")
                .ok()
                .flatten()
        })
        .unwrap_or(0);

    // Compute rank by counting domains with more citations.
    let rank_query = if let Some(project) = scope {
        sqlx::query(concat!(
            project_citations!("$2"),
            r#"
            SELECT COUNT(*)::bigint AS domains_above
            FROM (
                SELECT domain
                FROM project_citations
                GROUP BY domain
                HAVING SUM(frequency) > (
                    SELECT COALESCE(SUM(frequency), 0)
                    FROM project_citations
                    WHERE domain = $1
                )
            ) AS ranked
            "#
        ))
        .bind(&domain)
        .bind(project)
    } else {
        sqlx::query(
            r#"
            SELECT (
                SELECT COUNT(DISTINCT c2.domain)::bigint
                FROM citations c2
                GROUP BY c2.domain
                HAVING SUM(c2.frequency) > (
                    SELECT COALESCE(SUM(c3.frequency), 0)
                    FROM citations c3
                    WHERE c3.domain = $1
                )
            ) AS domains_above
            "#,
        )
        .bind(&domain)
    };
    let rank_row = rank_query
        .fetch_optional(state.storage.tenant_pool())
        .await
        .ok()
        .flatten();

    let current_rank: Option<i64> = if total_citations > 0 {
        rank_row
            .as_ref()
            .and_then(|r| r.try_get::<Option<i64>, _>("domains_above").ok().flatten())
            .map(|above| above + 1)
            .or(Some(1))
    } else {
        None
    };

    let (display_name, claim_status, role, verification_method, verified_at) = match entity {
        Some(e) => (
            e.display_name,
            e.claim_status,
            Some(e.role),
            e.verification_method,
            e.verified_at,
        ),
        None => (domain.clone(), "unclaimed".to_owned(), None, None, None),
    };

    Ok(Json(BrandProfileResponse {
        domain,
        display_name,
        role,
        claim_status,
        verification_method,
        verified_at,
        current_rank,
        total_citations,
        contributor_count,
        owner_managed_blurb: String::new(), // populated when owner claims + edits profile
        statement: "Rankings are based on measured data. Entities cannot influence their own rank.",
        methodology_url: "/methodology",
    }))
}
