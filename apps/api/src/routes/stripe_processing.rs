//! Story 65.3 — the one way a verified Stripe event is processed.
//!
//! Webhook deliveries ([`deliver`]) and operator replays ([`replay`]) both go
//! through [`process`], which applies the event with the handlers in
//! [`super::billing`]. This module also writes the outcomes to
//! `stripe_event_log`.
//!
//! The log does not change the status or body of a webhook response: when
//! writing it fails, the failure goes to the server log and processing
//! continues. A replay is the opposite: it does not start unless its actor and
//! reason are recorded.

use anseo_billing::stored_event::store_event;
use anseo_billing::webhook_parser::{ParsedEvent, WebhookParseError};
use anseo_storage::repositories::stripe_event_log::{
    AttemptResult, EventOutcome, EventSource, LoggedEvent,
};
use axum::http::StatusCode;
use axum::Json;
use serde_json::Value;
use uuid::Uuid;

use super::billing;
use crate::AppState;

type WebhookError = (StatusCode, Json<Value>);

/// How a handler that did not fail dealt with an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Handled {
    /// Recorded in `stripe_events`, with every change the event calls for.
    /// That can be none, as for an unpaid checkout.
    Applied,
    /// Recorded in `stripe_events`, but skipped: a newer event was applied.
    Stale,
    /// Recorded in `stripe_events`, but skipped: the organization has another
    /// subscription.
    OtherSubscription,
    /// Already recorded in `stripe_events`.
    Duplicate,
    /// The event names neither a valid organization id nor a customer.
    OrgUnresolved,
}

/// Process a verified event under the rules of the route that received it.
async fn process(
    state: &AppState,
    source: EventSource,
    parsed: &ParsedEvent,
) -> (Result<(), WebhookError>, AttemptResult) {
    let mut org_id = None;
    let handled = match source {
        EventSource::Global => {
            billing::process_global_event(state.clone(), parsed, &mut org_id).await
        }
        EventSource::OrgPath(path_org) => {
            org_id = Some(path_org);
            billing::process_org_path_event(state.clone(), path_org, parsed).await
        }
    };
    let (outcome, failure_reason) = match &handled {
        Ok(Handled::Applied) => (EventOutcome::Processed, None),
        Ok(Handled::Stale) => (EventOutcome::IgnoredStale, Some("newer_event_applied")),
        Ok(Handled::OtherSubscription) => (EventOutcome::IgnoredStale, Some("other_subscription")),
        Ok(Handled::Duplicate) => (EventOutcome::Duplicate, None),
        Ok(Handled::OrgUnresolved) => (EventOutcome::IgnoredUnhandled, Some("org_unresolved")),
        Err(error) => (EventOutcome::Failed, Some(failure_code(error))),
    };
    let result = AttemptResult {
        outcome,
        failure_reason,
        org_id,
    };
    (handled.map(|_| ()), result)
}

/// Process a webhook delivery and log it. An error is the webhook's response;
/// on success the route answers with its own status.
pub(crate) async fn deliver(
    state: &AppState,
    source: EventSource,
    payload: &str,
    parsed: &ParsedEvent,
) -> Result<(), WebhookError> {
    let log = state.storage.stripe_event_log();
    let attempt_id = match logged_event(payload, source) {
        Some(event) => log
            .start_delivery(&event)
            .await
            .map_err(|e| log_write_failed(&e, &event.event_id))
            .ok(),
        None => None,
    };
    let (response, result) = process(state, source, parsed).await;
    if let Some(attempt_id) = attempt_id {
        if let Err(e) = log.finish_delivery(attempt_id, result).await {
            log_write_failed(&e, &parsed.event_id);
        }
    }
    response
}

/// Log a verified delivery of an event type that has no handler.
pub(crate) async fn record_unhandled(state: &AppState, source: EventSource, payload: &str) {
    let result = AttemptResult {
        outcome: EventOutcome::IgnoredUnhandled,
        failure_reason: Some("event_type_not_handled"),
        org_id: None,
    };
    record(state, source, payload, result).await;
}

/// Log a delivery that could not be read although its signature was valid. A
/// delivery without a valid signature is not logged: nothing in it is verified.
pub(crate) async fn record_unreadable(
    state: &AppState,
    source: EventSource,
    payload: &str,
    error: &WebhookParseError,
) {
    if !error.signature_verified() {
        return;
    }
    let result = AttemptResult {
        outcome: EventOutcome::Failed,
        failure_reason: Some(match error {
            WebhookParseError::MissingField { .. } => "missing_required_field",
            _ => "unreadable_event",
        }),
        org_id: None,
    };
    record(state, source, payload, result).await;
}

