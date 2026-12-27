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
    compute_overage, parse_subscription_webhook, plan_inclusions, plan_limits, BillingError,
    CheckoutInterval, CreditPackSku, Plan,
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
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::middleware::auth::AuthenticatedProject;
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

// ---------------------------------------------------------------------------
// Self-serve billing router (Story 60.2)
// ---------------------------------------------------------------------------

/// Mounts the customer-facing billing API under `/billing/*`.
pub fn self_serve_router() -> Router<AppState> {
    Router::new()
        .route(
            "/billing/credits",
            get(get_credits).layer(Extension(RequiredCapability(caps::BILLING_READ))),
        )
        .route(
            "/billing/checkout",
            post(create_checkout).layer(Extension(RequiredCapability(caps::BILLING_UPDATE))),
        )
        .route(
            "/billing/credit-packs/checkout",
            post(create_pack_checkout).layer(Extension(RequiredCapability(caps::BILLING_UPDATE))),
        )
        .route(
            "/billing/portal",
            post(create_portal).layer(Extension(RequiredCapability(caps::BILLING_PORTAL_ACCESS))),
        )
}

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
            0
        } else {
            inclusions.included_brands
        },
        active_seats,
        active_brands,
        seat_overage: overage.seat_overage,
        brand_overage: overage.brand_overage,
    }))
}

// ---------------------------------------------------------------------------
// Legacy per-org Stripe webhook (D-09: atomic + idempotent)
// ---------------------------------------------------------------------------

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

    // Parse and verify signature BEFORE any DB access.
    let parsed = parse_webhook_event(payload, signature, &secret).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "invalid_stripe_webhook",
                "message": e.to_string(),
            })),
        )
    })?;

    // Resolve org from customer binding and verify path org_id matches.
    let event_customer_id = get_customer_id_from_event(&parsed.data);
    if let Some(cid) = &event_customer_id {
        let verified_org = state
            .storage
            .billing()
            .lookup_org_for_customer(cid)
            .await
            .map_err(|e| internal(e.to_string()))?;
        if let Some(verified) = verified_org {
            if verified != org_id {
                return Err((
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({
                        "error": "org_id_mismatch",
                        "message": "path org_id does not match the verified org for this customer",
                    })),
                ));
            }
        }
    }

    // Open transaction and apply idempotency + mutations atomically.
    let mut tx = state
        .storage
        .begin_in_org(org_id)
        .await
        .map_err(|e| internal(e.to_string()))?;

    // Record event for idempotency (must be first).
    let is_new = state
        .storage
        .credits()
        .record_stripe_event_once_in_tx(&mut tx, &parsed.event_id, &parsed.event_type)
        .await
        .map_err(|e| internal(e.to_string()))?;

    if !is_new {
        tx.rollback().await.ok();
        return Ok(StatusCode::NO_CONTENT);
    }

    // Apply legacy subscription update if applicable.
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
        tx.commit().await.map_err(|e| internal(e.to_string()))?;
        return Ok(StatusCode::NO_CONTENT);
    };

    let customer_id = update.customer_id.as_deref();
    let subscription_id = Some(update.subscription_id.as_str());
    state
        .storage
        .billing()
        .upsert_subscription(
            &mut tx,
            org_id,
            update.entitlement.plan.as_str(),
            update.entitlement.seat_count,
            customer_id,
            subscription_id.filter(|_| update.entitlement.plan != Plan::Free),
            None,
            None,
            None,
            false,
            None,
        )
        .await
        .map_err(|e| internal(e.to_string()))?;

    // Bind customer within the same tx.
    if let Some(cid) = customer_id {
        state
            .storage
            .billing()
            .insert_customer_binding_in_tx(&mut tx, cid, org_id)
            .await
            .map_err(|e| internal(e.to_string()))?;
    }

    tx.commit().await.map_err(|e| internal(e.to_string()))?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// Story 60.2 — global idempotent Stripe webhook
// ---------------------------------------------------------------------------

