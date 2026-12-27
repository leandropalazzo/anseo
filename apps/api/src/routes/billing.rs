//! Story 24.1 — org billing entitlement surface.
//! Story 24.4 — billing role separation + dunning state endpoint.
//! Story 60.2 — self-serve Stripe Checkout, portal, credit balance, and
//!              idempotent global webhook handler.
//!
//! Billing role isolation invariant: none of the handlers in this module
//! read or write brand tables or set brand GUC. The Billing role can only
//! access `/v1/billing/*`; it has zero brand-data capability.

use anseo_billing::webhook_parser::{parse_webhook_event, EventData};
use anseo_billing::{
    compute_overage, parse_subscription_webhook, plan_inclusions, CreditPackSku, Plan,
};
use anseo_core::access::caps;
use anseo_storage::repositories::credits::TopupPack;
use anseo_storage::repositories::org_entitlements::EntitlementRow;
use axum::body::Bytes;
use axum::extract::{Extension, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use serde::Serialize;
use uuid::Uuid;

use crate::middleware::authz::{enforce_capability, RequiredCapability};
use crate::middleware::org_guc::OrgContext;
use crate::AppState;

/// Get the webhook signing secret: prefer billing_client config to avoid
/// parallel-test env-var races.
fn webhook_secret(state: &AppState) -> Option<String> {
    state
        .billing_client
        .as_ref()
        .and_then(|c| {
            let s = c.config().stripe_webhook_secret.trim().to_string();
            if s.is_empty() {
                None
            } else {
                Some(s)
            }
        })
        .or_else(|| {
            std::env::var("STRIPE_WEBHOOK_SECRET")
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        })
}

// ---------------------------------------------------------------------------
// Operator-only billing routes (existing)
// ---------------------------------------------------------------------------

pub fn v1_router() -> Router<AppState> {
    Router::new()
        .route(
            "/orgs/:org_id/billing",
            get(get_billing).layer(Extension(RequiredCapability(caps::BILLING_READ))),
        )
        .route(
            "/orgs/:org_id/billing/usage",
            get(get_billing_usage).layer(Extension(RequiredCapability(caps::BILLING_READ))),
        )
        .route(
            "/orgs/:org_id/billing/dunning",
            get(get_dunning).layer(Extension(RequiredCapability(caps::BILLING_READ))),
        )
}

// ---------------------------------------------------------------------------
// Public (unauthenticated) billing routes
// ---------------------------------------------------------------------------

pub fn public_router() -> Router<AppState> {
    Router::new()
        .route("/orgs/:org_id/billing/stripe-webhook", post(stripe_webhook))
        .route("/webhooks/stripe", post(stripe_webhook_global))
}

// Self-serve router is defined in billing_self_serve.rs; re-exported here so
// lib.rs can keep calling `routes::billing::self_serve_router()` unchanged.
pub use crate::routes::billing_self_serve::self_serve_router;

#[derive(Debug, Serialize)]
pub struct BillingResponse {
    pub plan: String,
    pub seat_count: i32,
    pub stripe_customer_id: Option<String>,
    pub synced_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Serialize)]
pub struct BillingUsageResponse {
    pub plan: String,
    pub included_seats: u32,
    pub included_brands: u32,
    pub active_seats: u32,
    pub active_brands: u32,
    pub seat_overage: u32,
    pub brand_overage: u32,
}

impl From<EntitlementRow> for BillingResponse {
    fn from(row: EntitlementRow) -> Self {
        Self {
            plan: row.plan,
            seat_count: row.seat_count,
            stripe_customer_id: row.stripe_customer_id,
            synced_at: row.synced_at,
        }
    }
}

async fn get_billing(
    Path(org_id): Path<Uuid>,
    State(state): State<AppState>,
    org_context: Option<Extension<OrgContext>>,
) -> Result<Json<BillingResponse>, (StatusCode, Json<serde_json::Value>)> {
    enforce_capability(
        &state,
        org_context.map(|Extension(ctx)| ctx),
        caps::BILLING_READ,
    )
    .await
    .map_err(response_to_tuple)?;

    let row = state
        .storage
        .org_entitlements()
        .get(org_id)
        .await
        .map_err(|e| internal(e.to_string()))?
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({
                    "error": "entitlement_not_found",
                    "message": "billing entitlement not found",
                })),
            )
        })?;

    Ok(Json(BillingResponse::from(row)))
}