async fn record(state: &AppState, source: EventSource, payload: &str, result: AttemptResult) {
    let Some(event) = logged_event(payload, source) else {
        return;
    };
    let log = state.storage.stripe_event_log();
    if let Err(e) = log.record_delivery(&event, result).await {
        log_write_failed(&e, &event.event_id);
    }
}

/// Process a logged event again. `None` when the event is not in the log.
///
/// An error before processing means nothing was processed. An error after it
/// means the result could not be recorded; the event may have been applied, and
/// replaying it again is safe.
pub(crate) async fn replay(
    state: &AppState,
    source: EventSource,
    parsed: &ParsedEvent,
    actor: &str,
    reason: &str,
) -> Result<Option<(Uuid, AttemptResult)>, sqlx::Error> {
    let log = state.storage.stripe_event_log();
    let Some(attempt_id) = log.start_replay(&parsed.event_id, actor, reason).await? else {
        return Ok(None);
    };
    let (response, result) = process(state, source, parsed).await;
    if let Err((status, _)) = response {
        tracing::warn!(
            event = "stripe_event.replay_failed",
            event_id = %parsed.event_id,
            status = status.as_u16(),
            failure_reason = result.failure_reason,
        );
    }
    log.finish_replay(attempt_id, result).await?;
    Ok(Some((attempt_id, result)))
}

fn logged_event(payload: &str, source: EventSource) -> Option<LoggedEvent> {
    let stored = serde_json::from_str::<Value>(payload)
        .ok()
        .and_then(|event| store_event(&event));
    let Some(stored) = stored else {
        tracing::warn!(
            event = "stripe_event_log.no_event_id",
            "verified Stripe delivery has no well-formed event id and is not logged"
        );
        return None;
    };
    Some(LoggedEvent {
        event_id: stored.event_id,
        event_type: stored.event_type,
        payload: stored.payload,
        replayable: stored.replayable,
        source,
    })
}

fn log_write_failed(error: &sqlx::Error, event_id: &str) {
    tracing::error!(
        event = "stripe_event_log.write_failed",
        error = %error,
        event_id = %event_id,
    );
}

/// Reduce a handler error to a fixed code. The handlers put database and Stripe
/// error text in `message`, so `message` is only compared with known prefixes
/// and never copied.
fn failure_code((_, Json(body)): &WebhookError) -> &'static str {
    const ERROR_CODES: &[&str] = &[
        "customer_org_mismatch",
        "invoice_not_paid",
        "invoice_retrieval_failed",
        "invoice_unavailable",
        "org_id_conflict",
        "org_id_mismatch",
        "unknown_stripe_customer",
    ];
    const MESSAGE_PREFIXES: &[(&str, &str)] = &[
        ("unknown_price_id", "unknown_price_id"),
        ("stripe_fetch_failed", "subscription_retrieval_failed"),
        ("failed to fetch line items", "line_items_retrieval_failed"),
        ("billing_client not configured", "billing_not_configured"),
        ("unknown price_id for credit_pack", "unknown_price_id"),
        ("credit_pack", "invalid_credit_pack_checkout"),
        ("unknown pack SKU", "unknown_pack_sku"),
        ("payment_intent", "payment_mismatch"),
    ];
    let text = |key: &str| body.get(key).and_then(Value::as_str).unwrap_or_default();
    ERROR_CODES
        .iter()
        .find(|code| **code == text("error"))
        .copied()
        .or_else(|| {
            MESSAGE_PREFIXES
                .iter()
                .find(|(prefix, _)| text("message").starts_with(prefix))
                .map(|(_, code)| *code)
        })
        .unwrap_or("internal_error")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_codes_never_carry_the_message() {
        let code = |error: &str, message: &str| {
            failure_code(&(
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": error, "message": message })),
            ))
        };
        for (error, message, expected) in [
            (
                "unknown_stripe_customer",
                "no org",
                "unknown_stripe_customer",
            ),
            (
                "internal_error",
                "unknown_price_id: price_x",
                "unknown_price_id",
            ),
            (
                "bad_gateway",
                "stripe_fetch_failed: key sk_live_x",
                "subscription_retrieval_failed",
            ),
            (
                "internal_error",
                "credit_pack amount_total mismatch: expected 1",
                "invalid_credit_pack_checkout",
            ),
            (
                "internal_error",
                "payment_intent currency mismatch",
                "payment_mismatch",
            ),
            (
                "internal_error",
                "duplicate key value (email)=(a@example.com)",
                "internal_error",
            ),
            ("sk_live_x", "sk_live_x", "internal_error"),
        ] {
            assert_eq!(code(error, message), expected);
        }
    }
}