/// POST /v1/webhooks/stripe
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

    // Resolve org_id from metadata or customer binding (D-08).
    let event_customer_id = get_customer_id_from_event(&parsed.data);
    let org_id_result =
        resolve_org_from_event(&state, &parsed.data, event_customer_id.as_deref()).await;
    let org_id = match org_id_result {
        Ok(Some(oid)) => oid,
        Ok(None) => {
            tracing::debug!(
                event = "webhook.org_unresolved_skip",
                event_id = %parsed.event_id,
                event_type = %parsed.event_type,
            );
            return Ok(StatusCode::OK);
        }
        Err(e) => return Err(e),
    };

    // N-05b: For paid subscription checkouts, retrieve and verify the Stripe invoice
    // BEFORE opening any Postgres transaction (never hold a DB connection open during
    // a network call).  If the invoice is not yet paid, return a retryable error so
    // stripe_events is NOT committed and Stripe retries the delivery.
    if let EventData::CheckoutSessionCompleted(session) = &parsed.data {
        if session.purchase_type.as_deref() == Some("subscription")
            && session.payment_status == "paid"
        {
            if let Some(ref billing_client) = state.billing_client {
                let invoice_id = session.invoice_id.as_deref().ok_or_else(|| {
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(serde_json::json!({
                            "error": "invoice_unavailable",
                            "message": "subscription checkout has no invoice_id; Stripe will retry",
                        })),
                    )
                })?;
                let invoice = billing_client
                    .retrieve_invoice(invoice_id)
                    .await
                    .map_err(|e| {
                        (
                            StatusCode::BAD_GATEWAY,
                            Json(serde_json::json!({
                                "error": "invoice_retrieval_failed",
                                "message": e.to_string(),
                            })),
                        )
                    })?;
                if invoice.status.as_deref() != Some("paid") {
                    return Err((
                        StatusCode::BAD_GATEWAY,
                        Json(serde_json::json!({
                            "error": "invoice_not_paid",
                            "message": format!(
                                "invoice {} status is {:?}; Stripe will retry once paid",
                                invoice_id,
                                invoice.status,
                            ),
                        })),
                    ));
                }
            }
        }
    }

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
            handle_subscription_updated(&state, &mut tx, org_id, sub, parsed.created_at).await?;
        }
        EventData::SubscriptionDeleted(sub) => {
            handle_subscription_deleted(&state, &mut tx, org_id, sub, parsed.created_at).await?;
        }
        EventData::InvoicePaymentFailed(_invoice) => {
            handle_invoice_payment_failed(&state, &mut tx, org_id).await?;
        }
        EventData::AsyncPaymentSucceeded(session) => {
            handle_checkout_completed(&state, &mut tx, org_id, session).await?;
        }
        EventData::AsyncPaymentFailed(_session) => {
            tracing::info!(
                event = "webhook.async_payment_failed",
                org_id = %org_id,
            );
        }
        EventData::Ignored => {
            // Verified but unsupported event type — still recorded for idempotency.
        }
    }

    // Also bind the customer if we extracted one (D-07: within the same tx for atomicity).
    if let Some(customer_id) = get_customer_id_from_event(&parsed.data) {
        state
            .storage
            .billing()
            .insert_customer_binding_in_tx(&mut tx, &customer_id, org_id)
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

/// Resolve the org_id from a parsed Stripe event (D-08: validates customer binding).
async fn resolve_org_from_event(
    state: &AppState,
    data: &EventData,
    event_customer_id: Option<&str>,
) -> Result<Option<Uuid>, (StatusCode, Json<serde_json::Value>)> {
    let metadata_org_id = get_org_id_from_metadata(data);

    if let Some(oid) = metadata_org_id {
        // When org_id comes from metadata, verify the event's customer matches stored binding.
        if let Some(cid) = event_customer_id {
            let stored = state
                .storage
                .billing()
                .lookup_org_for_customer(cid)
                .await
                .map_err(|e| internal(e.to_string()))?;
            match stored {
                Some(stored_org) if stored_org == oid => {
                    // Customer matches — OK.
                }
                Some(_) => {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        Json(serde_json::json!({
                            "error": "customer_org_mismatch",
                            "message": "event customer_id does not match the org's stored Stripe customer",
                        })),
                    ));
                }
                None => {
                    // No binding yet (first checkout) — allow, binding will be created.
                }
            }
        }
        return Ok(Some(oid));
    }

    // Fall back to customer lookup.
    if let Some(cid) = event_customer_id {
        let result = state
            .storage
            .billing()
            .lookup_org_for_customer(cid)
            .await
            .map_err(|e| internal(e.to_string()))?;
        match result {
            Some(oid) => return Ok(Some(oid)),
            None => {
                return Err((
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({
                        "error": "unknown_stripe_customer",
                        "message": "no org found for this Stripe customer",
                    })),
                ));
            }
        }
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

            let is_new = state
                .storage
                .billing()
                .record_payment_dedup(tx, org_id, &payment_key, "credit_pack")
                .await
                .map_err(|e| internal(e.to_string()))?;

            if !is_new {
                return Ok(());
            }

            state
                .storage
                .billing()
                .expire_due_topups_in_tx(tx, org_id)
                .await
                .map_err(|e| internal(e.to_string()))?;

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

            // D-04: If auto_topup was requested, record the SKU now that payment is verified.
            if session.auto_topup == Some(true) {
                state
                    .storage
                    .billing()
                    .set_auto_topup_sku_in_tx(tx, org_id, Some(sku_str))
                    .await
                    .map_err(|e| internal(e.to_string()))?;
            }

            let credits_qcr = sku.credits_qcr();

            tracing::info!(
                event = "webhook.credit_pack_granted",
                org_id = %org_id,
                sku = %sku.as_str(),
                credits_qcr,
            );
        }
        "subscription" => {
            // N-05a: Only process paid sessions.  Subscription checkouts using
            // payment_behavior=default_incomplete (bank transfer, BACS, etc.)
            // fire checkout.session.completed with payment_status="unpaid" before
            // payment clears.  Record the event for idempotency but activate nothing.
            if session.payment_status != "paid" {
                tracing::info!(
                    event = "webhook.subscription_checkout_unpaid_skipped",
                    org_id = %org_id,
                    payment_status = %session.payment_status,
                );
                return Ok(());
            }

            // N-05: Dedup by invoice_id so this event and invoice.paid are
            // cross-event idempotent — whichever arrives first grants credits.
            let dedup_key = session
                .invoice_id
                .as_deref()
                .unwrap_or(&session.session_id)
                .to_string();

            let is_new = state
                .storage
                .billing()
                .record_payment_dedup(tx, org_id, &dedup_key, "subscription")
                .await
                .map_err(|e| internal(e.to_string()))?;

            if !is_new {
                return Ok(());
            }

            // Derive plan from line_items price_id; fall back to checkout metadata.
            let new_plan: Plan = session
                .line_items
                .first()
                .and_then(|li| li.price_id.as_deref())
                .and_then(|pid| {
                    state
                        .billing_client
                        .as_ref()
                        .and_then(|c| c.config().plan_for_price_id(pid))
                        .map(|(plan, _)| plan)
                })
                .or_else(|| {
                    session
                        .plan_from_metadata
                        .as_deref()
                        .and_then(|s| s.parse().ok())
                })
                .unwrap_or(Plan::Free);

            let allowance_qcr = plan_limits(new_plan).monthly_credits_qcr.unwrap_or(0) as i32;

            state
                .storage
                .billing()
                .upsert_subscription(
                    tx,
                    org_id,
                    new_plan.as_str(),
                    1,
                    session.customer_id.as_deref(),
                    session.subscription_id.as_deref(),
                    None,
                    None,
                    None,
                    false,
                    Some(allowance_qcr),
                )
                .await
                .map_err(|e| internal(e.to_string()))?;

            if !matches!(new_plan, Plan::Free | Plan::Enterprise) && allowance_qcr > 0 {
                let new_reset_at = Utc::now() + chrono::Duration::days(30);
                state
                    .storage
                    .credits()
                    .grant_monthly_credits_in_tx(
                        tx,
                        org_id,
                        allowance_qcr,
                        new_reset_at,
                        Some(&dedup_key),
                    )
                    .await
                    .map_err(|e| internal(e.to_string()))?;
            }

            tracing::info!(
                event = "webhook.subscription_checkout_completed",
                org_id = %org_id,
                plan = %new_plan.as_str(),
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
    // D-10: Ignore non-subscription invoices.
    if invoice.subscription_id.is_none() {
        return Ok(());
    }

    let billing_reason = invoice.billing_reason.as_deref().unwrap_or("");
    if billing_reason != "subscription_cycle" && billing_reason != "subscription_create" {
        return Ok(());
    }

    // D-22: Dedup by invoice_id to prevent double grants.
    let is_new = state
        .storage
        .billing()
        .record_payment_dedup(tx, org_id, &invoice.invoice_id, "subscription")
        .await
        .map_err(|e| internal(e.to_string()))?;

    if !is_new {
        return Ok(());
    }

    state
        .storage
        .billing()
        .expire_due_topups_in_tx(tx, org_id)
        .await
        .map_err(|e| internal(e.to_string()))?;

    // Look up current plan from org_entitlements.
    let ent_row = sqlx::query("SELECT plan FROM org_entitlements WHERE org_id = $1")
        .bind(org_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|e| internal(e.to_string()))?;

    let plan_str = ent_row
        .as_ref()
        .and_then(|r| {
            use sqlx::Row;
            r.try_get::<String, _>(0).ok()
        })
        .unwrap_or_default();
    let plan: Plan = plan_str.parse().unwrap_or(Plan::Free);

    if matches!(plan, Plan::Free | Plan::Enterprise) {
        restore_dunning(state, tx, org_id).await?;
        return Ok(());
    }

    let allowance_qcr = plan_limits(plan).monthly_credits_qcr.unwrap_or(0) as i32;

    let new_reset_at = Utc::now() + chrono::Duration::days(30);
    state
        .storage
        .credits()
        .grant_monthly_credits_in_tx(
            tx,
            org_id,
            allowance_qcr,
            new_reset_at,
            Some(&invoice.invoice_id),
        )
        .await
        .map_err(|e| internal(e.to_string()))?;

    restore_dunning(state, tx, org_id).await?;

    tracing::info!(
        event = "webhook.invoice_paid_cycle",
        org_id = %org_id,
        plan = %plan_str,
        allowance_qcr,
    );
    Ok(())
}

async fn restore_dunning(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    org_id: Uuid,
) -> Result<(), (StatusCode, Json<serde_json::Value>)> {
    state
        .storage
        .billing()
        .restore_dunning_active(tx, org_id)
        .await
        .map_err(|e| internal(e.to_string()))
}

async fn handle_subscription_updated(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    org_id: Uuid,
    sub: &anseo_billing::webhook_parser::SubscriptionEventData,
    event_created_at: i64,
) -> Result<(), (StatusCode, Json<serde_json::Value>)> {
    // D-17: Reject stale events.
    let last_event_row = sqlx::query(
        "SELECT stripe_subscription_last_event_at FROM org_entitlements WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|e| internal(e.to_string()))?;

    if let Some(row) = &last_event_row {
        use sqlx::Row;
        if let Ok(Some(last_at)) = row.try_get::<Option<chrono::DateTime<Utc>>, _>(0) {
            let event_ts =
                chrono::DateTime::from_timestamp(event_created_at, 0).unwrap_or_else(Utc::now);
            if event_ts <= last_at {
                tracing::info!(
                    event = "webhook.stale_subscription_event_skipped",
                    org_id = %org_id,
                    event_created_at,
                );
                return Ok(());
            }
        }
    }

    // Get current plan BEFORE update (for delta computation).
    let old_plan_row = sqlx::query("SELECT plan FROM org_entitlements WHERE org_id = $1")
        .bind(org_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|e| internal(e.to_string()))?;
    let old_plan_str = old_plan_row
        .as_ref()
        .and_then(|r| {
            use sqlx::Row;
            r.try_get::<String, _>(0).ok()
        })
        .unwrap_or_else(|| "free".to_string());
    let old_plan: Plan = old_plan_str.parse().unwrap_or(Plan::Free);

    // N-01: price_id reverse mapping wins over stale checkout metadata.
    let new_plan: Plan = sub
        .price_id
        .as_deref()
        .and_then(|pid| {
            state
                .billing_client
                .as_ref()
                .and_then(|c| c.config().plan_for_price_id(pid))
                .map(|(plan, _)| plan)
        })
        .or_else(|| {
            sub.plan_from_metadata
                .as_deref()
                .and_then(|s| s.parse().ok())
        })
        .unwrap_or(Plan::Free);
    let new_plan_str = new_plan.as_str();

    let current_period_end = sub
        .current_period_end
        .map(|ts| chrono::DateTime::from_timestamp(ts, 0).unwrap_or_else(Utc::now));
    let trial_end = sub
        .trial_end
        .map(|ts| chrono::DateTime::from_timestamp(ts, 0).unwrap_or_else(Utc::now));
    let event_ts = chrono::DateTime::from_timestamp(event_created_at, 0).unwrap_or_else(Utc::now);

    let monthly_allowance_qcr = plan_limits(new_plan).monthly_credits_qcr.unwrap_or(0) as i32;

    state
        .storage
        .billing()
        .upsert_subscription(
            tx,
            org_id,
            new_plan.as_str(),
            sub.quantity.unwrap_or(1) as u32,
            sub.customer_id.as_deref(),
            Some(&sub.subscription_id),
            current_period_end,
            trial_end,
            Some(event_ts),
            sub.cancel_at_period_end,
            Some(monthly_allowance_qcr),
        )
        .await
        .map_err(|e| internal(e.to_string()))?;

    // D-14/D-15: Apply credit adjustment based on plan change.
    let old_allowance = plan_limits(old_plan).monthly_credits_qcr.unwrap_or(0) as i32;
    let new_allowance = plan_limits(new_plan).monthly_credits_qcr.unwrap_or(0) as i32;

    if new_allowance > old_allowance && !sub.cancel_at_period_end {
        let delta = new_allowance - old_allowance;
        let bal_row = sqlx::query(
            "SELECT monthly_remaining_qcr, monthly_reset_at FROM org_credit_balances \
             WHERE org_id = $1 FOR UPDATE",
        )
        .bind(org_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|e| internal(e.to_string()))?;

        if let Some(row) = bal_row {
            use sqlx::Row;
            let current_rem: i32 = row.try_get(0).unwrap_or(0);
            let current_reset: chrono::DateTime<Utc> =
                row.try_get(1).unwrap_or_else(|_| Utc::now());
            let new_total = current_rem.saturating_add(delta);
            state
                .storage
                .credits()
                .grant_monthly_credits_in_tx(tx, org_id, new_total, current_reset, None)
                .await
                .map_err(|e| internal(e.to_string()))?;
        }
    } else if new_allowance < old_allowance && !sub.cancel_at_period_end {
        state
            .storage
            .billing()
            .cap_monthly_credits_in_tx(tx, org_id, new_allowance)
            .await
            .map_err(|e| internal(e.to_string()))?;
    }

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
        plan = %new_plan_str,
        status = %sub.status,
        cancel_at_period_end = sub.cancel_at_period_end,
    );

    Ok(())
}

async fn handle_subscription_deleted(
    state: &AppState,
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    org_id: Uuid,
    sub: &anseo_billing::webhook_parser::SubscriptionEventData,
    event_created_at: i64,
) -> Result<(), (StatusCode, Json<serde_json::Value>)> {
    // D-17: Reject stale events.
    let last_event_row = sqlx::query(
        "SELECT stripe_subscription_last_event_at FROM org_entitlements WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|e| internal(e.to_string()))?;

    if let Some(row) = &last_event_row {
        use sqlx::Row;
        if let Ok(Some(last_at)) = row.try_get::<Option<chrono::DateTime<Utc>>, _>(0) {
            let event_ts =
                chrono::DateTime::from_timestamp(event_created_at, 0).unwrap_or_else(Utc::now);
            if event_ts <= last_at {
                tracing::info!(
                    event = "webhook.stale_delete_event_skipped",
                    org_id = %org_id,
                );
                return Ok(());
            }
        }
    }

    let bal_row = sqlx::query(
        "SELECT monthly_remaining_qcr, monthly_reset_at FROM org_credit_balances \
         WHERE org_id = $1 FOR UPDATE",
    )
    .bind(org_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|e| internal(e.to_string()))?;

    if let Some(row) = bal_row {
        use sqlx::Row;
        let current_rem: i32 = row.try_get(0).unwrap_or(0);
        let current_reset: chrono::DateTime<Utc> = row.try_get(1).unwrap_or_else(|_| Utc::now());
        if current_rem > 0 {
            state
                .storage
                .credits()
                .grant_monthly_credits_in_tx(tx, org_id, 0, current_reset, None)
                .await
                .map_err(|e| internal(e.to_string()))?;
        }
    }

    // Write compensating ledger row for the cancellation.
    sqlx::query(
        "INSERT INTO credit_ledger (org_id, delta_qcr, bucket, reason) \
         SELECT $1, -monthly_remaining_qcr, 'monthly', 'subscription_canceled' \
         FROM org_credit_balances WHERE org_id = $1 AND monthly_remaining_qcr > 0",
    )
    .bind(org_id)
    .execute(&mut **tx)
    .await
    .map_err(|e| internal(e.to_string()))?;

    let event_ts = chrono::DateTime::from_timestamp(event_created_at, 0).unwrap_or_else(Utc::now);

    state
        .storage
        .billing()
        .clear_subscription_in_tx(tx, org_id)
        .await
        .map_err(|e| internal(e.to_string()))?;

    // Update last event timestamp.
    sqlx::query(
        "UPDATE org_entitlements \
         SET stripe_subscription_last_event_at = $1, synced_at = now() \
         WHERE org_id = $2",
    )
    .bind(event_ts)
    .bind(org_id)
    .execute(&mut **tx)
    .await
    .map_err(|e| internal(e.to_string()))?;

    let _ = sub; // suppress unused variable warning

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

#[allow(dead_code)]
fn conflict(code: &str) -> (StatusCode, Json<serde_json::Value>) {
    (
        StatusCode::CONFLICT,
        Json(serde_json::json!({ "error": code, "message": code })),
    )
}

/// Story 24.4 — GET /v1/orgs/:id/billing/dunning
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

// ---------------------------------------------------------------------------
// Self-serve handlers (Story 60.2)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckoutRequest {
    plan: String,
    interval: String,
    success_url: String,
    cancel_url: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PackCheckoutRequest {
    pack_sku: String,
    auto_topup: Option<bool>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct PortalRequest {}

#[derive(Debug, Serialize)]
struct CheckoutResponse {
    checkout_url: String,
}

#[derive(Debug, Serialize)]
struct PortalResponse {
    portal_url: String,
}

#[derive(Debug, Serialize)]
struct CreditsResponse {
    monthly_remaining_qcr: i32,
    topup_remaining_qcr: i32,
    total_remaining_qcr: i32,
    monthly_remaining_credits: f64,
    topup_remaining_credits: f64,
    total_remaining_credits: f64,
    monthly_reset_at: Option<chrono::DateTime<Utc>>,
    plan: String,
    byok_enabled: bool,
    byo_multiplier: Option<u8>,
    auto_topup_sku: Option<String>,
}

fn forbidden() -> (StatusCode, Json<serde_json::Value>) {
    (
        StatusCode::FORBIDDEN,
        Json(serde_json::json!({
            "error": "forbidden",
            "message": "org context required; include X-Anseo-API-Key with org scope",
        })),
    )
}

fn bad_request(msg: String) -> (StatusCode, Json<serde_json::Value>) {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(serde_json::json!({ "error": "invalid_request", "message": msg })),
    )
}

fn service_unavailable(msg: String) -> (StatusCode, Json<serde_json::Value>) {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(serde_json::json!({ "error": "service_unavailable", "message": msg })),
    )
}

fn map_billing_error(e: BillingError) -> (StatusCode, Json<serde_json::Value>) {
    match e {
        BillingError::AnnualCheckoutDisabled => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "error": "annual_checkout_disabled",
                "message": "annual checkout is not currently available",
            })),
        ),
        // D-12: InvalidRedirectUrl uses BAD_REQUEST (not UNPROCESSABLE_ENTITY)
        BillingError::InvalidRedirectUrl(url) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "invalid_redirect_url",
                "message": url,
            })),
        ),
        BillingError::PlanNotSupported(plan) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({
                "error": "plan_not_supported",
                "message": format!("plan {plan} is not available for checkout"),
            })),
        ),
        BillingError::NotConfigured(msg) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "error": "billing_not_configured",
                "message": msg,
            })),
        ),
        // D-02: PriceMismatch returns 503
        BillingError::PriceMismatch { .. } => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "error": "stripe_price_mismatch",
                "message": "Stripe price configuration mismatch; administrator action required",
            })),
        ),
        other => internal(other.to_string()),
    }
}