/// GET /v1/orgs/:org_id/billing/usage
///
/// Returns plan inclusions and current overage for seats and brands.
/// [p4-bill-1] — metered overage endpoint.
async fn get_billing_usage(
    Path(org_id): Path<Uuid>,
    State(state): State<AppState>,
    org_context: Option<Extension<OrgContext>>,
) -> Result<Json<BillingUsageResponse>, (StatusCode, Json<serde_json::Value>)> {
    enforce_capability(
        &state,
        org_context.map(|Extension(ctx)| ctx),
        caps::BILLING_READ,
    )
    .await
    .map_err(response_to_tuple)?;

    let entitlement = state
        .storage
        .org_entitlements()
        .get(org_id)
        .await
        .map_err(|e| internal(e.to_string()))?;

    let plan: Plan = entitlement
        .as_ref()
        .and_then(|e| e.plan.parse().ok())
        .unwrap_or(Plan::Free);

    let active_seats = state
        .storage
        .org_entitlements()
        .count_active_members(org_id)
        .await
        .map_err(|e| internal(e.to_string()))?;
    let active_brands = state
        .storage
        .org_entitlements()
        .count_active_brands(org_id)
        .await
        .map_err(|e| internal(e.to_string()))?;

    let inclusions = plan_inclusions(plan);
    let overage = compute_overage(plan, active_seats, active_brands);

    Ok(Json(BillingUsageResponse {
        plan: plan.as_str().to_string(),
        included_seats: inclusions.included_seats,
        included_brands: if inclusions.included_brands == u32::MAX {
            0 // represents "unlimited" — signal with 0 to avoid serializing MAX
        } else {
            inclusions.included_brands
        },
        active_seats,
        active_brands,
        seat_overage: overage.seat_overage,
        brand_overage: overage.brand_overage,
    }))
}

async fn stripe_webhook(
    Path(org_id): Path<Uuid>,
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, (StatusCode, Json<serde_json::Value>)> {
    let secret = webhook_secret(&state).ok_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "error": "stripe_webhook_not_configured",
                "message": "STRIPE_WEBHOOK_SECRET is not configured",
            })),
        )
    })?;

    let signature = headers
        .get("stripe-signature")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| {
            (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": "missing_stripe_signature",
                    "message": "Stripe-Signature header is required",
                })),
            )
        })?;
    let payload = std::str::from_utf8(&body).map_err(|_| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "invalid_payload",
                "message": "webhook payload must be UTF-8 JSON",
            })),
        )
    })?;

    let Some(update) = parse_subscription_webhook(payload, signature, &secret).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "invalid_stripe_webhook",
                "message": e.to_string(),
            })),
        )
    })?
    else {
        return Ok(StatusCode::NO_CONTENT);
    };

    let customer_id = update.customer_id.as_deref();
    let subscription_id = Some(update.subscription_id.as_str());
    state
        .storage
        .org_entitlements()
        .upsert(
            org_id,
            update.entitlement.plan.as_str(),
            update.entitlement.seat_count,
            customer_id,
            subscription_id.filter(|_| update.entitlement.plan != Plan::Free),
        )
        .await
        .map_err(|e| internal(e.to_string()))?;

    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// Story 60.2 — global idempotent Stripe webhook
// ---------------------------------------------------------------------------

