//! Story 60.2 — self-serve Stripe Checkout, portal, and credit balance.
//!
//! Billing role isolation invariant: none of the handlers in this module
//! read or write brand tables or set brand GUC. The Billing role can only
//! access `/v1/billing/*`; it has zero brand-data capability.

use anseo_billing::{plan_limits, BillingError, CheckoutInterval, CreditPackSku, Plan};
use anseo_core::access::caps;
use axum::extract::{Extension, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::middleware::authz::RequiredCapability;
use crate::middleware::org_guc::OrgContext;
use crate::AppState;

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

/// Mounts the customer-facing billing API under `/billing/*`.
///
/// Applied layers (applied last = outermost = runs first):
///   `require_api_key` → `populate_caller` → `check_authz` → handler
///
/// No `project_header_guard` — billing is org-scoped, not project-scoped.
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

// ---------------------------------------------------------------------------
// Request / response types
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
    /// Convenience alias: QCR / 4 expressed as credits (one credit = 4 QCR).
    monthly_remaining_credits: f64,
    topup_remaining_credits: f64,
    total_remaining_credits: f64,
    monthly_reset_at: Option<chrono::DateTime<Utc>>,
    plan: String,
    byok_enabled: bool,
    byo_multiplier: Option<u8>,
    auto_topup_sku: Option<String>,
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// GET /v1/billing/credits
///
/// Returns the current credit balance and plan limits for the authenticated org.
/// Lazily expires due top-up allocations before returning.
async fn get_credits(
    State(state): State<AppState>,
    org_context: Option<Extension<OrgContext>>,
) -> Result<Json<CreditsResponse>, (StatusCode, Json<serde_json::Value>)> {
    let ctx = org_context.ok_or_else(forbidden)?.0;
    let org_id = ctx.org_id;

    // Lazily expire due top-ups (best-effort).
    if let Ok(mut tx) = state.storage.begin_in_org(org_id).await {
        let _ = state
            .storage
            .billing()
            .expire_due_topups_in_tx(&mut tx, org_id)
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
///
/// Creates a Stripe Checkout Session for a subscription upgrade.
async fn create_checkout(
    State(state): State<AppState>,
    org_context: Option<Extension<OrgContext>>,
    Json(body): Json<CheckoutRequest>,
) -> Result<(StatusCode, Json<CheckoutResponse>), (StatusCode, Json<serde_json::Value>)> {
    // Check billing client before any DB access so unconfigured instances
    // return 503 immediately.
    let billing = state
        .billing_client
        .as_ref()
        .ok_or_else(|| service_unavailable("billing not configured".into()))?;

    let ctx = org_context.ok_or_else(forbidden)?.0;
    let org_id = ctx.org_id;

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
///
/// Creates a Stripe Checkout Session for a one-time credit pack purchase.
async fn create_pack_checkout(
    State(state): State<AppState>,
    org_context: Option<Extension<OrgContext>>,
    Json(body): Json<PackCheckoutRequest>,
) -> Result<(StatusCode, Json<CheckoutResponse>), (StatusCode, Json<serde_json::Value>)> {
    // Validate SKU before billing-client / org-context checks so callers
    // get a 422 for bad input regardless of whether billing is configured.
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

    Ok((StatusCode::OK, Json(CheckoutResponse { checkout_url })))
}

/// POST /v1/billing/portal
///
/// Creates a Stripe Billing Portal session for the authenticated org.
/// The return URL is taken from `BILLING_PORTAL_RETURN_URL` (not the request body).
async fn create_portal(
    State(state): State<AppState>,
    org_context: Option<Extension<OrgContext>>,
    _body: Option<Json<PortalRequest>>,
) -> Result<(StatusCode, Json<PortalResponse>), (StatusCode, Json<serde_json::Value>)> {
    let billing = state
        .billing_client
        .as_ref()
        .ok_or_else(|| service_unavailable("billing not configured".into()))?;

    let ctx = org_context.ok_or_else(forbidden)?.0;
    let org_id = ctx.org_id;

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

// ---------------------------------------------------------------------------
// Error helpers
// ---------------------------------------------------------------------------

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

fn internal(msg: String) -> (StatusCode, Json<serde_json::Value>) {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({
            "error": "internal_error",
            "message": msg,
        })),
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
        BillingError::InvalidRedirectUrl(url) => (
            StatusCode::UNPROCESSABLE_ENTITY,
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
        other => internal(other.to_string()),
    }
}