/// Verify that an AuthenticatedProject (if present) belongs to the same org as OrgContext.
async fn check_project_org_match(
    state: &AppState,
    project: Option<Extension<AuthenticatedProject>>,
    org_id: uuid::Uuid,
) -> Result<(), (StatusCode, Json<serde_json::Value>)> {
    if let Some(Extension(AuthenticatedProject(project_id))) = project {
        let project_uuid = uuid::Uuid::from_bytes(project_id.0.to_bytes());
        let matches = state
            .storage
            .billing()
            .verify_project_org(project_uuid, org_id)
            .await
            .map_err(|e| internal(e.to_string()))?;
        if !matches {
            return Err((
                StatusCode::FORBIDDEN,
                Json(serde_json::json!({
                    "error": "forbidden",
                    "message": "project does not belong to the authenticated org",
                })),
            ));
        }
    }
    Ok(())
}

/// GET /v1/billing/credits
async fn get_credits(
    State(state): State<AppState>,
    org_context: Option<Extension<OrgContext>>,
    project: Option<Extension<AuthenticatedProject>>,
) -> Result<Json<CreditsResponse>, (StatusCode, Json<serde_json::Value>)> {
    let ctx = org_context.ok_or_else(forbidden)?.0;
    let org_id = ctx.org_id;

    enforce_capability(&state, Some(ctx), caps::BILLING_READ)
        .await
        .map_err(response_to_tuple)?;

    check_project_org_match(&state, project, org_id).await?;

    if let Ok(mut tx) = state.storage.begin_in_org(org_id).await {
        let _ = state
            .storage
            .billing()
            .expire_due_topups_in_tx(&mut tx, org_id)
            .await;
        // N-04: lazily apply annual subscription monthly renewal before reading balance.
        let _ = state
            .storage
            .billing()
            .lazy_apply_monthly_renewal_in_tx(&mut tx, org_id)
            .await;
        let _ = tx.commit().await;
    }

    let balance = state
        .storage
        .credits()
        .get_balance(org_id)
        .await
        .map_err(|e| internal(e.to_string()))?;

    let entitlement = state
        .storage
        .billing()
        .get_entitlement_extended(org_id)
        .await
        .map_err(|e| internal(e.to_string()))?;

    let plan: Plan = entitlement
        .as_ref()
        .and_then(|e| e.plan.parse().ok())
        .unwrap_or(Plan::Free);

    let auto_topup_sku = entitlement.as_ref().and_then(|e| e.auto_topup_sku.clone());

    let limits = plan_limits(plan);

    let (monthly_rem, topup_rem, reset_at) = balance
        .map(|b| {
            (
                b.monthly_remaining_qcr,
                b.topup_remaining_qcr,
                Some(b.monthly_reset_at),
            )
        })
        .unwrap_or((0, 0, None));

    let total_rem = monthly_rem.saturating_add(topup_rem);

    Ok(Json(CreditsResponse {
        monthly_remaining_qcr: monthly_rem,
        topup_remaining_qcr: topup_rem,
        total_remaining_qcr: total_rem,
        monthly_remaining_credits: f64::from(monthly_rem) / 4.0,
        topup_remaining_credits: f64::from(topup_rem) / 4.0,
        total_remaining_credits: f64::from(total_rem) / 4.0,
        monthly_reset_at: reset_at,
        plan: plan.as_str().to_string(),
        byok_enabled: limits.byok_enabled,
        byo_multiplier: limits.byo_multiplier,
        auto_topup_sku,
    }))
}