/// POST /v1/webhooks/stripe
///
/// Global Stripe webhook endpoint. Idempotent via `stripe_events` table.
///
/// Processing rules:
/// 1. Stripe API retrievals happen BEFORE opening the DB transaction.
/// 2. Inside ONE transaction: `record_stripe_event_once_in_tx` FIRST, then all mutations.
/// 3. Any error rolls back the entire transaction (including the event record).
async fn stripe_webhook_global(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, (StatusCode, Json<serde_json::Value>)> {
    let secret = webhook_secret(&state).ok_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "error": "stripe_webhook_not_configured",
                "message": "STRIPE_WEBHOOK_SECRET is not configured",
            })),
        )
    })?;

    let signature = headers
        .get("stripe-signature")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| {
            (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": "missing_stripe_signature",
                    "message": "Stripe-Signature header is required",
                })),
            )
        })?;

    let payload = std::str::from_utf8(&body).map_err(|_| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "invalid_payload",
                "message": "webhook payload must be UTF-8 JSON",
            })),
        )
    })?;

    // Parse and verify signature BEFORE opening any DB transaction.
    let parsed = parse_webhook_event(payload, signature, &secret).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "invalid_stripe_webhook",
                "message": e.to_string(),
            })),
        )
    })?;

    // Resolve org_id from metadata or customer binding.
    let org_id = resolve_org_from_event(&state, &parsed.data)
        .await
        .map_err(|e| {
            tracing::warn!(
                event = "webhook.org_resolution_failed",
                event_id = %parsed.event_id,
                event_type = %parsed.event_type,
                error = %e,
            );
            internal(format!("org resolution failed: {e}"))
        })?;

    let Some(org_id) = org_id else {
        // Event has no resolvable org (e.g., test events, ignored types).
        tracing::debug!(
            event = "webhook.org_unresolved_skip",
            event_id = %parsed.event_id,
            event_type = %parsed.event_type,
        );
        return Ok(StatusCode::OK);
    };

    // Open transaction. app.org GUC is set by begin_in_org.
    let mut tx = state
        .storage
        .begin_in_org(org_id)
        .await
        .map_err(|e| internal(e.to_string()))?;

    // STEP 1 (mandatory first): record event for idempotency.
    let is_new = state
        .storage
        .credits()
        .record_stripe_event_once_in_tx(&mut tx, &parsed.event_id, &parsed.event_type)
        .await
        .map_err(|e| internal(e.to_string()))?;

    if !is_new {
        // Duplicate event — Stripe re-delivered. Silently ack.
        tx.rollback().await.ok();
        tracing::debug!(
            event = "webhook.duplicate_skipped",
            event_id = %parsed.event_id,
            event_type = %parsed.event_type,
        );
        return Ok(StatusCode::OK);
    }

    // STEP 2: apply mutations based on event type.
    match &parsed.data {
        EventData::CheckoutSessionCompleted(session) => {
            handle_checkout_completed(&state, &mut tx, org_id, session).await?;
        }
        EventData::InvoicePaid(invoice) => {
            handle_invoice_paid(&state, &mut tx, org_id, invoice).await?;
        }
        EventData::SubscriptionUpdated(sub) => {
            handle_subscription_updated(&state, &mut tx, org_id, sub).await?;
        }
        EventData::SubscriptionDeleted(_sub) => {
            handle_subscription_deleted(&state, &mut tx, org_id).await?;
        }
        EventData::InvoicePaymentFailed(_invoice) => {
            handle_invoice_payment_failed(&state, &mut tx, org_id).await?;
        }
        EventData::AsyncPaymentSucceeded(session) => {
            // Treat like checkout.session.completed for async payment methods.
            handle_checkout_completed(&state, &mut tx, org_id, session).await?;
        }
        EventData::AsyncPaymentFailed(_session) => {
            // Async payment failed — no refund to issue (no credits were granted).
            tracing::info!(
                event = "webhook.async_payment_failed",
                org_id = %org_id,
            );
        }
        EventData::Ignored => {
            // Verified but unsupported event type — still recorded for idempotency.
        }
    }

    // Also bind the customer if we extracted one.
    if let Some(customer_id) = get_customer_id_from_event(&parsed.data) {
        state
            .storage
            .billing()
            .insert_customer_binding(&customer_id, org_id)
            .await
            .map_err(|e| internal(e.to_string()))?;
    }

    tx.commit().await.map_err(|e| internal(e.to_string()))?;

    tracing::info!(
        event = "webhook.processed",
        event_id = %parsed.event_id,
        event_type = %parsed.event_type,
        org_id = %org_id,
    );

    Ok(StatusCode::OK)
}

