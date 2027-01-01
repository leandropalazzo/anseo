//! Story 65.3 — operator Run Credit balances, ledger history and manual
//! adjustments.
//!
//! Mounted behind `require_operator_key`; every route also needs the
//! `X-Anseo-Operator-Actor` header. The tenant tables are under forced row
//! security: each organization is read or changed in its own transaction with a
//! transaction-local `app.org`, and its `org_audit_events` row is part of that
//! transaction. A request whose audit row cannot be written fails. A repeated
//! adjustment changes nothing and adds no audit row.
//!
//! Responses give amounts as whole quarter-credits (`*_qcr`, 1 credit = 4 qcr)
//! next to the same amount as an exact decimal string of credits
//! (`*_credits`).

use anseo_billing::{plan_limits, Plan};
use anseo_storage::repositories::credits::{
    AdjustmentOutcome, AdjustmentRequest, CreditBucket, CreditError,
};
use anseo_storage::repositories::operator_credits::{LedgerFilter, LedgerRow, OrgCreditOverview};
use axum::extract::rejection::JsonRejection;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};

use super::operator_http::{
    bad_request, credits, object_body, page, parse_org_id, refuse, require_actor, required_text,
    storage_error, timestamp, ApiError, ListQuery,
};
use crate::middleware::auth::AuthenticatedOperator;
use crate::AppState;

const MAX_REASON_BYTES: usize = 1_000;
const MAX_KEY_BYTES: usize = 200;

pub fn v1_router() -> Router<AppState> {
    Router::new()
        .route("/operator/credits/orgs", get(list_balances))
        .route("/operator/credits/orgs/:org_id/ledger", get(list_ledger))
        .route(
            "/operator/credits/orgs/:org_id/adjustments",
            post(create_adjustment),
        )
}

