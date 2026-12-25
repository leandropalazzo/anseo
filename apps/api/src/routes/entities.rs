//! Entity registry API — Story 43.1 / 43.3 / 43.4 / 59.5.
//!
//! `GET /v1/entities/:domain` — internal lookup by normalized domain.
//! Returns the full entity record (display_name, role, claim_status, etc.)
//! or 404 if the domain is not registered.
//!
//! `POST /v1/entities` — register a new entity (upsert-on-conflict).
//! Returns 200 + existing record when the domain is already registered,
//! with `inserted: false` in the body (Story 43.3 AC-1 collision detection).
//!
//! `GET /v1/benchmark/leaderboard` — public leaderboard surface (Story 43.4 / 59.5).
//! Returns domains ranked by citation frequency, enriched with entity
//! registry state (display_name + claim_status). Enforces k≥5 privacy floor:
//! domains with fewer than K_FLOOR distinct contributing projects are suppressed
//! and their counts are never disclosed.
//!
//! `GET /v1/benchmark/profile/:domain` — brand/source profile page backend
//! (Story 43.4 AC-4 / 59.5). Returns full entity profile with rank history,
//! contributor count, role, and owner-managed blurb. Suppresses citation stats
//! when contributor_count < K_FLOOR to protect operator privacy.
//!
//! ## Contributor definition (k≥5 privacy floor)
//!
//! A "contributor" is a **distinct project** (`prompts.project_id`) that has
//! produced at least one citation for the domain via its prompt runs. This
//! matches the density-check methodology and is consistent with how
//! `benchmark_segment_stats.contributor_count` is populated by the worker.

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

/// Privacy floor: suppress any domain whose distinct contributing project count
/// (via `prompts.project_id`) falls below this threshold. Must equal the floor
/// used in `benchmark_segment_stats.contributor_count`.
const K_FLOOR: i64 = 5;

/// Authenticated entity-registry routes (require API key + project header).
/// `POST /entities` and `GET /entities/:domain` are write/read operations on
/// the registry and must stay authenticated per AC-2 of Story 59.5.
pub fn v1_router() -> Router<AppState> {
    Router::new()
        .route("/entities/:domain", get(get_entity))
        .route("/entities", post(create_entity))
}