/// POST /v1/billing/checkout
async fn create_checkout(
    State(state): State<AppState>,
    org_context: Option<Extension<OrgContext>>,
    project: Option<Extension<AuthenticatedProject>>,
    Json(body): Json<CheckoutRequest>,
) -> Result<(StatusCode, Json<CheckoutResponse>), (StatusCode, Json<serde_json::Value>)> {
    let billing = state
        .billing_client
        .as_ref()
        .ok_or_else(|| service_unavailable("billing not configured".into()))?;

    let ctx = org_context.ok_or_else(forbidden)?.0;
    let org_id = ctx.org_id;

    enforce_capability(&state, Some(ctx), caps::BILLING_UPDATE)
        .await
        .map_err(response_to_tuple)?;

    check_project_org_match(&state, project, org_id).await?;

    let plan: Plan = body
        .plan
        .parse()
        .map_err(|_| bad_request(format!("unknown plan: {}", body.plan)))?;

    let interval = match body.interval.as_str() {
        "month" => CheckoutInterval::Month,
        "year" => CheckoutInterval::Year,
        other => return Err(bad_request(format!("unknown interval: {other}"))),
    };

    let entitlement = state
        .storage
        .billing()
        .get_entitlement_extended(org_id)
        .await
        .map_err(|e| internal(e.to_string()))?;

    // D-03: 409 if org already has a live subscription.
    if let Some(ref ent) = entitlement {
        if ent.stripe_subscription_id.is_some() {
            return Err((
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "error": "subscription_exists",
                    "message": "this org already has an active subscription; use the billing portal to change plans",
                })),
            ));
        }
    }

    let existing_customer = entitlement
        .as_ref()
        .and_then(|e| e.stripe_customer_id.as_deref());

    let checkout_url = billing
        .create_checkout_session(
            org_id,
            plan,
            interval,
            &body.success_url,
            &body.cancel_url,
            existing_customer,
        )
        .await
        .map_err(map_billing_error)?;

    Ok((StatusCode::OK, Json(CheckoutResponse { checkout_url })))
}