/// `GET /v1/operator/credits/orgs`
async fn list_balances(
    State(state): State<AppState>,
    Extension(operator): Extension<AuthenticatedOperator>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Json<Value>, ApiError> {
    let actor = require_actor(&operator)?;
    let query = ListQuery::new(pairs, &["cursor", "limit"])?;
    let limit = query.limit()?;
    // Each organization read is audited, so none is read beyond the page: the
    // next page starts after its last row, and may be empty.
    let orgs = state
        .storage
        .operator_credits()
        .list_balances(actor, query.uuid_cursor()?, limit)
        .await
        .map_err(storage_error)?;
    let next_cursor = (orgs.len() as i64 == limit)
        .then(|| orgs.last())
        .flatten()
        .map(|o| super::operator_http::encode_cursor(o.created_at, &o.org_id.to_string()));
    Ok(Json(json!({
        "organizations": orgs.iter().map(overview_json).collect::<Vec<_>>(),
        "next_cursor": next_cursor,
    })))
}

fn overview_json(org: &OrgCreditOverview) -> Value {
    // As in `GET /v1/billing/credits`, no entitlement means the free plan. The
    // allowance comes from the plan table, as does the grant for a paid invoice;
    // `None` is unlimited.
    let plan: Plan = org
        .plan
        .as_deref()
        .and_then(|p| p.parse().ok())
        .unwrap_or(Plan::Free);
    let allowance = plan_limits(plan)
        .monthly_credits_qcr
        .and_then(|qcr| i32::try_from(qcr).ok());
    json!({
        "org_id": org.org_id,
        "slug": org.slug,
        "name": org.name,
        "plan": plan.as_str(),
        "monthly_allowance_qcr": allowance,
        "monthly_allowance_credits": allowance.map(credits),
        "monthly_remaining_qcr": org.monthly_remaining_qcr,
        "monthly_remaining_credits": credits(org.monthly_remaining_qcr),
        "monthly_reset_at": org.monthly_reset_at.map(timestamp),
        "topup_remaining_qcr": org.topup_remaining_qcr,
        "topup_remaining_credits": credits(org.topup_remaining_qcr),
        "topup_buckets": org.topup_buckets.iter().map(|bucket| json!({
            "allocation_id": bucket.allocation_id,
            "sku": bucket.sku,
            "purchased_qcr": bucket.credits_qcr,
            "purchased_credits": credits(bucket.credits_qcr),
            "remaining_qcr": bucket.remaining_qcr,
            "remaining_credits": credits(bucket.remaining_qcr),
            "created_at": timestamp(bucket.created_at),
            "expires_at": timestamp(bucket.expires_at),
        })).collect::<Vec<_>>(),
    })
}

/// `GET /v1/operator/credits/orgs/:org_id/ledger`
async fn list_ledger(
    State(state): State<AppState>,
    Extension(operator): Extension<AuthenticatedOperator>,
    Path(org_id): Path<String>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Json<Value>, ApiError> {
    let actor = require_actor(&operator)?;
    let org_id = parse_org_id(&org_id)?;
    let query = ListQuery::new(
        pairs,
        &["bucket", "reason", "from", "to", "cursor", "limit"],
    )?;
    let limit = query.limit()?;
    let (from, to) = query.range()?;
    let filter = LedgerFilter {
        bucket: query
            .text("bucket")
            .map(parse_bucket)
            .transpose()?
            .map(CreditBucket::as_str),
        reason: query.filter_text("reason")?,
        from,
        to,
    };
    let rows = state
        .storage
        .operator_credits()
        .list_ledger(actor, org_id, &filter, query.uuid_cursor()?, limit + 1)
        .await
        .map_err(storage_error)?
        .ok_or_else(org_not_found)?;
    let (rows, next_cursor) = page(rows, limit, |row| (row.created_at, row.id.to_string()));
    Ok(Json(json!({
        "org_id": org_id,
        "entries": rows.iter().map(ledger_json).collect::<Vec<_>>(),
        "next_cursor": next_cursor,
    })))
}

fn ledger_json(row: &LedgerRow) -> Value {
    json!({
        "id": row.id,
        "delta_qcr": row.delta_qcr,
        "delta_credits": credits(row.delta_qcr),
        "bucket": row.bucket,
        "reason": row.reason,
        "ref_id": row.ref_id,
        "engine_tier": row.engine_tier,
        "topup_allocation_id": row.topup_allocation_id,
        "expires_at": row.expires_at.map(timestamp),
        "created_at": timestamp(row.created_at),
    })
}

/// `POST /v1/operator/credits/orgs/:org_id/adjustments`
async fn create_adjustment(
    State(state): State<AppState>,
    Extension(operator): Extension<AuthenticatedOperator>,
    Path(org_id): Path<String>,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let actor = require_actor(&operator)?;
    let org_id = parse_org_id(&org_id)?;
    let body = object_body(body, &["delta_qcr", "bucket", "reason", "idempotency_key"])?;
    let request = AdjustmentRequest {
        org_id,
        delta_qcr: body
            .get("delta_qcr")
            .and_then(Value::as_i64)
            .and_then(|qcr| i32::try_from(qcr).ok())
            // `i32::MIN` has no positive counterpart, so the amount to remove
            // could not be computed, nor named in a refusal.
            .filter(|qcr| *qcr != 0 && *qcr != i32::MIN)
            .ok_or_else(|| {
                bad_request(
                    "invalid_delta_qcr",
                    "delta_qcr must be a whole, non-zero number of quarter-credits from \
                     -2147483647 to 2147483647",
                )
            })?,
        bucket: parse_bucket(body.get("bucket").and_then(Value::as_str).unwrap_or(""))?,
        reason: required_text(&body, "reason", "invalid_reason", MAX_REASON_BYTES)?,
        idempotency_key: required_text(
            &body,
            "idempotency_key",
            "invalid_idempotency_key",
            MAX_KEY_BYTES,
        )?,
        actor,
    };
    let outcome = state
        .storage
        .credits()
        .adjust_credits_atomic(request)
        .await
        .map_err(adjustment_refused)?;
    let (status, replayed, adjustment) = match outcome {
        AdjustmentOutcome::Applied(a) => (StatusCode::CREATED, false, a),
        AdjustmentOutcome::Replayed(a) => (StatusCode::OK, true, a),
    };
    Ok((
        status,
        Json(json!({
            "replayed": replayed,
            "adjustment": {
                "id": adjustment.ledger_id,
                "org_id": adjustment.org_id,
                "delta_qcr": adjustment.delta_qcr,
                "delta_credits": credits(adjustment.delta_qcr),
                "bucket": adjustment.bucket.as_str(),
                "reason": adjustment.reason,
                "idempotency_key": adjustment.idempotency_key,
                "actor": adjustment.actor,
                "monthly_remaining_qcr": adjustment.monthly_remaining_qcr,
                "monthly_remaining_credits": credits(adjustment.monthly_remaining_qcr),
                "topup_remaining_qcr": adjustment.topup_remaining_qcr,
                "topup_remaining_credits": credits(adjustment.topup_remaining_qcr),
                "created_at": timestamp(adjustment.created_at),
            },
        })),
    ))
}

fn adjustment_refused(error: CreditError) -> ApiError {
    match error {
        CreditError::InsufficientCredits {
            required_qcr,
            available_qcr,
        } => refuse(
            StatusCode::CONFLICT,
            "insufficient_credits",
            format!(
                "the bucket holds {available_qcr} qcr; the adjustment needs {required_qcr} qcr"
            ),
        ),
        CreditError::IdempotencyKeyConflict => refuse(
            StatusCode::CONFLICT,
            "idempotency_key_conflict",
            "this idempotency_key was used for a different adjustment of this organization",
        ),
        CreditError::TopupCreditUnsupported => refuse(
            StatusCode::UNPROCESSABLE_ENTITY,
            "topup_credit_not_supported",
            "top-up credits belong to a purchased pack with an expiry; only a negative delta_qcr \
             is accepted for bucket topup",
        ),
        CreditError::Overflow => refuse(
            StatusCode::UNPROCESSABLE_ENTITY,
            "balance_out_of_range",
            "the resulting monthly balance would be above 2147483647 qcr",
        ),
        CreditError::UnknownOrganization => org_not_found(),
        other => storage_error(other),
    }
}

fn parse_bucket(raw: &str) -> Result<CreditBucket, ApiError> {
    CreditBucket::parse(raw)
        .ok_or_else(|| bad_request("invalid_bucket", "bucket must be monthly or topup"))
}

fn org_not_found() -> ApiError {
    refuse(
        StatusCode::NOT_FOUND,
        "org_not_found",
        "organization not found",
    )
}