/// Public (unauthenticated) benchmark read routes (Story 59.5 AC-1).
/// These are merged into `v1_public_surface` in `lib.rs` so they are
/// accessible without an API key. The k≥5 privacy floor is enforced here.
pub fn public_benchmark_router() -> Router<AppState> {
    Router::new()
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
    /// Count of domains suppressed by the k≥5 privacy floor. These domains
    /// exist in the citations table but have fewer than K_FLOOR distinct
    /// contributing projects, so they are excluded from `items` and their
    /// citation counts are not disclosed.
    pub floor_suppressed_count: i64,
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

async fn get_leaderboard(
    State(state): State<AppState>,
) -> Result<Json<LeaderboardResponse>, (StatusCode, Json<serde_json::Value>)> {
    // Aggregate citation counts and distinct contributing project counts from
    // the citations table (cross-project). A "contributor" is a distinct
    // project (prompt_runs.project_id) that produced at least one citation.
    let rows = sqlx::query(
        r#"
        SELECT
            c.domain,
            SUM(c.frequency)::bigint AS citation_count,
            COUNT(DISTINCT p.project_id)::bigint AS contributor_count
        FROM citations c
        JOIN prompt_runs pr ON pr.id = c.prompt_run_id
        JOIN prompts p ON p.id = pr.prompt_id
        GROUP BY c.domain
        ORDER BY citation_count DESC
        "#,
    )
    .fetch_all(state.storage.pool())
    .await
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": "storage_error", "message": e.to_string() })),
        )
    })?;

    let repo = state.storage.entities();
    let mut items: Vec<LeaderboardEntry> = Vec::new();
    let mut floor_suppressed_count: i64 = 0;

    for row in &rows {
        let raw_domain: String = row.get("domain");
        let citation_count: i64 = row.get("citation_count");
        let contributor_count: i64 = row.get("contributor_count");

        // k≥5 privacy floor: suppress any domain whose distinct contributing
        // project count is below the threshold. Never return their citation
        // counts or identity in the public response.
        if contributor_count < K_FLOOR {
            floor_suppressed_count += 1;
            continue;
        }

        if items.len() >= 100 {
            continue; // top-100 cap for shown domains
        }

        let normalized =
            anseo_storage::repositories::entities::EntityRepo::normalize_domain(&raw_domain);
        let (display_name, claim_status) =
            repo.resolve_display(&normalized).await.map_err(|e| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(serde_json::json!({ "error": "storage_error", "message": e.to_string() })),
                )
            })?;

        let (role, verified_at) = match repo.get(&normalized).await {
            Ok(Some(e)) => (Some(e.role), e.verified_at),
            _ => (None, None),
        };

        items.push(LeaderboardEntry {
            rank: items.len() as i64 + 1,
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
        floor_suppressed_count,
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
///
/// Privacy floor (Story 59.5 AC-3): when `suppressed = true`, `total_citations`
/// and `contributor_count` are null — no below-floor count (1, 2, 3, or 4)
/// is ever disclosed to callers.
#[derive(Debug, Serialize)]
pub struct BrandProfileResponse {
    pub domain: String,
    pub display_name: String,
    pub role: Option<String>,
    /// "unclaimed" | "verified" | "pending" | etc.
    pub claim_status: String,
    pub verification_method: Option<String>,
    pub verified_at: Option<chrono::DateTime<chrono::Utc>>,
    /// Current citation rank (null if not in top 100 or suppressed).
    pub current_rank: Option<i64>,
    /// Total citation count across all time. Null when suppressed by the
    /// k≥5 privacy floor.
    pub total_citations: Option<i64>,
    /// Number of distinct contributing projects that have cited this domain.
    /// Null when suppressed by the k≥5 privacy floor.
    pub contributor_count: Option<i64>,
    /// Owner-managed blurb; empty string when unclaimed (Story 43.4 AC-4).
    pub owner_managed_blurb: String,
    /// "Rankings are based on measured data. Entities cannot influence their own rank."
    /// Mandatory per AC-4.
    pub statement: &'static str,
    /// Link to methodology page (Story 43.4 AC-4 "methodology link").
    pub methodology_url: &'static str,
    /// True when the k≥5 privacy floor suppresses citation stats for this
    /// domain. When true, `total_citations` and `contributor_count` are null
    /// and no below-floor count is disclosed.
    pub suppressed: bool,
}

async fn get_brand_profile(
    Path(raw_domain): Path<String>,
    State(state): State<AppState>,
) -> Result<Json<BrandProfileResponse>, (StatusCode, Json<serde_json::Value>)> {
    let domain = anseo_storage::repositories::entities::EntityRepo::normalize_domain(&raw_domain);

    // Fetch entity record (may not exist for unclaimed domains).
    let entity = state.storage.entities().get(&domain).await.map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": "storage_error", "message": e.to_string() })),
        )
    })?;

    // Citation stats: total citations and distinct contributing project count.
    // A "contributor" is a distinct project (prompt_runs.project_id) that has
    // produced at least one citation for this domain.
    let stats_row = sqlx::query(
        r#"
        SELECT
            SUM(c.frequency)::bigint AS total_citations,
            COUNT(DISTINCT p.project_id)::bigint AS contributor_count
        FROM citations c
        JOIN prompt_runs pr ON pr.id = c.prompt_run_id
        JOIN prompts p ON p.id = pr.prompt_id
        WHERE c.domain = $1
        "#,
    )
    .bind(&domain)
    .fetch_optional(state.storage.pool())
    .await
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": "storage_error", "message": e.to_string() })),
        )
    })?;

    let total_citations_raw: i64 = stats_row
        .as_ref()
        .and_then(|r| {
            r.try_get::<Option<i64>, _>("total_citations")
                .ok()
                .flatten()
        })
        .unwrap_or(0);
    let contributor_count_raw: i64 = stats_row
        .as_ref()
        .and_then(|r| {
            r.try_get::<Option<i64>, _>("contributor_count")
                .ok()
                .flatten()
        })
        .unwrap_or(0);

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

    // k≥5 privacy floor: when the distinct contributing project count is below
    // K_FLOOR, return a suppressed payload. No citation count or contributor
    // count is disclosed — not even as a small number like 1, 2, 3, or 4.
    if contributor_count_raw < K_FLOOR {
        return Ok(Json(BrandProfileResponse {
            domain,
            display_name,
            role,
            claim_status,
            verification_method,
            verified_at,
            current_rank: None,
            total_citations: None,
            contributor_count: None,
            owner_managed_blurb: String::new(),
            statement:
                "Rankings are based on measured data. Entities cannot influence their own rank.",
            methodology_url: "/methodology",
            suppressed: true,
        }));
    }

    // Contributor count >= K_FLOOR: count k-eligible domains (>= K_FLOOR distinct
    // contributing projects) that have MORE total citations than this domain.
    // rank = domains_above + 1.  A single COUNT(*) aggregate always returns
    // exactly one row, avoiding the multi-row cardinality issue of the previous
    // scalar subquery.  Binding K_FLOOR also excludes suppressed domains from the
    // rank computation so below-floor domains don't inflate anyone's rank.
    let domains_above: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*)::bigint
        FROM (
            SELECT c2.domain
            FROM citations c2
            JOIN prompt_runs pr2 ON pr2.id = c2.prompt_run_id
            JOIN prompts p2 ON p2.id = pr2.prompt_id
            GROUP BY c2.domain
            HAVING COUNT(DISTINCT p2.project_id) >= $1
               AND SUM(c2.frequency)::bigint > $2
        ) ranked_above
        "#,
    )
    .bind(K_FLOOR)
    .bind(total_citations_raw)
    .fetch_one(state.storage.pool())
    .await
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": "storage_error", "message": e.to_string() })),
        )
    })?;

    let current_rank: Option<i64> = if total_citations_raw > 0 {
        Some(domains_above + 1)
    } else {
        None
    };

    Ok(Json(BrandProfileResponse {
        domain,
        display_name,
        role,
        claim_status,
        verification_method,
        verified_at,
        current_rank,
        total_citations: Some(total_citations_raw),
        contributor_count: Some(contributor_count_raw),
        owner_managed_blurb: String::new(), // populated when owner claims + edits profile
        statement: "Rankings are based on measured data. Entities cannot influence their own rank.",
        methodology_url: "/methodology",
        suppressed: false,
    }))
}