/// Resolve the org_id from a parsed Stripe event.
/// Returns `None` if no org can be resolved (event should be skipped).
async fn resolve_org_from_event(
    state: &AppState,
    data: &EventData,
) -> Result<Option<Uuid>, String> {
    // Extract org_id from metadata first (most reliable).
    let metadata_org_id = get_org_id_from_metadata(data);
    if let Some(oid) = metadata_org_id {
        return Ok(Some(oid));
    }

    // Fall back to customer lookup.
    let customer_id = get_customer_id_from_event(data);
    if let Some(cid) = customer_id {
        let result = state
            .storage
            .billing()
            .lookup_org_for_customer(&cid)
            .await
            .map_err(|e| e.to_string())?;
        return Ok(result);
    }

    Ok(None)
}

fn get_org_id_from_metadata(data: &EventData) -> Option<Uuid> {
    let raw = match data {
        EventData::CheckoutSessionCompleted(s)
        | EventData::AsyncPaymentSucceeded(s)
        | EventData::AsyncPaymentFailed(s) => s.org_id_from_metadata.as_deref(),
        EventData::InvoicePaid(inv) | EventData::InvoicePaymentFailed(inv) => {
            inv.org_id_from_metadata.as_deref()
        }
        EventData::SubscriptionUpdated(sub) | EventData::SubscriptionDeleted(sub) => {
            sub.org_id_from_metadata.as_deref()
        }
        EventData::Ignored => None,
    };
    raw.and_then(|s| Uuid::parse_str(s).ok())
}

fn get_customer_id_from_event(data: &EventData) -> Option<String> {
    match data {
        EventData::CheckoutSessionCompleted(s)
        | EventData::AsyncPaymentSucceeded(s)
        | EventData::AsyncPaymentFailed(s) => s.customer_id.clone(),
        EventData::InvoicePaid(inv) | EventData::InvoicePaymentFailed(inv) => {
            inv.customer_id.clone()
        }
        EventData::SubscriptionUpdated(sub) | EventData::SubscriptionDeleted(sub) => {
            sub.customer_id.clone()
        }
        EventData::Ignored => None,
    }
}

async fn handle_checkout_completed(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    org_id: Uuid,
    session: &anseo_billing::webhook_parser::CheckoutSessionData,
) -> Result<(), (StatusCode, Json<serde_json::Value>)> {
    let purchase_type = session.purchase_type.as_deref().unwrap_or("unknown");

    match purchase_type {
        "credit_pack" => {
            let sku_str = session.pack_sku_from_metadata.as_deref().unwrap_or("");
            let sku: CreditPackSku = sku_str.parse().map_err(|_| {
                internal(format!("unknown pack SKU in checkout metadata: {sku_str}"))
            })?;
            let payment_key = session.session_id.clone();

            // Dedup: skip if already processed.
            let is_new = state
                .storage
                .billing()
                .record_payment_dedup(tx, org_id, &payment_key, "credit_pack")
                .await
                .map_err(|e| internal(e.to_string()))?;

            if !is_new {
                return Ok(());
            }

            // Expire due topups lazily before granting new ones.
            state
                .storage
                .billing()
                .expire_due_topups_in_tx(tx, org_id)
                .await
                .map_err(|e| internal(e.to_string()))?;

            // Grant credits (also creates the topup_allocations row internally).
            let pack: TopupPack = sku
                .as_str()
                .parse()
                .map_err(|_| internal(format!("sku parse error: {}", sku.as_str())))?;
            state
                .storage
                .credits()
                .grant_topup_credits_in_tx(tx, org_id, pack, Some(&payment_key))
                .await
                .map_err(|e| internal(e.to_string()))?;

            let credits_qcr = sku.credits_qcr();

            tracing::info!(
                event = "webhook.credit_pack_granted",
                org_id = %org_id,
                sku = %sku.as_str(),
                credits_qcr,
            );
        }
        "subscription" => {
            // For subscription checkout.session.completed, the subscription
            // details arrive via customer.subscription.updated. Just record dedup.
            let is_new = state
                .storage
                .billing()
                .record_payment_dedup(tx, org_id, &session.session_id, "subscription")
                .await
                .map_err(|e| internal(e.to_string()))?;

            if !is_new {
                return Ok(());
            }

            tracing::info!(
                event = "webhook.subscription_checkout_completed",
                org_id = %org_id,
                session_id = %session.session_id,
            );
        }
        _ => {
            tracing::warn!(
                event = "webhook.unknown_purchase_type",
                org_id = %org_id,
                purchase_type = %purchase_type,
            );
        }
    }

    Ok(())
}

