//! Story 65.3 — operator inspector and replay of logged Stripe events.
//!
//! Mounted behind `require_operator_key`; every route also needs the
//! `X-Anseo-Operator-Actor` header. A replay runs the stored event through
//! [`super::stripe_processing`], the code the webhook routes use, so
//! `stripe_events` and `stripe_payment_dedup` keep it from granting twice.

use anseo_billing::webhook_parser::parse_verified_event;
use anseo_storage::repositories::stripe_event_log::{
    EventOutcome, StripeEventAttemptRow, StripeEventFilter, StripeEventRow,
};
use axum::extract::rejection::JsonRejection;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};

use super::operator_http::{
    bad_request, object_body, page, parse_org_id, refuse, require_actor, required_text,
    storage_error, timestamp, ApiError, ListQuery,
};
use super::stripe_processing;
use crate::middleware::auth::AuthenticatedOperator;
use crate::AppState;

const MAX_REASON_BYTES: usize = 1_000;
/// Attempts shown with one event, newest first.
const MAX_ATTEMPTS: i64 = 200;

pub fn v1_router() -> Router<AppState> {
    Router::new()
        .route("/operator/stripe/events", get(list_events))
        .route("/operator/stripe/events/:event_id", get(get_event))
        .route(
            "/operator/stripe/events/:event_id/replay",
            post(replay_event),
        )
}

/// `GET /v1/operator/stripe/events`
async fn list_events(
    State(state): State<AppState>,
    Extension(operator): Extension<AuthenticatedOperator>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Json<Value>, ApiError> {
    require_actor(&operator)?;
    let query = ListQuery::new(
        pairs,
        &["type", "outcome", "org_id", "from", "to", "cursor", "limit"],
    )?;
    let limit = query.limit()?;
    let (from, to) = query.range()?;
    let filter = StripeEventFilter {
        event_type: query.filter_text("type")?,
        outcome: query
            .text("outcome")
            .map(|raw| {
                EventOutcome::parse(raw).ok_or_else(|| {
                    bad_request(
                        "invalid_outcome",
                        format!(
                            "outcome must be one of: {}",
                            EventOutcome::ALL.map(EventOutcome::as_str).join(", ")
                        ),
                    )
                })
            })
            .transpose()?,
        org_id: query.text("org_id").map(parse_org_id).transpose()?,
        from,
        to,
    };
    let cursor = query.cursor()?;
    let after = cursor.as_ref().map(|(at, id)| (*at, id.as_str()));
    let rows = state
        .storage
        .stripe_event_log()
        .list(&filter, after, limit + 1)
        .await
        .map_err(storage_error)?;
    let (rows, next_cursor) = page(rows, limit, |row| (row.received_at, row.event_id.clone()));
    Ok(Json(json!({
        "events": rows.iter().map(event_json).collect::<Vec<_>>(),
        "next_cursor": next_cursor,
    })))
}

/// `GET /v1/operator/stripe/events/:event_id`
async fn get_event(
    State(state): State<AppState>,
    Extension(operator): Extension<AuthenticatedOperator>,
    Path(event_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    require_actor(&operator)?;
    let event = find_event(&state, &event_id).await?;
    let mut attempts = state
        .storage
        .stripe_event_log()
        .attempts(&event_id, MAX_ATTEMPTS + 1)
        .await
        .map_err(storage_error)?;
    let truncated = attempts.len() as i64 > MAX_ATTEMPTS;
    attempts.truncate(MAX_ATTEMPTS as usize);
    Ok(Json(json!({
        "event": event_json(&event),
        "payload": event.payload,
        "attempts": attempts.iter().map(attempt_json).collect::<Vec<_>>(),
        "attempts_truncated": truncated,
    })))
}

/// `POST /v1/operator/stripe/events/:event_id/replay`
///
/// 200 means the replay ran and was recorded; `replay.outcome` says what it
/// led to, including `failed`. A refused replay runs nothing, and is neither
/// counted nor audited.
async fn replay_event(
    State(state): State<AppState>,
    Extension(operator): Extension<AuthenticatedOperator>,
    Path(event_id): Path<String>,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let actor = require_actor(&operator)?;
    let body = object_body(body, &["reason"])?;
    let reason = required_text(&body, "reason", "invalid_reason", MAX_REASON_BYTES)?;
    let event = find_event(&state, &event_id).await?;
    if event.outcome == EventOutcome::IgnoredUnhandled.as_str() {
        return Err(refuse(
            StatusCode::CONFLICT,
            "event_not_replayable",
            "the event was ignored: its type has no handler, or it names neither a valid \
             organization id nor a customer",
        ));
    }
    let parsed = Some(&event.payload)
        .filter(|_| event.replayable)
        .and_then(|payload| parse_verified_event(payload).ok())
        .filter(|parsed| parsed.event_id == event.event_id)
        .ok_or_else(|| {
            refuse(
                StatusCode::UNPROCESSABLE_ENTITY,
                "stored_payload_incomplete",
                "the event cannot be replayed: its type has no handler, or the stored payload \
                 does not hold everything processing reads; in the second case, resending the \
                 event from Stripe runs the webhook on the original event",
            )
        })?;
    let (attempt_id, result) =
        stripe_processing::replay(&state, event.event_source(), &parsed, actor, reason)
            .await
            .map_err(storage_error)?
            .ok_or_else(event_not_found)?;
    let event = find_event(&state, &event_id).await?;
    Ok(Json(json!({
        "replay": {
            "id": attempt_id,
            "actor": actor,
            "reason": reason,
            "outcome": result.outcome.as_str(),
            "failure_reason": result.failure_reason,
        },
        "event": event_json(&event),
    })))
}

async fn find_event(state: &AppState, event_id: &str) -> Result<StripeEventRow, ApiError> {
    if event_id.contains('\0') {
        return Err(event_not_found());
    }
    state
        .storage
        .stripe_event_log()
        .get(event_id)
        .await
        .map_err(storage_error)?
        .ok_or_else(event_not_found)
}

fn event_not_found() -> ApiError {
    refuse(
        StatusCode::NOT_FOUND,
        "stripe_event_not_found",
        "no Stripe event with this id is in the log",
    )
}

fn event_json(event: &StripeEventRow) -> Value {
    json!({
        "event_id": event.event_id,
        "event_type": event.event_type,
        "org_id": event.org_id,
        "outcome": event.outcome,
        "failure_reason": event.failure_reason,
        "source": event.source,
        "replayable": event.replayable,
        "replay_count": event.replay_count,
        "duplicate_count": event.duplicate_count,
        "received_at": timestamp(event.received_at),
        "updated_at": timestamp(event.updated_at),
    })
}

fn attempt_json(attempt: &StripeEventAttemptRow) -> Value {
    json!({
        "id": attempt.id,
        "kind": attempt.kind,
        "actor": attempt.actor,
        "reason": attempt.reason,
        "outcome": attempt.outcome,
        "failure_reason": attempt.failure_reason,
        "started_at": timestamp(attempt.started_at),
        "finished_at": attempt.finished_at.map(timestamp),
    })
}