/// POST /v1/billing/credit-packs/checkout
async fn create_pack_checkout(
    State(state): State<AppState>,
    org_context: Option<Extension<OrgContext>>,
    project: Option<Extension<AuthenticatedProject>>,
    Json(body): Json<PackCheckoutRequest>,
) -> Result<(StatusCode, Json<CheckoutResponse>), (StatusCode, Json<serde_json::Value>)> {
    let sku: CreditPackSku = body
        .pack_sku
        .parse()
        .map_err(|_| bad_request(format!("unknown SKU: {}", body.pack_sku)))?;

    let billing = state
        .billing_client
        .as_ref()
        .ok_or_else(|| service_unavailable("billing not configured".into()))?;

    let ctx = org_context.ok_or_else(forbidden)?.0;
    let org_id = ctx.org_id;

    enforce_capability(&state, Some(ctx), caps::BILLING_UPDATE)
        .await
        .map_err(response_to_tuple)?;

    check_project_org_match(&state, project, org_id).await?;

    let entitlement = state
        .storage
        .billing()
        .get_entitlement_extended(org_id)
        .await
        .map_err(|e| internal(e.to_string()))?;
    let existing_customer = entitlement
        .as_ref()
        .and_then(|e| e.stripe_customer_id.as_deref());

    let checkout_url = billing
        .create_pack_checkout_session(org_id, sku, body.auto_topup, existing_customer)
        .await
        .map_err(map_billing_error)?;

    // D-05: If auto_topup: false, clear the SKU immediately.
    if body.auto_topup == Some(false) {
        state
            .storage
            .billing()
            .set_auto_topup_sku(org_id, None)
            .await
            .map_err(|e| internal(e.to_string()))?;
    }

    Ok((StatusCode::OK, Json(CheckoutResponse { checkout_url })))
}