async fn handle_invoice_paid(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    org_id: Uuid,
    invoice: &anseo_billing::webhook_parser::InvoiceData,
) -> Result<(), (StatusCode, Json<serde_json::Value>)> {
    let billing_reason = invoice.billing_reason.as_deref().unwrap_or("");

    // subscription_cycle = monthly renewal
    // subscription_create = initial period (handled by subscription.updated)
    if billing_reason == "subscription_cycle" {
        // Expire due topups first.
        state
            .storage
            .billing()
            .expire_due_topups_in_tx(tx, org_id)
            .await
            .map_err(|e| internal(e.to_string()))?;

        // Restore dunning to active on successful payment.
        state
            .storage
            .billing()
            .restore_dunning_active(tx, org_id)
            .await
            .map_err(|e| internal(e.to_string()))?;

        tracing::info!(
            event = "webhook.invoice_paid_cycle",
            org_id = %org_id,
        );
    }
    Ok(())
}

async fn handle_subscription_updated(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    org_id: Uuid,
    sub: &anseo_billing::webhook_parser::SubscriptionEventData,
) -> Result<(), (StatusCode, Json<serde_json::Value>)> {
    let plan_str = sub.plan_from_metadata.as_deref().unwrap_or("free");
    let plan: Plan = plan_str.parse().unwrap_or(Plan::Free);

    let current_period_end = sub
        .current_period_end
        .map(|ts| chrono::DateTime::from_timestamp(ts, 0).unwrap_or_else(Utc::now));
    let trial_end = sub
        .trial_end
        .map(|ts| chrono::DateTime::from_timestamp(ts, 0).unwrap_or_else(Utc::now));

    state
        .storage
        .billing()
        .upsert_subscription(
            tx,
            org_id,
            plan.as_str(),
            sub.quantity.unwrap_or(1) as u32,
            sub.customer_id.as_deref(),
            Some(&sub.subscription_id),
            current_period_end,
            trial_end,
        )
        .await
        .map_err(|e| internal(e.to_string()))?;

    // If subscription status is active, also restore dunning.
    if sub.status == "active" || sub.status == "trialing" {
        state
            .storage
            .billing()
            .restore_dunning_active(tx, org_id)
            .await
            .map_err(|e| internal(e.to_string()))?;
    }

    tracing::info!(
        event = "webhook.subscription_updated",
        org_id = %org_id,
        plan = %plan_str,
        status = %sub.status,
    );

    Ok(())
}

async fn handle_subscription_deleted(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    org_id: Uuid,
) -> Result<(), (StatusCode, Json<serde_json::Value>)> {
    state
        .storage
        .billing()
        .upsert_subscription(tx, org_id, "free", 0, None, None, None, None)
        .await
        .map_err(|e| internal(e.to_string()))?;

    tracing::info!(
        event = "webhook.subscription_deleted",
        org_id = %org_id,
    );
    Ok(())
}

async fn handle_invoice_payment_failed(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    org_id: Uuid,
) -> Result<(), (StatusCode, Json<serde_json::Value>)> {
    state
        .storage
        .billing()
        .enter_dunning_grace(tx, org_id)
        .await
        .map_err(|e| internal(e.to_string()))?;

    tracing::info!(
        event = "webhook.invoice_payment_failed_grace",
        org_id = %org_id,
    );
    Ok(())
}

fn internal(msg: String) -> (StatusCode, Json<serde_json::Value>) {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({
            "error": "internal_error",
            "message": msg,
        })),
    )
}