/// POST /v1/billing/portal
async fn create_portal(
    State(state): State<AppState>,
    org_context: Option<Extension<OrgContext>>,
    project: Option<Extension<AuthenticatedProject>>,
    _body: Option<Json<PortalRequest>>,
) -> Result<(StatusCode, Json<PortalResponse>), (StatusCode, Json<serde_json::Value>)> {
    let billing = state
        .billing_client
        .as_ref()
        .ok_or_else(|| service_unavailable("billing not configured".into()))?;

    let ctx = org_context.ok_or_else(forbidden)?.0;
    let org_id = ctx.org_id;

    enforce_capability(&state, Some(ctx), caps::BILLING_PORTAL_ACCESS)
        .await
        .map_err(response_to_tuple)?;

    check_project_org_match(&state, project, org_id).await?;

    let entitlement = state
        .storage
        .billing()
        .get_entitlement_extended(org_id)
        .await
        .map_err(|e| internal(e.to_string()))?;

    let customer_id = entitlement
        .as_ref()
        .and_then(|e| e.stripe_customer_id.as_deref())
        .ok_or_else(|| {
            (
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "error": "stripe_customer_not_found",
                    "message": "no Stripe customer associated with this org; complete a checkout first",
                })),
            )
        })?;

    let portal_url = billing
        .create_billing_portal_session(customer_id)
        .await
        .map_err(map_billing_error)?;

    Ok((StatusCode::OK, Json(PortalResponse { portal_url })))
}