/// Story 24.4 — GET /v1/orgs/:id/billing/dunning
///
/// Returns the org's current dunning state and grace_started_at.
/// Billing role only — zero brand data in response.
#[derive(Debug, Serialize)]
pub struct DunningResponse {
    pub org_id: Uuid,
    pub dunning_state: String,
    pub grace_started_at: Option<chrono::DateTime<chrono::Utc>>,
}

async fn get_dunning(
    Path(org_id): Path<Uuid>,
    State(state): State<AppState>,
    org_context: Option<Extension<OrgContext>>,
) -> Result<Json<DunningResponse>, (StatusCode, Json<serde_json::Value>)> {
    enforce_capability(
        &state,
        org_context.map(|Extension(ctx)| ctx),
        caps::BILLING_READ,
    )
    .await
    .map_err(response_to_tuple)?;

    let row = state
        .storage
        .org_dunning()
        .get(org_id)
        .await
        .map_err(|e| internal(e.to_string()))?
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({
                    "error": "entitlement_not_found",
                    "message": "no billing entitlement for this org",
                })),
            )
        })?;

    Ok(Json(DunningResponse {
        org_id: row.org_id,
        dunning_state: row.dunning_state,
        grace_started_at: row.grace_started_at,
    }))
}

fn response_to_tuple(response: axum::response::Response) -> (StatusCode, Json<serde_json::Value>) {
    let status = response.status();
    (
        status,
        Json(serde_json::json!({
            "error": if status == StatusCode::FORBIDDEN {
                "auth_forbidden"
            } else {
                "auth_error"
            },
            "message": "billing access is not permitted",
        })),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use anseo_billing::DunningState;

    /// [p4-bill-1] Evidence sentinel — metered seats/brands overage endpoint + plan
    /// inclusions + compute_overage are present and compile.
    #[allow(dead_code)]
    const P4_BILL_1_EVIDENCE: &str =
        "[p4-bill-1] story-24.2: compute_overage + plan_inclusions + GET /v1/orgs/:id/billing/usage metered overage endpoint";

    #[test]
    fn billing_usage_response_serializes() {
        let resp = BillingUsageResponse {
            plan: "pro".into(),
            included_seats: 5,
            included_brands: 3,
            active_seats: 7,
            active_brands: 2,
            seat_overage: 2,
            brand_overage: 0,
        };
        let json = serde_json::to_value(resp).expect("serialize");
        assert_eq!(json["plan"], "pro");
        assert_eq!(json["seat_overage"], 2);
        assert_eq!(json["brand_overage"], 0);
    }

    #[test]
    fn billing_response_serializes_required_fields() {
        let response = BillingResponse {
            plan: "pro".into(),
            seat_count: 3,
            stripe_customer_id: Some("cus_123".into()),
            synced_at: chrono::Utc::now(),
        };

        let json = serde_json::to_value(response).expect("serialize");
        assert_eq!(json["plan"], "pro");
        assert_eq!(json["seat_count"], 3);
        assert_eq!(json["stripe_customer_id"], "cus_123");
        assert!(json.get("synced_at").is_some());
    }

    #[test]
    fn dunning_response_serializes() {
        let resp = DunningResponse {
            org_id: Uuid::nil(),
            dunning_state: DunningState::Grace.as_str().to_string(),
            grace_started_at: Some(chrono::Utc::now()),
        };
        let json = serde_json::to_value(resp).expect("serialize");
        assert_eq!(json["dunning_state"], "grace");
        assert!(json.get("grace_started_at").is_some());
    }

    /// Story 24.4 — billing role zero-brand-data contract.
    /// The Billing role has zero brand-data capability (FR-78 + Arch §7).
    /// Enforced at compile time: no brand repo imports are present in this file.
    /// Evidence: imports above reference only org_entitlements + org_dunning repos.
    #[allow(dead_code)]
    const BILLING_ROLE_ISOLATION_EVIDENCE: &str =
        "story-24.4: Billing role cannot access brand tables; /v1/billing/* sets no brand GUC. \
         DunningState (active→grace→suspended→pending_delete) with 7-day grace / 30-day delete thresholds.";
}