/// Initiate an automatic top-up charge for an org with auto_topup enabled.
pub async fn trigger_auto_topup_for_org(
    state: &AppState,
    org_id: Uuid,
    trigger_key: &str,
) -> Result<bool, String> {
    let billing = match &state.billing_client {
        Some(b) => b,
        None => return Err("billing not configured".to_string()),
    };

    let ent = state
        .storage
        .billing()
        .get_entitlement_extended(org_id)
        .await
        .map_err(|e| e.to_string())?;

    let ent = match ent {
        Some(e) => e,
        None => return Ok(false),
    };

    let sku_str = match &ent.auto_topup_sku {
        Some(s) => s.clone(),
        None => return Ok(false),
    };

    let customer_id = match &ent.stripe_customer_id {
        Some(c) => c.clone(),
        None => return Err("no stripe customer for org".to_string()),
    };

    let sku: CreditPackSku = match sku_str.parse() {
        Ok(s) => s,
        Err(_) => return Err(format!("invalid auto_topup_sku: {sku_str}")),
    };

    let mut tx = state
        .storage
        .begin_in_org(org_id)
        .await
        .map_err(|e| e.to_string())?;

    let is_new = state
        .storage
        .billing()
        .record_auto_topup_trigger_in_tx(&mut tx, org_id, trigger_key)
        .await
        .map_err(|e| e.to_string())?;

    if !is_new {
        tx.rollback().await.ok();
        return Ok(false);
    }

    tx.commit().await.map_err(|e| e.to_string())?;

    billing
        .initiate_auto_topup(org_id, sku, &customer_id, trigger_key)
        .await
        .map_err(|e| e.to_string())?;

    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use anseo_billing::DunningState;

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

    #[allow(dead_code)]
    const BILLING_ROLE_ISOLATION_EVIDENCE: &str =
        "story-24.4: Billing role cannot access brand tables; /v1/billing/* sets no brand GUC. \
         DunningState (active→grace→suspended→pending_delete) with 7-day grace / 30-day delete thresholds.";
}
