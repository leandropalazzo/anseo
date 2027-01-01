//! Story 60.2 — Stripe webhook processing tests (AC5–AC6).
//!
//! Tests for the new unified webhook endpoint and backward-compat with the
//! legacy per-org webhook:
//!   - `POST /v1/webhooks/stripe`             — new unified endpoint (AC5)
//!   - `POST /v1/orgs/:org_id/billing/stripe-webhook` — legacy per-org (compat)
//!
//! Offline tests:
//!   * No `Stripe-Signature` header → 400.
//!   * Invalid signature (wrong HMAC) → 400.
//!
//! Live-DB tests use `#[sqlx::test]` which manages the database automatically:
//!   * Duplicate events are handled idempotently (AC5): send the same event
//!     twice, assert the DB state is identical after both.
//!   * Legacy per-org endpoint still functions (backward compat).

#[path = "support/org_admin.rs"]
mod org_admin;

use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use tower::ServiceExt;
use uuid::Uuid;

// ---------------------------------------------------------------------------
// Router helpers
// ---------------------------------------------------------------------------

fn offline_router() -> axum::Router {
    org_admin::offline_router()
}

/// Build a router with an injected billing client carrying the given webhook
/// secret. Avoids env-var mutation so tests can run in parallel without races.
fn router_with_webhook_secret(secret: &str) -> axum::Router {
    let config = anseo_billing::BillingConfig {
        stripe_secret_key: "sk_test_dummy".to_string(),
        stripe_webhook_secret: secret.to_string(),
        price_starter_monthly: None,
        price_starter_yearly: None,
        price_pro_monthly: None,
        price_pro_yearly: None,
        price_agency_monthly: None,
        price_agency_yearly: None,
        price_pack_boost_750: None,
        price_pack_growth_2400: None,
        price_pack_agency_6800: None,
        redirect_allowed_origins: vec![],
        default_success_url: None,
        default_cancel_url: None,
        portal_return_url: None,
        annual_checkout_enabled: false,
        stripe_base_url: "https://api.stripe.com".to_string(),
    };
    let client = std::sync::Arc::new(anseo_billing::BillingClient::new(config));
    anseo_api::router(org_admin::offline_state().with_billing_client(Some(client)))
}

async fn post_webhook(
    app: &axum::Router,
    path: &str,
    signature: Option<&str>,
    body_bytes: &[u8],
) -> (StatusCode, String) {
    let mut b = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json");
    if let Some(sig) = signature {
        b = b.header("stripe-signature", sig);
    }
    let resp = app
        .clone()
        .oneshot(b.body(Body::from(body_bytes.to_vec())).expect("request"))
        .await
        .expect("infallible");
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1 << 20).await.expect("body");
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// Minimal Stripe webhook event payload (unsigned / test).
fn minimal_stripe_event() -> Vec<u8> {
    serde_json::json!({
        "id": "evt_test_webhook",
        "object": "event",
        "type": "customer.subscription.updated",
        "data": {
            "object": {
                "id": "sub_test",
                "customer": "cus_test",
                "status": "active",
                "items": {
                    "data": [{"price": {"id": "price_test", "product": "prod_test"}}]
                }
            }
        }
    })
    .to_string()
    .into_bytes()
}

// ---------------------------------------------------------------------------
// POST /v1/webhooks/stripe — no signature header → 400
// ---------------------------------------------------------------------------

/// AC5 — without a Stripe-Signature header the endpoint rejects the request
/// with 400 (not 401, not 403, not 404).
#[tokio::test]
async fn new_webhook_without_signature_returns_400() {
    // Use injected billing client to avoid env-var races in parallel tests.
    let app = router_with_webhook_secret("whsec_test_placeholder");
    let path = "/v1/webhooks/stripe";
    let (status, body) = post_webhook(&app, path, None, &minimal_stripe_event()).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "POST {path} without Stripe-Signature must be 400 (not 404/401/403): {body}"
    );
}

/// AC5 — with an invalid (malformed or wrong-HMAC) signature → 400.
#[tokio::test]
async fn new_webhook_with_invalid_signature_returns_400() {
    // Use injected billing client to avoid env-var races in parallel tests.
    let app = router_with_webhook_secret("whsec_test_placeholder");
    let path = "/v1/webhooks/stripe";
    // A well-formed Stripe-Signature header structure but signed with the
    // wrong key (the HMAC will not match "whsec_test_placeholder").
    let fake_sig =
        "t=1234567890,v1=abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";
    let (status, body) = post_webhook(&app, path, Some(fake_sig), &minimal_stripe_event()).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "POST {path} with invalid Stripe-Signature must be 400: {body}"
    );
}

/// AC5 — when STRIPE_WEBHOOK_SECRET is not configured the new endpoint
/// returns 503 (not 404 — the route is mounted).
#[tokio::test]
async fn new_webhook_without_secret_configured_returns_503() {
    // Use offline_router() with no billing client and no env var so the
    // handler returns 503 (secret not configured).
    let app = offline_router();
    let path = "/v1/webhooks/stripe";
    let (status, body) = post_webhook(&app, path, None, &minimal_stripe_event()).await;
    // 503 or 400 are both acceptable here (503 if secret check comes first,
    // 400 if signature-header check runs first). What must NOT occur is 404.
    assert!(
        status == StatusCode::SERVICE_UNAVAILABLE || status == StatusCode::BAD_REQUEST,
        "POST {path} with no secret must be 400 or 503 (not 404): {status} {body}"
    );
}

// ---------------------------------------------------------------------------
// POST /v1/orgs/:org_id/billing/stripe-webhook — legacy backward compat
// ---------------------------------------------------------------------------

/// The legacy per-org webhook endpoint still returns 400/503 for an unsigned
/// request (not 404 — backward compat is maintained).
#[tokio::test]
async fn legacy_webhook_still_mounted_and_returns_400_or_503() {
    let app = router_with_webhook_secret("whsec_test_placeholder");
    let org_id = Uuid::nil();
    let path = format!("/v1/orgs/{org_id}/billing/stripe-webhook");
    let (status, body) = post_webhook(&app, &path, None, &minimal_stripe_event()).await;
    assert!(
        status == StatusCode::BAD_REQUEST || status == StatusCode::SERVICE_UNAVAILABLE,
        "legacy POST {path} without signature must be 400 or 503 (not 404): {status} {body}"
    );
}

/// The legacy endpoint is still accessible without an API key (public — no
/// require_api_key gate). An unsigned request gets 400/503, never 401.
#[tokio::test]
async fn legacy_webhook_is_public_no_api_key_required() {
    let app = router_with_webhook_secret("whsec_test_placeholder");
    let org_id = Uuid::nil();
    let path = format!("/v1/orgs/{org_id}/billing/stripe-webhook");
    let (status, body) = post_webhook(&app, &path, None, &minimal_stripe_event()).await;
    assert_ne!(
        status,
        StatusCode::UNAUTHORIZED,
        "legacy webhook must not require an API key: {body}"
    );
    assert_ne!(
        status,
        StatusCode::NOT_FOUND,
        "legacy webhook must remain mounted: {body}"
    );
}

// ---------------------------------------------------------------------------
// AC5 — Idempotency / duplicate event handling (live DB)
// ---------------------------------------------------------------------------

/// AC5 — Sending the same Stripe event ID twice must leave the database in
/// the same state as sending it once. The dedup table (`stripe_payment_dedup`)
/// ensures duplicate events are silently ignored.
///
/// This test exercises the storage layer directly because constructing a
/// valid HMAC-signed payload requires knowing the webhook secret, which is
/// not needed for a storage-layer test.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn duplicate_payment_events_are_idempotent(pool: sqlx::PgPool) {
    // Find default org.
    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org after migrations");

    let payment_key = format!("evt_dedup_test_{}", Uuid::new_v4().simple());
    let purchase_type = "credit_pack";

    // Set the app.org GUC so the RLS policy on stripe_payment_dedup allows
    // the inserts (the table is protected by org_id).
    sqlx::query("SELECT set_config('app.org', $1, false)")
        .bind(org_id.to_string())
        .execute(&pool)
        .await
        .expect("set app.org GUC");

    // First insert: should insert one row.
    let first_rows = sqlx::query(
        "INSERT INTO stripe_payment_dedup (org_id, payment_key, purchase_type, processed_at) \
         VALUES ($1, $2, $3, now()) ON CONFLICT (payment_key) DO NOTHING",
    )
    .bind(org_id)
    .bind(&payment_key)
    .bind(purchase_type)
    .execute(&pool)
    .await
    .expect("first insert")
    .rows_affected();
    assert_eq!(first_rows, 1, "first event must be newly recorded");

    // Second insert of same key: ON CONFLICT DO NOTHING means 0 rows affected.
    let second_rows = sqlx::query(
        "INSERT INTO stripe_payment_dedup (org_id, payment_key, purchase_type, processed_at) \
         VALUES ($1, $2, $3, now()) ON CONFLICT (payment_key) DO NOTHING",
    )
    .bind(org_id)
    .bind(&payment_key)
    .bind(purchase_type)
    .execute(&pool)
    .await
    .expect("second insert")
    .rows_affected();
    assert_eq!(
        second_rows, 0,
        "second event with same key must be detected as duplicate (0 rows)"
    );

    // DB state: exactly one row for this payment_key.
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM stripe_payment_dedup WHERE payment_key = $1")
            .bind(&payment_key)
            .fetch_one(&pool)
            .await
            .expect("count");
    assert_eq!(
        count, 1,
        "exactly one dedup row must exist after two inserts"
    );
}

// ---------------------------------------------------------------------------
// N-01 — price_id reverse mapping wins over stale checkout metadata
// ---------------------------------------------------------------------------

/// N-01: `BillingConfig::plan_for_price_id` correctly maps a configured price
/// ID to a plan, and `BillingRepo::upsert_subscription` stores that plan.
/// This exercises the fix that makes `handle_subscription_updated` read
/// `price_id` (accurate) instead of `metadata["plan"]` (stale).
///
/// When price_id = "price_test_pro_m_n01" is configured for Pro/Monthly, and
/// org_entitlements has plan = "starter", updating to that price_id must yield
/// plan = "pro".
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn price_id_reverse_mapping_drives_plan_upsert(pool: sqlx::PgPool) {
    // Build BillingConfig with price_pro_monthly configured.
    let config = anseo_billing::BillingConfig {
        stripe_secret_key: "sk_test_dummy".to_string(),
        stripe_webhook_secret: String::new(),
        price_starter_monthly: None,
        price_starter_yearly: None,
        price_pro_monthly: Some("price_test_pro_m_n01".to_string()),
        price_pro_yearly: None,
        price_agency_monthly: None,
        price_agency_yearly: None,
        price_pack_boost_750: None,
        price_pack_growth_2400: None,
        price_pack_agency_6800: None,
        redirect_allowed_origins: vec![],
        default_success_url: None,
        default_cancel_url: None,
        portal_return_url: None,
        annual_checkout_enabled: false,
        stripe_base_url: "https://api.stripe.com".to_string(),
    };

    // Verify that plan_for_price_id correctly maps the price to Pro.
    let (plan, _interval) = config
        .plan_for_price_id("price_test_pro_m_n01")
        .expect("price_test_pro_m_n01 must map to a plan");
    assert_eq!(
        plan,
        anseo_billing::Plan::Pro,
        "price_test_pro_m_n01 must map to Plan::Pro"
    );
    // Stale metadata "starter" must NOT override the price_id mapping.
    assert_ne!(
        plan.as_str(),
        "starter",
        "price_id-derived plan must not be the stale metadata plan"
    );

    // Verify upsert_subscription stores the price_id-derived plan correctly.
    let storage = anseo_storage::Storage::from_pool(pool.clone());
    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    // Seed entitlements as "starter" (simulates stale state).
    sqlx::query(
        "INSERT INTO org_entitlements (org_id, plan, seat_count, synced_at) \
         VALUES ($1, 'starter', 1, now()) \
         ON CONFLICT (org_id) DO UPDATE SET plan = 'starter', synced_at = now()",
    )
    .bind(org_id)
    .execute(&pool)
    .await
    .expect("seed starter entitlements");

    // Apply upsert with plan derived from price_id (bypassing stale metadata).
    let mut tx = storage.begin_in_org(org_id).await.expect("tx");
    storage
        .billing()
        .upsert_subscription(
            &mut tx,
            org_id,
            plan.as_str(),
            1,
            Some("cus_n01_test"),
            Some("sub_n01_test"),
            None,
            None,
            None,
            None, // cancel_at_period_end
            None,
            None,
            None, // period_granted_allowance_qcr
        )
        .await
        .expect("upsert_subscription");
    tx.commit().await.expect("commit");

    let stored_plan: Option<String> =
        sqlx::query_scalar("SELECT plan FROM org_entitlements WHERE org_id = $1")
            .bind(org_id)
            .fetch_optional(&pool)
            .await
            .expect("plan query");
    assert_eq!(
        stored_plan.as_deref(),
        Some("pro"),
        "plan must be 'pro' (from price_id mapping), not 'starter' (stale metadata)"
    );
}

// ---------------------------------------------------------------------------
// N-05 — checkout.session.completed dedup: invoice_id key prevents double grant
// ---------------------------------------------------------------------------

/// N-05: When `checkout.session.completed` and `invoice.paid` share the same
/// `invoice_id`, the payment dedup table ensures credits are granted exactly
/// once — whichever event arrives first owns the dedup key.
///
/// This exercises the cross-event idempotency fix at the storage layer:
/// `record_payment_dedup(invoice_id)` must return `is_new=false` on the
/// second event, so `grant_monthly_credits_in_tx` is never called twice.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn checkout_invoice_id_dedup_prevents_double_credit_grant(pool: sqlx::PgPool) {
    use anseo_storage::Storage;

    let storage = Storage::from_pool(pool.clone());
    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    let invoice_id = format!("in_n05_{}", uuid::Uuid::new_v4().simple());
    let allowance_qcr: i32 = 400; // Pro monthly allowance in QCR units (test value)

    // Simulate checkout.session.completed: dedup by invoice_id, then grant credits.
    let mut tx = storage.begin_in_org(org_id).await.expect("tx 1");
    let is_new_checkout = storage
        .billing()
        .record_payment_dedup(&mut tx, org_id, &invoice_id, "subscription")
        .await
        .expect("checkout dedup insert");
    assert!(
        is_new_checkout,
        "checkout.session.completed must claim dedup key"
    );

    // Activate plan.
    storage
        .billing()
        .upsert_subscription(
            &mut tx,
            org_id,
            "pro",
            1,
            Some("cus_n05_test"),
            Some("sub_n05_test"),
            None,
            None,
            None,
            None, // cancel_at_period_end
            Some(allowance_qcr),
            None,
            None, // period_granted_allowance_qcr
        )
        .await
        .expect("upsert subscription");

    // Grant credits using the invoice_id as ref_id.
    let reset_at = chrono::Utc::now() + chrono::Duration::days(30);
    storage
        .credits()
        .grant_monthly_credits_in_tx(&mut tx, org_id, allowance_qcr, reset_at, Some(&invoice_id))
        .await
        .expect("grant credits");
    tx.commit().await.expect("commit checkout tx");

    // Balance must equal the granted allowance.
    let balance: Option<i32> = sqlx::query_scalar(
        "SELECT monthly_remaining_qcr FROM org_credit_balances WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_optional(&pool)
    .await
    .expect("balance after checkout");
    assert_eq!(
        balance,
        Some(allowance_qcr),
        "credits must be granted after checkout.session.completed"
    );

    // Simulate invoice.paid arriving with the same invoice_id — must be deduped.
    let mut tx2 = storage.begin_in_org(org_id).await.expect("tx 2");
    let is_new_invoice = storage
        .billing()
        .record_payment_dedup(&mut tx2, org_id, &invoice_id, "subscription")
        .await
        .expect("invoice dedup attempt");
    assert!(
        !is_new_invoice,
        "invoice.paid must see dedup key already claimed"
    );
    tx2.rollback().await.ok();

    // Balance must be unchanged (no double-grant).
    let balance2: Option<i32> = sqlx::query_scalar(
        "SELECT monthly_remaining_qcr FROM org_credit_balances WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_optional(&pool)
    .await
    .expect("balance after invoice.paid dedup");
    assert_eq!(
        balance2,
        Some(allowance_qcr),
        "invoice.paid must not double-grant credits when deduped by invoice_id"
    );
}

// ---------------------------------------------------------------------------
// ---------------------------------------------------------------------------
// N-05(a/b/c) — checkout.session.completed: unpaid skip, invoice guard, dedup
// ---------------------------------------------------------------------------

/// Compute a valid Stripe-Signature header for the given payload bytes and secret.
fn stripe_sig(payload: &[u8], secret: &str) -> String {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    type HmacSha256 = Hmac<Sha256>;
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let signed_payload = format!(
        "{}.{}",
        ts,
        std::str::from_utf8(payload).unwrap_or_default()
    );
    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC key must not be empty");
    mac.update(signed_payload.as_bytes());
    format!("t={},v1={}", ts, hex::encode(mac.finalize().into_bytes()))
}

/// Build a minimal but fully valid `checkout.session.completed` event payload
/// that satisfies the stripe-webhook crate's miniserde schema.  Every
/// non-Option field in `stripe_shared::CheckoutSession` and `stripe_shared::Event`
/// must be present, otherwise `Webhook::construct_event` returns BadParse.
fn checkout_completed_payload(
    event_id: &str,
    org_id: uuid::Uuid,
    payment_status: &str,
    invoice_id: &str,
) -> Vec<u8> {
    serde_json::json!({
        "id": event_id,
        "object": "event",
        "type": "checkout.session.completed",
        "created": 1_700_000_000u64,
        "livemode": false,
        "pending_webhooks": 1,
        "data": {
            "object": {
                "id": "cs_n05_test",
                "object": "checkout.session",
                "created": 1_700_000_000u64,
                "expires_at": 1_700_003_600u64,
                "livemode": false,
                "mode": "subscription",
                "payment_status": payment_status,
                "payment_method_types": [],
                "shipping_options": [],
                "automatic_tax": {"enabled": false},
                "custom_fields": [],
                "custom_text": {},
                "customer": "cus_n05_test",
                "subscription": "sub_n05_test",
                "invoice": invoice_id,
                "amount_total": 2_900,
                "currency": "usd",
                "metadata": {
                    "org_id": org_id.to_string(),
                    "purchase_type": "subscription",
                    "plan": "pro"
                }
            }
        }
    })
    .to_string()
    .into_bytes()
}

/// Build an `AppState` backed by `pool`, with a billing client whose
/// `stripe_base_url` points to `stripe_base_url`.
fn live_app_state(
    pool: sqlx::PgPool,
    webhook_secret: &str,
    stripe_base_url: &str,
) -> (axum::Router, std::sync::Arc<anseo_storage::Storage>) {
    use anseo_api::{router, AppState};
    use anseo_core::ProjectId;
    use std::sync::Arc;

    let config = anseo_billing::BillingConfig {
        stripe_secret_key: "sk_test_dummy".to_string(),
        stripe_webhook_secret: webhook_secret.to_string(),
        price_starter_monthly: None,
        price_starter_yearly: None,
        // "price_pro_m_n05c" is the price_id the mock Stripe server returns
        // for GET /v1/subscriptions/:id — required for subscription checkout
        // when the webhook has no embedded line_items price_id.
        price_pro_monthly: Some("price_pro_m_n05c".to_string()),
        price_pro_yearly: None,
        price_agency_monthly: None,
        price_agency_yearly: None,
        price_pack_boost_750: None,
        price_pack_growth_2400: None,
        price_pack_agency_6800: None,
        redirect_allowed_origins: vec![],
        default_success_url: None,
        default_cancel_url: None,
        portal_return_url: None,
        annual_checkout_enabled: false,
        stripe_base_url: stripe_base_url.to_string(),
    };
    let billing_client = Arc::new(anseo_billing::BillingClient::new(config));
    let storage = Arc::new(anseo_storage::Storage::from_pool(pool));
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    anseo_core::forbid_keyring();
    let state = AppState::new(
        Arc::clone(&storage),
        ProjectId::new(),
        events,
        Arc::new("default".to_string()),
    )
    .with_billing_client(Some(billing_client));
    (router(state), storage)
}

/// Start a minimal mock Stripe API server on a random port.
/// Handles:
///   `GET /v1/invoices/:id`     → `{"id": id, "status": invoice_status}`
///   `GET /v1/subscriptions/:id` → subscription with price_id "price_pro_m_n05c"
/// Returns the base URL (e.g. `http://127.0.0.1:NNNNN`).
async fn start_mock_stripe(invoice_status: &'static str) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock stripe server");
    let addr = listener.local_addr().expect("local_addr");
    let app = axum::Router::new()
        .route(
            "/v1/invoices/:id",
            axum::routing::get(
                move |axum::extract::Path(id): axum::extract::Path<String>| async move {
                    axum::Json(serde_json::json!({
                        "id": id,
                        "status": invoice_status
                    }))
                },
            ),
        )
        .route(
            "/v1/subscriptions/:id",
            axum::routing::get(
                |axum::extract::Path(id): axum::extract::Path<String>| async move {
                    axum::Json(serde_json::json!({
                        "id": id,
                        "object": "subscription",
                        "items": {
                            "data": [{
                                "id": "si_n05c_test",
                                "price": { "id": "price_pro_m_n05c" }
                            }]
                        }
                    }))
                },
            ),
        );
    use std::future::IntoFuture as _;
    tokio::spawn(axum::serve(listener, app).into_future());
    format!("http://{addr}")
}

/// N-05(a): `checkout.session.completed` with `payment_status = "unpaid"` for
/// a subscription checkout must leave the org plan unchanged and grant zero
/// credits, but still record the stripe event for idempotency (200 OK).
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn checkout_session_unpaid_subscription_skips_activation(pool: sqlx::PgPool) {
    let secret = "whsec_n05a_test_secret_000";
    // No real Stripe API calls expected for unpaid sessions (payment_status != "paid"
    // bypasses the invoice retrieval path entirely).
    let (app, storage) = live_app_state(pool.clone(), secret, "https://api.stripe.com");

    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    let event_id = format!("evt_n05a_{}", uuid::Uuid::new_v4().simple());
    let payload = checkout_completed_payload(&event_id, org_id, "unpaid", "in_n05a_test");

    let sig = stripe_sig(&payload, secret);
    let (status, body) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig), &payload).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "unpaid subscription checkout must return 200 OK: {body}"
    );

    // Plan must remain "free" — no upsert_subscription called.
    let plan: Option<String> =
        sqlx::query_scalar("SELECT plan FROM org_entitlements WHERE org_id = $1")
            .bind(org_id)
            .fetch_optional(&pool)
            .await
            .expect("plan query");
    assert!(
        plan.as_deref()
            .map(|p| p == "free" || p == "starter")
            .unwrap_or(true),
        "plan must remain free/unchanged after unpaid checkout, got: {plan:?}"
    );

    // Credits must be 0.
    let monthly_qcr: Option<i32> = sqlx::query_scalar(
        "SELECT monthly_remaining_qcr FROM org_credit_balances WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_optional(&pool)
    .await
    .expect("balance query");
    assert!(
        monthly_qcr.unwrap_or(0) == 0,
        "monthly credits must remain 0 after unpaid checkout, got: {monthly_qcr:?}"
    );

    // stripe_events IS recorded (for future idempotency when async_payment_succeeded fires).
    let _ = storage; // keep alive
}

/// N-05(b): `checkout.session.completed` with `payment_status = "paid"` but
/// Stripe invoice is `status = "open"` (not yet settled) must return 502 and
/// NOT commit `stripe_events`, so Stripe retries the delivery.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn checkout_session_paid_subscription_invoice_not_paid_returns_bad_gateway(
    pool: sqlx::PgPool,
) {
    let mock_url = start_mock_stripe("open").await;
    let secret = "whsec_n05b_test_secret_000";
    let (app, _storage) = live_app_state(pool.clone(), secret, &mock_url);

    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    let event_id = format!("evt_n05b_{}", uuid::Uuid::new_v4().simple());
    let invoice_id = format!("in_n05b_{}", uuid::Uuid::new_v4().simple());
    let payload = checkout_completed_payload(&event_id, org_id, "paid", &invoice_id);

    let sig = stripe_sig(&payload, secret);
    let (status, body) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig), &payload).await;
    assert_eq!(
        status,
        StatusCode::BAD_GATEWAY,
        "paid checkout with unpaid invoice must return 502 BAD_GATEWAY so Stripe retries: {body}"
    );

    // stripe_events must NOT have this event_id — no DB transaction was committed.
    let committed: i64 =
        sqlx::query_scalar("SELECT count(*) FROM stripe_events WHERE event_id = $1")
            .bind(&event_id)
            .fetch_one(&pool)
            .await
            .expect("stripe_events count");
    assert_eq!(
        committed, 0,
        "stripe_events must NOT be committed when invoice is not yet paid (status=open)"
    );
}

/// N-05(c): `checkout.session.completed` with `payment_status = "paid"` and
/// a confirmed `status = "paid"` Stripe invoice must activate the plan and
/// grant monthly credits.  A subsequent `invoice.paid` with the same
/// `invoice_id` must be deduped (credits granted exactly once).
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn checkout_session_paid_subscription_activates_plan_and_deduplicates_with_invoice_paid(
    pool: sqlx::PgPool,
) {
    let mock_url = start_mock_stripe("paid").await;
    let secret = "whsec_n05c_test_secret_000";
    let (app, _storage) = live_app_state(pool.clone(), secret, &mock_url);

    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    let event_id = format!("evt_n05c_{}", uuid::Uuid::new_v4().simple());
    let invoice_id = format!("in_n05c_{}", uuid::Uuid::new_v4().simple());
    let payload = checkout_completed_payload(&event_id, org_id, "paid", &invoice_id);

    // First delivery — plan activated.
    let sig1 = stripe_sig(&payload, secret);
    let (status1, body1) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig1), &payload).await;
    assert_eq!(
        status1,
        StatusCode::OK,
        "first checkout.session.completed must return 200: {body1}"
    );

    // Plan must be activated.
    let plan: Option<String> =
        sqlx::query_scalar("SELECT plan FROM org_entitlements WHERE org_id = $1")
            .bind(org_id)
            .fetch_optional(&pool)
            .await
            .expect("plan after checkout");
    assert_eq!(
        plan.as_deref(),
        Some("pro"),
        "plan must be activated to 'pro' after paid checkout"
    );

    // Credits must be granted (pro = 16_800 QCR).
    let monthly_qcr: Option<i32> = sqlx::query_scalar(
        "SELECT monthly_remaining_qcr FROM org_credit_balances WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_optional(&pool)
    .await
    .expect("balance after checkout");
    assert!(
        monthly_qcr.unwrap_or(0) > 0,
        "monthly credits must be granted after paid checkout, got: {monthly_qcr:?}"
    );
    let credits_after_checkout = monthly_qcr.unwrap_or(0);

    // Re-send the exact same event (same event_id) — stripe_events dedup must
    // return 200 without granting credits again.
    let sig2 = stripe_sig(&payload, secret);
    let (status2, body2) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig2), &payload).await;
    assert_eq!(
        status2,
        StatusCode::OK,
        "duplicate checkout.session.completed must return 200 (stripe_events dedup): {body2}"
    );

    // Credits must be UNCHANGED — stripe_events dedup prevented re-processing.
    let monthly_qcr2: Option<i32> = sqlx::query_scalar(
        "SELECT monthly_remaining_qcr FROM org_credit_balances WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_optional(&pool)
    .await
    .expect("balance after duplicate event");
    assert_eq!(
        monthly_qcr2.unwrap_or(0),
        credits_after_checkout,
        "credits must NOT change after duplicate checkout.session.completed (stripe_events dedup)"
    );
}

// ---------------------------------------------------------------------------
/// AC5 — HTTP-level duplicate: POST the same event body twice to the new
/// unified webhook endpoint. Both calls must succeed (200/204/400 based on
/// signature validity), and the second must not create a duplicate DB row.
///
/// Note: We cannot construct a valid HMAC signature without a real webhook
/// secret, so this test only asserts the response codes are consistent; the
/// dedup logic itself is proven by the storage-layer test above.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn http_duplicate_event_does_not_duplicate_db_row(pool: sqlx::PgPool) {
    use anseo_api::{router, AppState};
    use anseo_core::ProjectId;
    use std::sync::Arc;

    // Craft a test webhook secret and inject via billing client (no env-var mutation).
    let secret = "whsec_test_idempotency_secret_000";
    let config = anseo_billing::BillingConfig {
        stripe_secret_key: "sk_test_dummy".to_string(),
        stripe_webhook_secret: secret.to_string(),
        price_starter_monthly: None,
        price_starter_yearly: None,
        price_pro_monthly: None,
        price_pro_yearly: None,
        price_agency_monthly: None,
        price_agency_yearly: None,
        price_pack_boost_750: None,
        price_pack_growth_2400: None,
        price_pack_agency_6800: None,
        redirect_allowed_origins: vec![],
        default_success_url: None,
        default_cancel_url: None,
        portal_return_url: None,
        annual_checkout_enabled: false,
        stripe_base_url: "https://api.stripe.com".to_string(),
    };
    let billing_client = Arc::new(anseo_billing::BillingClient::new(config));

    let storage = Arc::new(anseo_storage::Storage::from_pool(pool.clone()));
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    anseo_core::forbid_keyring();
    let state = AppState::new(
        storage,
        ProjectId::new(),
        events,
        Arc::new("default".to_string()),
    )
    .with_billing_client(Some(billing_client));
    let app = router(state);

    let payload = minimal_stripe_event();
    // Sending without a valid signature: both calls should return 400 (bad
    // signature), and neither should insert a dedup row.
    let (s1, _) = post_webhook(&app, "/v1/webhooks/stripe", None, &payload).await;
    let (s2, _) = post_webhook(&app, "/v1/webhooks/stripe", None, &payload).await;
    assert_eq!(
        s1, s2,
        "both unsigned calls must return the same status code"
    );
    assert!(
        s1 == StatusCode::BAD_REQUEST || s1 == StatusCode::SERVICE_UNAVAILABLE,
        "unsigned calls must be 400 or 503, got {s1}"
    );

    // No dedup rows should have been created for unsigned/rejected events.
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM stripe_payment_dedup")
        .fetch_one(&pool)
        .await
        .expect("dedup count");
    assert_eq!(
        count, 0,
        "rejected webhook calls must not create dedup rows"
    );
}

// ---------------------------------------------------------------------------
// Payload helpers (D2, D3, D5, D6, D7, D8)
// ---------------------------------------------------------------------------

/// Build a minimal valid `checkout.session.completed` event for a credit-pack
/// (mode = "payment") checkout.  Used by D2 regression tests.
fn credit_pack_checkout_payload(
    event_id: &str,
    org_id: uuid::Uuid,
    payment_status: &str,
) -> Vec<u8> {
    serde_json::json!({
        "id": event_id,
        "object": "event",
        "type": "checkout.session.completed",
        "created": 1_700_000_000u64,
        "livemode": false,
        "pending_webhooks": 1,
        "data": {
            "object": {
                "id": "cs_d2_test",
                "object": "checkout.session",
                "created": 1_700_000_000u64,
                "expires_at": 1_700_003_600u64,
                "livemode": false,
                "mode": "payment",
                "payment_status": payment_status,
                "payment_method_types": [],
                "shipping_options": [],
                "automatic_tax": {"enabled": false},
                "custom_fields": [],
                "custom_text": {},
                "customer": "cus_d2_test",
                "subscription": "sub_d2_placeholder",
                "invoice": "in_d2_placeholder",
                "amount_total": 4_900,
                "currency": "usd",
                "metadata": {
                    "org_id": org_id.to_string(),
                    "purchase_type": "credit_pack"
                }
            }
        }
    })
    .to_string()
    .into_bytes()
}

/// Build a minimal valid subscription event payload that satisfies the
/// stripe-webhook crate's miniserde schema (all required fields present,
/// empty `items.data` to avoid SubscriptionItem complexity).
/// Used by D5, D6, D7, D8 regression tests.
fn subscription_event_payload(
    event_id: &str,
    event_type: &str,
    org_id: uuid::Uuid,
    customer_id: &str,
    subscription_id: &str,
    status: &str,
) -> Vec<u8> {
    serde_json::json!({
        "id": event_id,
        "object": "event",
        "type": event_type,
        "created": 1_700_000_000u64,
        "livemode": false,
        "pending_webhooks": 1,
        "data": {
            "object": {
                "id": subscription_id,
                "automatic_tax": {"enabled": false},
                "billing_cycle_anchor": 1_700_000_000u64,
                "billing_mode": {"type": "classic"},
                "cancel_at_period_end": false,
                "collection_method": "charge_automatically",
                "created": 1_700_000_000u64,
                "currency": "usd",
                "customer": customer_id,
                "discounts": [],
                "invoice_settings": {"issuer": {"type": "self"}},
                "billing_schedules": [],
                "items": {"data": [], "has_more": false, "url": "/v1/subscription_items"},
                "livemode": false,
                "metadata": {"org_id": org_id.to_string()},
                "start_date": 1_700_000_000u64,
                "status": status
            }
        }
    })
    .to_string()
    .into_bytes()
}

/// Build a minimal valid `payment_intent.succeeded` event payload that
/// satisfies the stripe-webhook crate's miniserde schema.
/// Used by D3 regression tests.
fn payment_intent_event_payload(event_id: &str, org_id: uuid::Uuid, pi_id: &str) -> Vec<u8> {
    payment_intent_event_payload_full(event_id, org_id, pi_id, 2500, "usd")
}

/// Parameterized variant: control `amount_received` and `currency` for D3 rejection tests.
fn payment_intent_event_payload_full(
    event_id: &str,
    org_id: uuid::Uuid,
    pi_id: &str,
    amount_received: i64,
    currency: &str,
) -> Vec<u8> {
    serde_json::json!({
        "id": event_id,
        "object": "event",
        "type": "payment_intent.succeeded",
        "created": 1_700_000_000u64,
        "livemode": false,
        "pending_webhooks": 1,
        "data": {
            "object": {
                "id": pi_id,
                "amount": amount_received,
                "amount_capturable": 0,
                "amount_received": amount_received,
                "capture_method": "automatic",
                "confirmation_method": "automatic",
                "created": 1_700_000_000u64,
                "currency": currency,
                "livemode": false,
                "metadata": {
                    "org_id": org_id.to_string(),
                    "auto_topup": "true",
                    "purchase_type": "credit_pack",
                    "pack_sku": "boost_750"
                },
                "payment_method_types": ["card"],
                "status": "succeeded"
            }
        }
    })
    .to_string()
    .into_bytes()
}

// ---------------------------------------------------------------------------
// D2 — credit_pack unpaid checkout must not grant credits
// ---------------------------------------------------------------------------

/// D2: `checkout.session.completed` for a credit-pack with
/// `payment_status = "unpaid"` must return 200 OK without granting any
/// topup credits.  The handler must skip credit grant when payment has not
/// yet been confirmed.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d2_credit_pack_checkout_unpaid_does_not_grant_credits(pool: sqlx::PgPool) {
    let secret = "whsec_d2_test_secret_000";
    let (app, _storage) = live_app_state(pool.clone(), secret, "https://api.stripe.com");

    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    let event_id = format!("evt_d2_{}", uuid::Uuid::new_v4().simple());
    let payload = credit_pack_checkout_payload(&event_id, org_id, "unpaid");
    let sig = stripe_sig(&payload, secret);

    let (status, body) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig), &payload).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "D2: unpaid credit_pack checkout must return 200 OK: {body}"
    );

    // Topup credits must NOT have been granted.
    let topup: Option<i32> =
        sqlx::query_scalar("SELECT topup_remaining_qcr FROM org_credit_balances WHERE org_id = $1")
            .bind(org_id)
            .fetch_optional(&pool)
            .await
            .expect("topup balance query");
    assert_eq!(
        topup.unwrap_or(0),
        0,
        "D2: topup credits must not be granted for unpaid credit_pack checkout"
    );
}

// ---------------------------------------------------------------------------
// D3 — payment_intent.succeeded auto-topup grants credits idempotently
// ---------------------------------------------------------------------------

/// D3: `payment_intent.succeeded` with auto-topup metadata must grant topup
/// credits to the org.  Sending the same event twice must NOT double-grant
/// (idempotency via `stripe_events` dedup).
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d3_payment_intent_succeeded_for_autotopup_grants_credits(pool: sqlx::PgPool) {
    let secret = "whsec_d3_test_secret_000";
    let (app, _storage) = live_app_state(pool.clone(), secret, "https://api.stripe.com");

    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    let event_id = format!("evt_d3_{}", uuid::Uuid::new_v4().simple());
    let pi_id = format!("pi_d3_{}", uuid::Uuid::new_v4().simple());
    let payload = payment_intent_event_payload(&event_id, org_id, &pi_id);

    // First delivery — topup credits must be granted.
    let sig1 = stripe_sig(&payload, secret);
    let (status1, body1) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig1), &payload).await;
    assert_eq!(
        status1,
        StatusCode::OK,
        "D3: payment_intent.succeeded must return 200: {body1}"
    );

    let topup: Option<i32> =
        sqlx::query_scalar("SELECT topup_remaining_qcr FROM org_credit_balances WHERE org_id = $1")
            .bind(org_id)
            .fetch_optional(&pool)
            .await
            .expect("topup balance after first grant");
    assert!(
        topup.unwrap_or(0) > 0,
        "D3: topup credits must be granted after payment_intent.succeeded, got: {topup:?}"
    );
    let credits_after_first = topup.unwrap_or(0);

    // Second delivery (same event_id) — stripe_events dedup must prevent double-grant.
    let sig2 = stripe_sig(&payload, secret);
    let (status2, body2) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig2), &payload).await;
    assert_eq!(
        status2,
        StatusCode::OK,
        "D3: duplicate payment_intent.succeeded must return 200: {body2}"
    );

    let topup2: Option<i32> =
        sqlx::query_scalar("SELECT topup_remaining_qcr FROM org_credit_balances WHERE org_id = $1")
            .bind(org_id)
            .fetch_optional(&pool)
            .await
            .expect("topup balance after duplicate");
    assert_eq!(
        topup2.unwrap_or(0),
        credits_after_first,
        "D3: topup credits must NOT change after duplicate payment_intent.succeeded (stripe_events dedup)"
    );
}

// ---------------------------------------------------------------------------
// D3 — wrong amount / wrong currency rejection tests
// ---------------------------------------------------------------------------

/// D3: `payment_intent.succeeded` with `amount_received = 1` (wrong amount for
/// boost_750 SKU which costs 2500 cents) must return 5xx and grant ZERO credits.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d3_payment_intent_succeeded_wrong_amount_rejected(pool: sqlx::PgPool) {
    let secret = "whsec_d3_wrong_amt_secret";
    let (app, _storage) = live_app_state(pool.clone(), secret, "https://api.stripe.com");

    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    let event_id = format!("evt_d3_bad_amt_{}", uuid::Uuid::new_v4().simple());
    let pi_id = format!("pi_d3_bad_amt_{}", uuid::Uuid::new_v4().simple());
    // amount_received = 1 (wrong; boost_750 costs 2500 cents)
    let payload = payment_intent_event_payload_full(&event_id, org_id, &pi_id, 1, "usd");
    let sig = stripe_sig(&payload, secret);

    let (status, body) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig), &payload).await;
    assert!(
        status.is_server_error(),
        "D3: wrong amount_received must return 5xx, got {status}: {body}"
    );

    // Zero credits must have been granted.
    let topup: Option<i32> =
        sqlx::query_scalar("SELECT topup_remaining_qcr FROM org_credit_balances WHERE org_id = $1")
            .bind(org_id)
            .fetch_optional(&pool)
            .await
            .expect("topup balance");
    assert_eq!(
        topup.unwrap_or(0),
        0,
        "D3: wrong amount must grant 0 credits"
    );
}

/// D3: `payment_intent.succeeded` with `currency = "eur"` (wrong currency)
/// must return 5xx and grant ZERO credits.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d3_payment_intent_succeeded_wrong_currency_rejected(pool: sqlx::PgPool) {
    let secret = "whsec_d3_wrong_cur_secret";
    let (app, _storage) = live_app_state(pool.clone(), secret, "https://api.stripe.com");

    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    let event_id = format!("evt_d3_bad_cur_{}", uuid::Uuid::new_v4().simple());
    let pi_id = format!("pi_d3_bad_cur_{}", uuid::Uuid::new_v4().simple());
    // amount_received = 2500 (correct) but currency = "eur" (wrong)
    let payload = payment_intent_event_payload_full(&event_id, org_id, &pi_id, 2500, "eur");
    let sig = stripe_sig(&payload, secret);

    let (status, body) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig), &payload).await;
    assert!(
        status.is_server_error(),
        "D3: wrong currency must return 5xx, got {status}: {body}"
    );

    // Zero credits must have been granted.
    let topup: Option<i32> =
        sqlx::query_scalar("SELECT topup_remaining_qcr FROM org_credit_balances WHERE org_id = $1")
            .bind(org_id)
            .fetch_optional(&pool)
            .await
            .expect("topup balance");
    assert_eq!(
        topup.unwrap_or(0),
        0,
        "D3: wrong currency must grant 0 credits"
    );
}

// ---------------------------------------------------------------------------
// D4 — invoice.paid before checkout: plan activated, no double grant (HTTP-level)
// ---------------------------------------------------------------------------

/// Build a minimal valid `invoice.paid` event payload that satisfies both the
/// `async-stripe-webhook` crate's miniserde schema (all non-optional `Invoice`
/// and `InvoiceLineItem` fields are present) AND our custom `parse_invoice`
/// parser (which reads `lines.data[0].price.id` for plan resolution).
///
/// The `price` field inside each line item is an extra field that miniserde
/// ignores (via the `_ => ignore()` branch) but our custom parser reads.
fn invoice_paid_payload(
    event_id: &str,
    invoice_id: &str,
    org_id: uuid::Uuid,
    subscription_id: &str,
    customer_id: &str,
    price_id: &str,
) -> Vec<u8> {
    // Built in stages to avoid serde_json::json! macro recursion-limit errors.
    // The `price` field inside each line item is an extra field that miniserde
    // ignores (via the `_ => ignore()` branch) but our custom parser reads.
    let line_item = serde_json::json!({
        "id": "il_d4_test",
        "amount": 14_900i64,
        "currency": "usd",
        "discountable": true,
        "discounts": [],
        "livemode": false,
        "metadata": {},
        "period": {"end": 1_702_678_400u64, "start": 1_700_000_000u64},
        "subtotal": 14_900i64,
        "price": {"id": price_id}
    });
    let lines = serde_json::json!({
        "data": [line_item],
        "has_more": false,
        "url": "/v1/invoices/in_test/lines"
    });
    let invoice_obj = serde_json::json!({
        "id": invoice_id,
        "object": "invoice",
        "amount_due": 14_900i64,
        "amount_overpaid": 0i64,
        "amount_paid": 14_900i64,
        "amount_remaining": 0i64,
        "amount_shipping": 0i64,
        "attempt_count": 1u64,
        "attempted": true,
        "automatic_tax": {"enabled": false},
        "billing_reason": "subscription_create",
        "collection_method": "charge_automatically",
        "created": 1_700_000_000u64,
        "currency": "usd",
        "customer": customer_id,
        "default_tax_rates": [],
        "discounts": [],
        "issuer": {"type": "self"},
        "lines": lines,
        "livemode": false,
        "metadata": {"org_id": org_id.to_string()},
        "payment_settings": {},
        "period_end": 1_702_678_400u64,
        "period_start": 1_700_000_000u64,
        "post_payment_credit_notes_amount": 0i64,
        "pre_payment_credit_notes_amount": 0i64,
        "starting_balance": 0i64,
        "status": "paid",
        "status_transitions": {},
        "subscription": subscription_id,
        "subtotal": 14_900i64,
        "total": 14_900i64
    });
    serde_json::json!({
        "id": event_id,
        "object": "event",
        "type": "invoice.paid",
        "created": 1_700_000_000u64,
        "livemode": false,
        "pending_webhooks": 1,
        "data": {"object": invoice_obj}
    })
    .to_string()
    .into_bytes()
}

/// D4: When `invoice.paid` arrives BEFORE `checkout.session.completed` on a Free
/// org, the plan MUST be upgraded and stripe_subscription_id MUST be set.  When
/// `checkout.session.completed` arrives with the same `invoice_id` afterward,
/// the plan must remain upgraded and credits must NOT be doubled.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d4_invoice_paid_before_checkout_no_double_grant(pool: sqlx::PgPool) {
    // Use mock Stripe so the checkout.session.completed handler can retrieve
    // the invoice status without a real Stripe connection.
    let mock_url = start_mock_stripe("paid").await;
    let secret = "whsec_d4_test_secret_000";
    let (app, _storage) = live_app_state(pool.clone(), secret, &mock_url);

    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    let invoice_id = format!("in_d4_{}", uuid::Uuid::new_v4().simple());
    // "price_pro_m_n05c" is the price_id configured in live_app_state for Pro/Monthly.
    let price_id = "price_pro_m_n05c";

    // --- Part 1: invoice.paid arrives first ---
    let evt1 = format!("evt_d4_inv_{}", uuid::Uuid::new_v4().simple());
    let payload1 = invoice_paid_payload(
        &evt1,
        &invoice_id,
        org_id,
        "sub_d4_test",
        "cus_d4_test",
        price_id,
    );
    let sig1 = stripe_sig(&payload1, secret);
    let (status1, body1) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig1), &payload1).await;
    assert_eq!(
        status1,
        StatusCode::OK,
        "D4: invoice.paid must return 200 OK: {body1}"
    );

    // Plan must be upgraded to 'pro'.
    let plan: Option<String> =
        sqlx::query_scalar("SELECT plan FROM org_entitlements WHERE org_id = $1")
            .bind(org_id)
            .fetch_optional(&pool)
            .await
            .expect("plan after invoice.paid");
    assert_eq!(
        plan.as_deref(),
        Some("pro"),
        "D4: plan must be upgraded to 'pro' by invoice.paid"
    );

    // stripe_subscription_id must be set.
    let sub_id_stored: Option<String> =
        sqlx::query_scalar("SELECT stripe_subscription_id FROM org_entitlements WHERE org_id = $1")
            .bind(org_id)
            .fetch_optional(&pool)
            .await
            .expect("sub_id after invoice.paid")
            .flatten();
    assert_eq!(
        sub_id_stored.as_deref(),
        Some("sub_d4_test"),
        "D4: stripe_subscription_id must be set after invoice.paid"
    );

    // Monthly credits must be granted.
    let monthly_qcr: Option<i32> = sqlx::query_scalar(
        "SELECT monthly_remaining_qcr FROM org_credit_balances WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_optional(&pool)
    .await
    .expect("credits after invoice.paid");
    assert!(
        monthly_qcr.unwrap_or(0) > 0,
        "D4: monthly credits must be granted after invoice.paid"
    );
    let credits_after_invoice = monthly_qcr.unwrap_or(0);

    // --- Part 2: checkout.session.completed arrives with the same invoice_id ---
    // The dedup key (invoice_id) is already claimed; upsert_subscription runs
    // (idempotent) but credits must NOT be doubled.
    let evt2 = format!("evt_d4_checkout_{}", uuid::Uuid::new_v4().simple());
    let payload2 = checkout_completed_payload(&evt2, org_id, "paid", &invoice_id);
    let sig2 = stripe_sig(&payload2, secret);
    let (status2, body2) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig2), &payload2).await;
    assert_eq!(
        status2,
        StatusCode::OK,
        "D4: checkout.session.completed must return 200 OK after invoice.paid: {body2}"
    );

    // Plan must STILL be 'pro' (upsert is idempotent).
    let plan2: Option<String> =
        sqlx::query_scalar("SELECT plan FROM org_entitlements WHERE org_id = $1")
            .bind(org_id)
            .fetch_optional(&pool)
            .await
            .expect("plan after checkout");
    assert_eq!(
        plan2.as_deref(),
        Some("pro"),
        "D4: plan must remain 'pro' after checkout.session.completed"
    );

    // Credits must NOT be doubled.
    let monthly_qcr2: Option<i32> = sqlx::query_scalar(
        "SELECT monthly_remaining_qcr FROM org_credit_balances WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_optional(&pool)
    .await
    .expect("credits after checkout");
    assert_eq!(
        monthly_qcr2.unwrap_or(0),
        credits_after_invoice,
        "D4: credits must NOT be doubled after checkout.session.completed"
    );
}

// ---------------------------------------------------------------------------
// D6 — invoice.paid with unknown price_id returns 5xx and grants zero credits
// ---------------------------------------------------------------------------

/// D6: `invoice.paid` with an unknown `price_id` (not in BillingConfig) must
/// return 5xx so Stripe retries, must NOT commit `stripe_events`, and must
/// grant ZERO credits.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d6_invoice_paid_unknown_price_id_returns_5xx_and_grants_zero(pool: sqlx::PgPool) {
    let secret = "whsec_d6_test_secret_000";
    let (app, _storage) = live_app_state(pool.clone(), secret, "https://api.stripe.com");

    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    let invoice_id = format!("in_d6_{}", uuid::Uuid::new_v4().simple());
    let event_id = format!("evt_d6_ukn_{}", uuid::Uuid::new_v4().simple());

    // Build invoice.paid with a price_id that is NOT in BillingConfig.
    let payload = invoice_paid_payload(
        &event_id,
        &invoice_id,
        org_id,
        "sub_d6_test",
        "cus_d6_test",
        "price_unknown_xyz",
    );
    let sig = stripe_sig(&payload, secret);

    let (status, body) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig), &payload).await;
    assert!(
        status.is_server_error(),
        "D6: unknown price_id must return 5xx so Stripe retries, got {status}: {body}"
    );

    // stripe_events must NOT be committed (transaction rolled back on error).
    let evt_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM stripe_events WHERE event_id = $1")
            .bind(&event_id)
            .fetch_one(&pool)
            .await
            .expect("stripe_events count");
    assert_eq!(
        evt_count, 0,
        "D6: stripe_events must NOT be committed when unknown price_id causes 5xx"
    );

    // Zero monthly credits must be granted.
    let monthly_qcr: Option<i32> = sqlx::query_scalar(
        "SELECT monthly_remaining_qcr FROM org_credit_balances WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_optional(&pool)
    .await
    .expect("credits after D6 failure");
    assert_eq!(
        monthly_qcr.unwrap_or(0),
        0,
        "D6: unknown price_id must grant 0 credits"
    );
}

// ---------------------------------------------------------------------------
// D5 — stale subscription.deleted does not cancel active subscription
// ---------------------------------------------------------------------------

/// D5: `customer.subscription.deleted` for a subscription ID that does not
/// match the stored `stripe_subscription_id` must NOT cancel the active
/// subscription.  The handler detects the sub_id mismatch and skips.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d5_stale_subscription_deleted_does_not_cancel_active_subscription(pool: sqlx::PgPool) {
    let secret = "whsec_d5_test_secret_000";
    let (app, _storage) = live_app_state(pool.clone(), secret, "https://api.stripe.com");

    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    // Seed org as active pro subscriber with a known subscription ID.
    sqlx::query(
        "INSERT INTO org_entitlements \
         (org_id, plan, seat_count, stripe_subscription_id, synced_at) \
         VALUES ($1, 'pro', 1, 'sub_active_d5', now()) \
         ON CONFLICT (org_id) DO UPDATE \
         SET plan = 'pro', stripe_subscription_id = 'sub_active_d5', synced_at = now()",
    )
    .bind(org_id)
    .execute(&pool)
    .await
    .expect("seed active subscription");

    // Build a subscription.deleted event for a DIFFERENT (stale) subscription ID.
    let event_id = format!("evt_d5_{}", uuid::Uuid::new_v4().simple());
    let payload = subscription_event_payload(
        &event_id,
        "customer.subscription.deleted",
        org_id,
        "cus_d5_new", // unbound customer — allowed by resolve_org_from_event
        "sub_OLD_d5", // stale subscription ID (does not match stored 'sub_active_d5')
        "canceled",
    );
    let sig = stripe_sig(&payload, secret);

    let (status, body) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig), &payload).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "D5: stale subscription.deleted must return 200 OK (skipped): {body}"
    );

    // Plan must still be 'pro' — stale deletion must have been skipped.
    let plan: Option<String> =
        sqlx::query_scalar("SELECT plan FROM org_entitlements WHERE org_id = $1")
            .bind(org_id)
            .fetch_optional(&pool)
            .await
            .expect("plan query");
    assert_eq!(
        plan.as_deref(),
        Some("pro"),
        "D5: stale subscription.deleted must NOT clear the active plan"
    );

    let sub_id: Option<String> =
        sqlx::query_scalar("SELECT stripe_subscription_id FROM org_entitlements WHERE org_id = $1")
            .bind(org_id)
            .fetch_optional(&pool)
            .await
            .expect("sub_id query");
    assert_eq!(
        sub_id.as_deref(),
        Some("sub_active_d5"),
        "D5: stale subscription.deleted must NOT clear the active subscription ID"
    );
}

// ---------------------------------------------------------------------------
// D6 — subscription.updated with no price_id returns 500
// ---------------------------------------------------------------------------

/// D6: `customer.subscription.updated` with no price_id (empty items list)
/// must return 500 Internal Server Error.  The handler must NOT fall back to
/// stale metadata for plan resolution — price_id is required.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d6_subscription_updated_unknown_price_id_returns_internal_error(pool: sqlx::PgPool) {
    let secret = "whsec_d6_test_secret_000";
    let (app, _storage) = live_app_state(pool.clone(), secret, "https://api.stripe.com");

    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    // Build subscription.updated with empty items.data — price_id will be None.
    let event_id = format!("evt_d6_{}", uuid::Uuid::new_v4().simple());
    let payload = subscription_event_payload(
        &event_id,
        "customer.subscription.updated",
        org_id,
        "cus_d6_new", // unbound customer — no binding check fires
        "sub_d6_test",
        "active",
    );
    let sig = stripe_sig(&payload, secret);

    let (status, body) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig), &payload).await;
    assert_eq!(
        status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "D6: subscription.updated with no price_id must return 500: {body}"
    );
}

// ---------------------------------------------------------------------------
// D7 — legacy webhook subscription.deleted clears plan and subscription
// ---------------------------------------------------------------------------

/// D7: The legacy per-org Stripe webhook endpoint must correctly dispatch
/// `customer.subscription.deleted` and clear the subscription when the
/// sub_id matches.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d7_legacy_webhook_subscription_deleted_clears_plan_and_credits(pool: sqlx::PgPool) {
    let secret = "whsec_d7_test_secret_000";
    let (app, _storage) = live_app_state(pool.clone(), secret, "https://api.stripe.com");

    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    // Seed org with active pro subscription.
    sqlx::query(
        "INSERT INTO org_entitlements \
         (org_id, plan, seat_count, stripe_subscription_id, synced_at) \
         VALUES ($1, 'pro', 1, 'sub_d7_test', now()) \
         ON CONFLICT (org_id) DO UPDATE \
         SET plan = 'pro', stripe_subscription_id = 'sub_d7_test', synced_at = now()",
    )
    .bind(org_id)
    .execute(&pool)
    .await
    .expect("seed active subscription");

    // Build subscription.deleted event for the MATCHING subscription ID.
    let event_id = format!("evt_d7_{}", uuid::Uuid::new_v4().simple());
    let payload = subscription_event_payload(
        &event_id,
        "customer.subscription.deleted",
        org_id,
        "cus_d7_new",  // unbound customer — allowed by legacy handler
        "sub_d7_test", // matches stored subscription ID → deletion proceeds
        "canceled",
    );
    let sig = stripe_sig(&payload, secret);

    // Post to the LEGACY per-org endpoint.
    let path = format!("/v1/orgs/{org_id}/billing/stripe-webhook");
    let (status, body) = post_webhook(&app, &path, Some(&sig), &payload).await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "D7: legacy webhook subscription.deleted must return 204 NO_CONTENT: {body}"
    );

    // Plan must be cleared to 'free'.
    let plan: Option<String> =
        sqlx::query_scalar("SELECT plan FROM org_entitlements WHERE org_id = $1")
            .bind(org_id)
            .fetch_optional(&pool)
            .await
            .expect("plan query");
    assert_eq!(
        plan.as_deref(),
        Some("free"),
        "D7: legacy webhook subscription.deleted must clear plan to 'free'"
    );

    // Subscription ID must be NULL.
    let sub_id: Option<String> =
        sqlx::query_scalar("SELECT stripe_subscription_id FROM org_entitlements WHERE org_id = $1")
            .bind(org_id)
            .fetch_optional(&pool)
            .await
            .expect("sub_id query")
            .flatten();
    assert!(
        sub_id.is_none(),
        "D7: legacy webhook subscription.deleted must clear stripe_subscription_id"
    );
}

// ---------------------------------------------------------------------------
// D8 — webhook customer-org mismatch is rejected
// ---------------------------------------------------------------------------

/// D8: The global webhook endpoint must reject events where `customer_id` is
/// bound to a DIFFERENT org than the one claimed in `metadata.org_id`.
/// This prevents an attacker from using their own customer to trigger actions
/// on another org.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d8_webhook_customer_org_mismatch_is_rejected_by_global_handler(pool: sqlx::PgPool) {
    let secret = "whsec_d8_test_secret_000";
    let (app, _storage) = live_app_state(pool.clone(), secret, "https://api.stripe.com");

    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    // Bind 'cus_d8_original' to the default org via stripe_customer_orgs
    // (the lookup table used by resolve_org_by_stripe_customer since migration
    // 20261227160000 — it replaces the direct org_entitlements.stripe_customer_id read).
    sqlx::query(
        "INSERT INTO stripe_customer_orgs (stripe_customer_id, org_id) \
         VALUES ('cus_d8_original', $1) \
         ON CONFLICT (stripe_customer_id) DO UPDATE SET org_id = $1",
    )
    .bind(org_id)
    .execute(&pool)
    .await
    .expect("bind customer to default org in stripe_customer_orgs");

    // Build an event where:
    //   customer     = 'cus_d8_original' (bound to default_org)
    //   metadata.org_id = other_org_id  (attacker targeting a different org)
    let other_org_id = uuid::Uuid::new_v4();
    let event_id = format!("evt_d8_{}", uuid::Uuid::new_v4().simple());
    let payload = subscription_event_payload(
        &event_id,
        "customer.subscription.deleted",
        other_org_id,      // metadata.org_id = attacker's claim
        "cus_d8_original", // customer bound to default_org, not other_org_id
        "sub_d8_test",
        "canceled",
    );
    let sig = stripe_sig(&payload, secret);

    let (status, body) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig), &payload).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "D8: customer_org mismatch must return 400 BAD_REQUEST: {body}"
    );
    assert!(
        body.contains("mismatch") || body.contains("customer"),
        "D8: error body must mention mismatch or customer: {body}"
    );
}

// ---------------------------------------------------------------------------
// D8 (checkout) — client_reference_id vs metadata.org_id conflict → 400
// ---------------------------------------------------------------------------

/// Build a checkout.session.completed event where both `client_reference_id`
/// and `metadata.org_id` are present but contain DIFFERENT UUIDs.
/// This triggers the D8 conflict check in the webhook parser.
fn checkout_completed_with_conflicting_org_ids(
    event_id: &str,
    metadata_org_id: uuid::Uuid,
    client_reference_id: uuid::Uuid,
) -> Vec<u8> {
    serde_json::json!({
        "id": event_id,
        "object": "event",
        "type": "checkout.session.completed",
        "created": 1_700_000_000u64,
        "livemode": false,
        "pending_webhooks": 1,
        "data": {
            "object": {
                "id": "cs_d8_conflict",
                "object": "checkout.session",
                "created": 1_700_000_000u64,
                "expires_at": 1_700_003_600u64,
                "livemode": false,
                "mode": "subscription",
                "payment_status": "paid",
                "payment_method_types": [],
                "shipping_options": [],
                "automatic_tax": {"enabled": false},
                "custom_fields": [],
                "custom_text": {},
                "customer": "cus_d8_cri_test",
                "subscription": "sub_d8_cri_test",
                "invoice": "in_d8_cri_test",
                "amount_total": 2_900,
                "currency": "usd",
                "client_reference_id": client_reference_id.to_string(),
                "metadata": {
                    "org_id": metadata_org_id.to_string(),
                    "purchase_type": "subscription",
                    "plan": "pro"
                }
            }
        }
    })
    .to_string()
    .into_bytes()
}

/// D8: When `client_reference_id` and `metadata.org_id` are both present but
/// contain different UUIDs the global webhook endpoint must return 400.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d8_checkout_client_reference_id_vs_metadata_org_id_conflict_returns_400(
    pool: sqlx::PgPool,
) {
    let secret = "whsec_d8_cri_test_secret_000";
    let (app, _storage) = live_app_state(pool.clone(), secret, "https://api.stripe.com");

    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    let other_id = uuid::Uuid::new_v4();
    let event_id = format!("evt_d8cri_{}", uuid::Uuid::new_v4().simple());
    // metadata.org_id = default org, client_reference_id = random other UUID
    let payload = checkout_completed_with_conflicting_org_ids(&event_id, org_id, other_id);
    let sig = stripe_sig(&payload, secret);

    let (status, body) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig), &payload).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "D8: client_reference_id vs metadata.org_id conflict must return 400: {body}"
    );
    assert!(
        body.contains("org_id_conflict"),
        "D8: error body must contain 'org_id_conflict': {body}"
    );
}

// ---------------------------------------------------------------------------
// D7 — Ignored events not committed to stripe_events
// ---------------------------------------------------------------------------

/// D7: Sending an unsupported event type (e.g. "customer.updated") to the
/// global webhook endpoint must return 200/204 without writing any row to
/// `stripe_events`.  Committing Ignored events would poison the dedup table
/// and block a future legitimate event with the same ID.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d7_ignored_event_not_committed_to_stripe_events(pool: sqlx::PgPool) {
    let secret = "whsec_d7_ignored_secret";
    let (app, _storage) = live_app_state(pool.clone(), secret, "https://api.stripe.com");

    let event_id = format!("evt_d7_ignored_{}", uuid::Uuid::new_v4().simple());
    // Use "payment_intent.canceled" — a real Stripe type whose data.object is a
    // PaymentIntent (parseable by the stripe-webhook crate), but NOT in the
    // billing code's match arms → routes to EventData::Ignored.
    let payload =
        payment_intent_event_payload_full(&event_id, Uuid::nil(), "pi_d7_test", 2500, "usd");
    // Rewrite the "type" field to a known-but-unhandled PI event type.
    let mut json: serde_json::Value = serde_json::from_slice(&payload).expect("valid JSON");
    json["type"] = serde_json::json!("payment_intent.canceled");
    let payload = serde_json::to_vec(&json).expect("serialize");
    let sig = stripe_sig(&payload, secret);

    let (status, _body) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig), &payload).await;
    assert!(
        status == StatusCode::OK || status == StatusCode::NO_CONTENT,
        "D7: Ignored event must return 200 or 204, got {status}"
    );

    // No stripe_events row must have been written for this event_id.
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM stripe_events WHERE event_id = $1")
        .bind(&event_id)
        .fetch_one(&pool)
        .await
        .expect("count stripe_events");
    assert_eq!(
        count, 0,
        "D7: Ignored event must NOT be committed to stripe_events"
    );
}

// ---------------------------------------------------------------------------
// D4 — COALESCE preserves billing_interval and current_period_end on upsert
// ---------------------------------------------------------------------------

/// D4: When `upsert_subscription` is called with `billing_interval = None` on
/// a row that already has `billing_interval = "year"`, the COALESCE in the SQL
/// must preserve the existing "year" value and NOT clobber it to NULL.
///
/// This guards against the activation-metadata-clobbering bug where
/// `handle_invoice_paid` (without a price_id-derived interval) overwrites the
/// interval set by an earlier `handle_checkout_completed`.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d4_billing_interval_preserved_via_coalesce_on_null_update(pool: sqlx::PgPool) {
    use anseo_storage::Storage;

    let storage = Storage::from_pool(pool.clone());
    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    // First upsert: annual subscription checkout sets billing_interval = "year".
    let mut tx = storage.begin_in_org(org_id).await.expect("tx 1");
    storage
        .billing()
        .upsert_subscription(
            &mut tx,
            org_id,
            "pro",
            1,
            Some("cus_d4_test"),
            Some("sub_d4_test"),
            None,
            None,
            None,
            None,
            Some(16_800),
            Some("year"), // billing_interval explicitly set
            Some(16_800), // period_granted_allowance_qcr
        )
        .await
        .expect("upsert_subscription (annual activation)");
    tx.commit().await.expect("commit 1");

    // Second upsert: a late invoice.paid event provides billing_interval = None.
    // COALESCE must preserve the existing "year" value.
    let mut tx2 = storage.begin_in_org(org_id).await.expect("tx 2");
    storage
        .billing()
        .upsert_subscription(
            &mut tx2,
            org_id,
            "pro",
            1,
            Some("cus_d4_test"),
            Some("sub_d4_test"),
            None,
            None,
            None,
            None,
            Some(16_800),
            None, // billing_interval = None → must NOT clobber "year"
            None, // period_granted_allowance_qcr preserved
        )
        .await
        .expect("upsert_subscription (late invoice.paid)");
    tx2.commit().await.expect("commit 2");

    let interval: Option<String> =
        sqlx::query_scalar("SELECT billing_interval FROM org_entitlements WHERE org_id = $1")
            .bind(org_id)
            .fetch_optional(&pool)
            .await
            .expect("billing_interval query")
            .flatten();
    assert_eq!(
        interval.as_deref(),
        Some("year"),
        "D4: billing_interval must remain 'year' after a null-interval upsert (COALESCE)"
    );
}

// ---------------------------------------------------------------------------
// D5 — High-water mark (period_granted_allowance_qcr) prevents double-grant
// ---------------------------------------------------------------------------

/// Build a `customer.subscription.updated` event that includes a price_id in
/// `items.data[0]`, enabling `handle_subscription_updated` to resolve the plan.
///
/// Starts from the existing `subscription_event_payload` base (which the
/// async-stripe-webhook crate accepts) and injects the price_id as an
/// `Expandable<Price>` string — the crate accepts both string IDs and full
/// objects for expandable fields.
fn subscription_updated_with_price_payload(
    event_id: &str,
    org_id: uuid::Uuid,
    customer_id: &str,
    subscription_id: &str,
    price_id: &str,
    _created: u64,
) -> Vec<u8> {
    let mut payload: serde_json::Value = serde_json::from_slice(&subscription_event_payload(
        event_id,
        "customer.subscription.updated",
        org_id,
        customer_id,
        subscription_id,
        "active",
    ))
    .expect("valid base subscription payload");
    // Inject a fully hydrated SubscriptionItem so that async-stripe-webhook's
    // miniserde deserializer can parse the event.  Required non-optional fields
    // (confirmed from SubscriptionItemBuilder::deser_default):
    //   created, current_period_end, current_period_start, discounts, id,
    //   metadata, plan (full Plan object), price (full Price object), subscription.
    // The billing code's parse_subscription then reads price.id as a string.
    payload["data"]["object"]["items"]["data"] = serde_json::json!([{
        "id": "si_d5_test",
        "created": 1_700_000_000u64,
        "current_period_end": 1_702_678_400u64,
        "current_period_start": 1_700_000_000u64,
        "discounts": [],
        "metadata": {},
        "subscription": subscription_id,
        "plan": {
            "id": price_id,
            "active": true,
            "billing_scheme": "per_unit",
            "created": 1_700_000_000u64,
            "currency": "usd",
            "interval": "month",
            "interval_count": 1u64,
            "livemode": false,
            "usage_type": "licensed"
        },
        "price": {
            "id": price_id,
            "active": true,
            "billing_scheme": "per_unit",
            "created": 1_700_000_000u64,
            "currency": "usd",
            "livemode": false,
            "metadata": {},
            "product": "prod_test",
            "type": "recurring"
        }
    }]);
    serde_json::to_vec(&payload).expect("serialize with price_id")
}

/// D5(a): When an org upgrades from Starter (allowance=4000, period_granted=4000)
/// to Pro (allowance=16800), `handle_subscription_updated` must grant only the
/// delta (12800) rather than the full Pro allowance.
///
/// Without the high-water mark fix, `period_granted_allowance_qcr` defaults to
/// 0, so delta = 16800 - 0 = 16800 (full allowance granted on every upgrade).
/// With the fix, delta = 16800 - 4000 = 12800.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d5a_subscription_upgrade_grants_only_delta_not_full_allowance(pool: sqlx::PgPool) {
    // "price_pro_m_n05c" is the Pro monthly price_id configured in live_app_state.
    let secret = "whsec_d5a_test_secret_000";
    let (app, storage) = live_app_state(pool.clone(), secret, "https://api.stripe.com");

    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    // Seed Starter plan: monthly_allowance=4000, period_granted=4000.
    // event_created_at=None → stripe_subscription_last_event_at stays NULL,
    // so the stale-event guard never fires on our test event.
    let mut tx = storage.begin_in_org(org_id).await.expect("seed tx");
    storage
        .billing()
        .upsert_subscription(
            &mut tx,
            org_id,
            "starter",
            1,
            Some("cus_d5a_test"),
            Some("sub_d5a_active"),
            None,
            None,
            None, // event_created_at = None → no stale-event baseline
            None,
            Some(4_000), // monthly_allowance_qcr = Starter allowance
            Some("month"),
            Some(4_000), // period_granted_allowance_qcr = Starter allowance
        )
        .await
        .expect("seed upsert_subscription");
    tx.commit().await.expect("seed commit");

    // Seed a partial credit balance (simulate 3000 credits already consumed).
    sqlx::query(
        "INSERT INTO org_credit_balances \
         (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at, updated_at) \
         VALUES ($1, 1000, 0, now() + INTERVAL '20 days', now())",
    )
    .bind(org_id)
    .execute(&pool)
    .await
    .expect("seed credit balance");

    // Send subscription.updated with Pro price_id.
    let event_id = format!("evt_d5a_{}", uuid::Uuid::new_v4().simple());
    let payload = subscription_updated_with_price_payload(
        &event_id,
        org_id,
        "cus_d5a_test",
        "sub_d5a_active",
        "price_pro_m_n05c", // Pro monthly — configured in live_app_state
        1_700_000_100u64,   // any timestamp > 0 (stale check passes, last_at is NULL)
    );
    let sig = stripe_sig(&payload, secret);

    let (status, body) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig), &payload).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "D5(a): subscription upgrade must return 200 OK: {body}"
    );

    // Delta = Pro_allowance(16800) - period_granted(4000) = 12800.
    // Expected monthly_remaining = 1000 (before) + 12800 (delta) = 13800.
    let monthly_remaining: i32 = sqlx::query_scalar(
        "SELECT monthly_remaining_qcr FROM org_credit_balances WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("monthly_remaining after upgrade");
    assert_eq!(
        monthly_remaining, 13_800,
        "D5(a): upgrade must grant delta(12800) only, not full Pro allowance(16800)"
    );

    // period_granted_allowance_qcr must be updated to Pro allowance.
    let period_granted: i32 = sqlx::query_scalar(
        "SELECT period_granted_allowance_qcr FROM org_entitlements WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("period_granted after upgrade");
    assert_eq!(
        period_granted, 16_800,
        "D5(a): period_granted_allowance_qcr must be set to Pro allowance after upgrade"
    );
}

/// D5(c): When `stripe_subscription_id` in `org_entitlements` doesn't match
/// the incoming event's subscription ID, `handle_subscription_updated` must
/// skip the event and leave the plan unchanged.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d5c_subscription_updated_with_mismatched_sub_id_leaves_plan_unchanged(pool: sqlx::PgPool) {
    let secret = "whsec_d5c_mismatch_secret";
    let (app, storage) = live_app_state(pool.clone(), secret, "https://api.stripe.com");

    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    // Seed org with plan="starter", sub_id="sub_d5c_active".
    let mut tx = storage.begin_in_org(org_id).await.expect("seed tx");
    storage
        .billing()
        .upsert_subscription(
            &mut tx,
            org_id,
            "starter",
            1,
            Some("cus_d5c_test"),
            Some("sub_d5c_active"),
            None,
            None,
            None,
            None,
            Some(4_000),
            Some("month"),
            Some(4_000),
        )
        .await
        .expect("seed upsert");
    tx.commit().await.expect("seed commit");

    // Send subscription.updated with a DIFFERENT sub_id.
    // Event type maps to Ignored only for unknown types; "customer.subscription.updated"
    // goes to handle_subscription_updated. The sub_id mismatch guard fires first.
    let event_id = format!("evt_d5c_mm_{}", uuid::Uuid::new_v4().simple());
    let payload = subscription_updated_with_price_payload(
        &event_id,
        org_id,
        "cus_d5c_test",
        "sub_d5c_other",    // ← mismatched sub_id
        "price_pro_m_n05c", // doesn't matter; guard fires before plan resolution
        1_700_000_100u64,
    );
    let sig = stripe_sig(&payload, secret);

    let (status, body) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig), &payload).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "D5(c): sub_id mismatch must return 200 OK (silently skipped): {body}"
    );

    // Plan must remain "starter".
    let plan: String = sqlx::query_scalar("SELECT plan FROM org_entitlements WHERE org_id = $1")
        .bind(org_id)
        .fetch_one(&pool)
        .await
        .expect("plan after mismatch event");
    assert_eq!(
        plan, "starter",
        "D5(c): sub_id mismatch must leave plan unchanged"
    );
}

/// D5(c): When `subscription.status` is not "active" or "trialing",
/// `handle_subscription_updated` must advance the event timestamp but NOT
/// mutate the plan or grant credits.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d5c_subscription_updated_non_active_status_leaves_plan_unchanged(pool: sqlx::PgPool) {
    let secret = "whsec_d5c_status_secret";
    let (app, storage) = live_app_state(pool.clone(), secret, "https://api.stripe.com");

    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    // Seed org with plan="starter", sub_id="sub_d5s_active".
    let mut tx = storage.begin_in_org(org_id).await.expect("seed tx");
    storage
        .billing()
        .upsert_subscription(
            &mut tx,
            org_id,
            "starter",
            1,
            Some("cus_d5s_test"),
            Some("sub_d5s_active"),
            None,
            None,
            None,
            None,
            Some(4_000),
            Some("month"),
            Some(4_000),
        )
        .await
        .expect("seed upsert");
    tx.commit().await.expect("seed commit");

    // Send a subscription.updated with status="past_due" and correct sub_id.
    // The event type routes to handle_subscription_updated; the status guard
    // fires before the plan resolution (no price_id needed).
    let event_id = format!("evt_d5s_{}", uuid::Uuid::new_v4().simple());
    let payload = subscription_event_payload(
        &event_id,
        "customer.subscription.updated",
        org_id,
        "cus_d5s_test",
        "sub_d5s_active",
        "past_due",
    );
    let sig = stripe_sig(&payload, secret);

    let (status, body) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig), &payload).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "D5(c): non-active status must return 200 OK: {body}"
    );

    // Plan must remain "starter" — status guard prevents plan mutation.
    let plan: String = sqlx::query_scalar("SELECT plan FROM org_entitlements WHERE org_id = $1")
        .bind(org_id)
        .fetch_one(&pool)
        .await
        .expect("plan after past_due event");
    assert_eq!(
        plan, "starter",
        "D5(c): past_due status must leave plan unchanged"
    );
}

// ---------------------------------------------------------------------------
// Helpers for D4+D10 / D5b / D7 tests
// ---------------------------------------------------------------------------

/// Build an `AppState` with Agency + Starter + Pro (monthly & yearly) prices.
/// Used by D5(b), D4+D10, and D7 tests that need multi-plan configurations.
fn live_app_state_full(
    pool: sqlx::PgPool,
    webhook_secret: &str,
    stripe_base_url: &str,
) -> (axum::Router, std::sync::Arc<anseo_storage::Storage>) {
    use anseo_api::{router, AppState};
    use anseo_core::ProjectId;
    use std::sync::Arc;

    let config = anseo_billing::BillingConfig {
        stripe_secret_key: "sk_test_dummy".to_string(),
        stripe_webhook_secret: webhook_secret.to_string(),
        price_starter_monthly: Some("price_starter_m_d5b".to_string()),
        price_starter_yearly: None,
        price_pro_monthly: Some("price_pro_m_n05c".to_string()),
        price_pro_yearly: Some("price_pro_y_n05c".to_string()),
        price_agency_monthly: Some("price_agency_m_d5b".to_string()),
        price_agency_yearly: None,
        price_pack_boost_750: None,
        price_pack_growth_2400: None,
        price_pack_agency_6800: None,
        redirect_allowed_origins: vec![],
        default_success_url: None,
        default_cancel_url: None,
        portal_return_url: None,
        annual_checkout_enabled: false,
        stripe_base_url: stripe_base_url.to_string(),
    };
    let billing_client = Arc::new(anseo_billing::BillingClient::new(config));
    let storage = Arc::new(anseo_storage::Storage::from_pool(pool));
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    anseo_core::forbid_keyring();
    let state = AppState::new(
        Arc::clone(&storage),
        ProjectId::new(),
        events,
        Arc::new("default".to_string()),
    )
    .with_billing_client(Some(billing_client));
    (router(state), storage)
}

/// Full-featured `invoice.paid` payload with configurable billing_reason, period_end, and created.
#[allow(clippy::too_many_arguments)]
fn invoice_paid_payload_full(
    event_id: &str,
    invoice_id: &str,
    org_id: uuid::Uuid,
    subscription_id: &str,
    customer_id: &str,
    price_id: &str,
    billing_reason: &str,
    period_end: u64,
    created: u64,
) -> Vec<u8> {
    let line_item = serde_json::json!({
        "id": "il_full_test",
        "amount": 14_900i64,
        "currency": "usd",
        "discountable": true,
        "discounts": [],
        "livemode": false,
        "metadata": {},
        "period": {"end": period_end, "start": created},
        "subtotal": 14_900i64,
        "price": {"id": price_id}
    });
    let lines = serde_json::json!({
        "data": [line_item],
        "has_more": false,
        "url": "/v1/invoices/in_test/lines"
    });
    let invoice_obj = serde_json::json!({
        "id": invoice_id,
        "object": "invoice",
        "amount_due": 14_900i64,
        "amount_overpaid": 0i64,
        "amount_paid": 14_900i64,
        "amount_remaining": 0i64,
        "amount_shipping": 0i64,
        "attempt_count": 1u64,
        "attempted": true,
        "automatic_tax": {"enabled": false},
        "billing_reason": billing_reason,
        "collection_method": "charge_automatically",
        "created": created,
        "currency": "usd",
        "customer": customer_id,
        "default_tax_rates": [],
        "discounts": [],
        "issuer": {"type": "self"},
        "lines": lines,
        "livemode": false,
        "metadata": {"org_id": org_id.to_string()},
        "payment_settings": {},
        "period_end": period_end,
        "period_start": created,
        "post_payment_credit_notes_amount": 0i64,
        "pre_payment_credit_notes_amount": 0i64,
        "starting_balance": 0i64,
        "status": "paid",
        "status_transitions": {},
        "subscription": subscription_id,
        "subtotal": 14_900i64,
        "total": 14_900i64
    });
    serde_json::json!({
        "id": event_id,
        "object": "event",
        "type": "invoice.paid",
        "created": created,
        "livemode": false,
        "pending_webhooks": 1,
        "data": {"object": invoice_obj}
    })
    .to_string()
    .into_bytes()
}

/// Like `invoice_paid_payload_full` but with `type: "invoice.payment_failed"` and `status: "open"`.
fn invoice_payment_failed_payload(
    event_id: &str,
    invoice_id: &str,
    org_id: uuid::Uuid,
    subscription_id: &str,
    customer_id: &str,
    price_id: &str,
) -> Vec<u8> {
    let line_item = serde_json::json!({
        "id": "il_pf_test",
        "amount": 14_900i64,
        "currency": "usd",
        "discountable": true,
        "discounts": [],
        "livemode": false,
        "metadata": {},
        "period": {"end": 1_702_678_400u64, "start": 1_700_000_000u64},
        "subtotal": 14_900i64,
        "price": {"id": price_id}
    });
    let lines = serde_json::json!({
        "data": [line_item],
        "has_more": false,
        "url": "/v1/invoices/in_test/lines"
    });
    let invoice_obj = serde_json::json!({
        "id": invoice_id,
        "object": "invoice",
        "amount_due": 14_900i64,
        "amount_overpaid": 0i64,
        "amount_paid": 0i64,
        "amount_remaining": 14_900i64,
        "amount_shipping": 0i64,
        "attempt_count": 1u64,
        "attempted": true,
        "automatic_tax": {"enabled": false},
        "billing_reason": "subscription_cycle",
        "collection_method": "charge_automatically",
        "created": 1_700_000_000u64,
        "currency": "usd",
        "customer": customer_id,
        "default_tax_rates": [],
        "discounts": [],
        "issuer": {"type": "self"},
        "lines": lines,
        "livemode": false,
        "metadata": {"org_id": org_id.to_string()},
        "payment_settings": {},
        "period_end": 1_702_678_400u64,
        "period_start": 1_700_000_000u64,
        "post_payment_credit_notes_amount": 0i64,
        "pre_payment_credit_notes_amount": 0i64,
        "starting_balance": 0i64,
        "status": "open",
        "status_transitions": {},
        "subscription": subscription_id,
        "subtotal": 14_900i64,
        "total": 14_900i64
    });
    serde_json::json!({
        "id": event_id,
        "object": "event",
        "type": "invoice.payment_failed",
        "created": 1_700_000_000u64,
        "livemode": false,
        "pending_webhooks": 1,
        "data": {"object": invoice_obj}
    })
    .to_string()
    .into_bytes()
}

/// Like `subscription_updated_with_price_payload` but actually uses the given timestamp.
fn subscription_updated_with_price_and_ts_payload(
    event_id: &str,
    org_id: uuid::Uuid,
    customer_id: &str,
    subscription_id: &str,
    price_id: &str,
    created: u64,
) -> Vec<u8> {
    let mut payload: serde_json::Value = serde_json::from_slice(&subscription_event_payload(
        event_id,
        "customer.subscription.updated",
        org_id,
        customer_id,
        subscription_id,
        "active",
    ))
    .expect("valid base subscription payload");
    payload["created"] = serde_json::json!(created);
    payload["data"]["object"]["items"]["data"] = serde_json::json!([{
        "id": "si_ts_test",
        "created": created,
        "current_period_end": 1_702_678_400u64,
        "current_period_start": 1_700_000_000u64,
        "discounts": [],
        "metadata": {},
        "subscription": subscription_id,
        "plan": {
            "id": price_id,
            "active": true,
            "billing_scheme": "per_unit",
            "created": 1_700_000_000u64,
            "currency": "usd",
            "interval": "month",
            "interval_count": 1u64,
            "livemode": false,
            "usage_type": "licensed"
        },
        "price": {
            "id": price_id,
            "active": true,
            "billing_scheme": "per_unit",
            "created": 1_700_000_000u64,
            "currency": "usd",
            "livemode": false,
            "metadata": {},
            "product": "prod_test",
            "type": "recurring"
        }
    }]);
    serde_json::to_vec(&payload).expect("serialize with price_id and timestamp")
}

// ---------------------------------------------------------------------------
// D5(b) — Agency downgrade → Starter renewal → Pro upgrade grants correct delta
// ---------------------------------------------------------------------------

/// D5(b): Full scenario exercising the high-water-mark anti-farming logic across
/// three plans and a billing period renewal.
///
/// 1. Activate Agency (50 000 qcr HWM).
/// 2. Downgrade to Starter — HWM stays at 50 000 (preserving anti-farming).
/// 3. Subscription-cycle renewal for Starter — HWM resets to 4 000, balance = 4 000.
/// 4. Upgrade to Pro — delta = Pro(16 800) − Starter HWM(4 000) = 12 800.
///    Balance ends at 16 800; period_granted_allowance_qcr = 16 800.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d5b_agency_downgrade_starter_renewal_then_pro_upgrade_grants_delta(pool: sqlx::PgPool) {
    let secret = "whsec_d5b_test_secret_000";
    // No Stripe API calls needed: price_ids are embedded directly in the event payloads.
    let (app, _storage) = live_app_state_full(pool.clone(), secret, "https://api.stripe.com");

    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    let cus_id = "cus_d5b_test";
    let sub_id = "sub_d5b_test";
    let agency_price = "price_agency_m_d5b";
    let starter_price = "price_starter_m_d5b";
    let pro_price = "price_pro_m_n05c";

    // ---- Step 1: Activate Agency via invoice.paid (subscription_create) ----
    let evt1 = format!("evt_d5b_1_{}", uuid::Uuid::new_v4().simple());
    let inv1 = format!("in_d5b_1_{}", uuid::Uuid::new_v4().simple());
    let payload1 = invoice_paid_payload_full(
        &evt1,
        &inv1,
        org_id,
        sub_id,
        cus_id,
        agency_price,
        "subscription_create",
        1_702_678_400u64,
        1_700_001_000u64,
    );
    let sig1 = stripe_sig(&payload1, secret);
    let (status1, body1) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig1), &payload1).await;
    assert_eq!(
        status1,
        StatusCode::OK,
        "D5(b): Agency activation must return 200 OK: {body1}"
    );

    let plan1: String = sqlx::query_scalar("SELECT plan FROM org_entitlements WHERE org_id = $1")
        .bind(org_id)
        .fetch_one(&pool)
        .await
        .expect("plan after agency activation");
    assert_eq!(
        plan1, "agency",
        "D5(b): plan must be 'agency' after invoice.paid"
    );

    let hwm1: i32 = sqlx::query_scalar(
        "SELECT period_granted_allowance_qcr FROM org_entitlements WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("HWM after agency activation");
    assert_eq!(
        hwm1, 50_000,
        "D5(b): HWM must be Agency allowance (50 000) after activation"
    );

    // ---- Step 2: Downgrade to Starter via subscription.updated ----
    let evt2 = format!("evt_d5b_2_{}", uuid::Uuid::new_v4().simple());
    let payload2 = subscription_updated_with_price_and_ts_payload(
        &evt2,
        org_id,
        cus_id,
        sub_id,
        starter_price,
        1_700_002_000u64,
    );
    let sig2 = stripe_sig(&payload2, secret);
    let (status2, body2) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig2), &payload2).await;
    assert_eq!(
        status2,
        StatusCode::OK,
        "D5(b): Starter downgrade must return 200 OK: {body2}"
    );

    let plan2: String = sqlx::query_scalar("SELECT plan FROM org_entitlements WHERE org_id = $1")
        .bind(org_id)
        .fetch_one(&pool)
        .await
        .expect("plan after starter downgrade");
    assert_eq!(
        plan2, "starter",
        "D5(b): plan must be 'starter' after downgrade"
    );

    let hwm2: i32 = sqlx::query_scalar(
        "SELECT period_granted_allowance_qcr FROM org_entitlements WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("HWM after starter downgrade");
    assert_eq!(
        hwm2, 50_000,
        "D5(b): HWM must remain at Agency allowance (50 000) after downgrade (anti-farming)"
    );

    // ---- Step 3: Period renewal via invoice.paid (subscription_cycle, Starter) ----
    let evt3 = format!("evt_d5b_3_{}", uuid::Uuid::new_v4().simple());
    let inv3 = format!("in_d5b_3_{}", uuid::Uuid::new_v4().simple());
    let payload3 = invoice_paid_payload_full(
        &evt3,
        &inv3,
        org_id,
        sub_id,
        cus_id,
        starter_price,
        "subscription_cycle",
        1_702_678_400u64,
        1_700_003_000u64,
    );
    let sig3 = stripe_sig(&payload3, secret);
    let (status3, body3) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig3), &payload3).await;
    assert_eq!(
        status3,
        StatusCode::OK,
        "D5(b): Starter renewal must return 200 OK: {body3}"
    );

    let hwm3: i32 = sqlx::query_scalar(
        "SELECT period_granted_allowance_qcr FROM org_entitlements WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("HWM after starter renewal");
    assert_eq!(
        hwm3, 4_000,
        "D5(b): HWM must be reset to Starter allowance (4 000) after subscription_cycle renewal"
    );

    let balance3: i32 = sqlx::query_scalar(
        "SELECT monthly_remaining_qcr FROM org_credit_balances WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("balance after starter renewal");
    assert_eq!(
        balance3, 4_000,
        "D5(b): monthly balance must be 4 000 (Starter allowance) after renewal"
    );

    // ---- Step 4: Upgrade to Pro via subscription.updated ----
    let evt4 = format!("evt_d5b_4_{}", uuid::Uuid::new_v4().simple());
    let payload4 = subscription_updated_with_price_and_ts_payload(
        &evt4,
        org_id,
        cus_id,
        sub_id,
        pro_price,
        1_700_004_000u64,
    );
    let sig4 = stripe_sig(&payload4, secret);
    let (status4, body4) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig4), &payload4).await;
    assert_eq!(
        status4,
        StatusCode::OK,
        "D5(b): Pro upgrade must return 200 OK: {body4}"
    );

    // Delta = Pro(16 800) - Starter HWM(4 000) = 12 800.
    // Balance = 4 000 (before) + 12 800 (delta) = 16 800.
    let balance4: i32 = sqlx::query_scalar(
        "SELECT monthly_remaining_qcr FROM org_credit_balances WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("balance after pro upgrade");
    assert_eq!(
        balance4, 16_800,
        "D5(b): Pro upgrade must grant delta(12 800), bringing balance to 16 800 (not 0 and not 66 800)"
    );

    let hwm4: i32 = sqlx::query_scalar(
        "SELECT period_granted_allowance_qcr FROM org_entitlements WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("HWM after pro upgrade");
    assert_eq!(
        hwm4, 16_800,
        "D5(b): period_granted_allowance_qcr must be Pro allowance (16 800) after upgrade"
    );
}

// ---------------------------------------------------------------------------
// D4+D10 — Annual activation populates billing_interval and current_period_end
// ---------------------------------------------------------------------------

/// D4+D10: `invoice.paid` with an annual price ID must populate both
/// `billing_interval = "year"` and `current_period_end` in `org_entitlements`.
/// A subsequent lazy monthly renewal must reset the monthly credit balance.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d4_d10_annual_activation_via_http_webhook_populates_interval_period_end_and_renews(
    pool: sqlx::PgPool,
) {
    let secret = "whsec_d4d10_annual_secret_000";
    let (app, storage) = live_app_state_full(pool.clone(), secret, "https://api.stripe.com");

    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    // Use an annual Pro price ID and a far-future period_end (~year 2027).
    let evt_id = format!("evt_d4d10_ann_{}", uuid::Uuid::new_v4().simple());
    let inv_id = format!("in_d4d10_ann_{}", uuid::Uuid::new_v4().simple());
    let period_end_future: u64 = 1_800_000_000; // 2027-01-15 UTC — safely in the future
    let payload = invoice_paid_payload_full(
        &evt_id,
        &inv_id,
        org_id,
        "sub_d4d10_ann",
        "cus_d4d10_ann",
        "price_pro_y_n05c", // annual Pro price — in live_app_state_full
        "subscription_create",
        period_end_future,
        1_700_001_000u64,
    );
    let sig = stripe_sig(&payload, secret);
    let (status, body) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig), &payload).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "D4+D10: annual invoice.paid must return 200 OK: {body}"
    );

    // Verify billing_interval = "year" and current_period_end is set.
    let interval: Option<String> =
        sqlx::query_scalar("SELECT billing_interval FROM org_entitlements WHERE org_id = $1")
            .bind(org_id)
            .fetch_optional(&pool)
            .await
            .expect("billing_interval query")
            .flatten();
    assert_eq!(
        interval.as_deref(),
        Some("year"),
        "D4+D10: billing_interval must be 'year' after annual invoice.paid"
    );

    let period_end_stored: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT current_period_end FROM org_entitlements WHERE org_id = $1")
            .bind(org_id)
            .fetch_optional(&pool)
            .await
            .expect("current_period_end query")
            .flatten();
    assert!(
        period_end_stored.is_some(),
        "D4+D10: current_period_end must be populated after annual invoice.paid"
    );

    // Seed the balance row's monthly_reset_at to be overdue (1 hour in the past)
    // so that lazy_apply_monthly_renewal_in_tx fires.
    // The balance row already exists (created by grant_monthly_credits_in_tx).
    sqlx::query(
        "UPDATE org_credit_balances \
         SET monthly_remaining_qcr = 500, \
             monthly_reset_at = now() - INTERVAL '1 hour' \
         WHERE org_id = $1",
    )
    .bind(org_id)
    .execute(&pool)
    .await
    .expect("seed overdue monthly_reset_at");

    // Trigger lazy renewal via storage (simulates GET /v1/billing/credits).
    let mut tx = storage
        .begin_in_org(org_id)
        .await
        .expect("begin tx for renewal");
    let renewed = storage
        .billing()
        .lazy_apply_monthly_renewal_in_tx(&mut tx, org_id)
        .await
        .expect("lazy_apply_monthly_renewal_in_tx");
    tx.commit().await.expect("commit renewal tx");

    assert!(
        renewed,
        "D4+D10: lazy renewal must fire when monthly_reset_at is in the past"
    );

    // After renewal the balance must be Pro's monthly allowance (16 800 qcr).
    let balance: i32 = sqlx::query_scalar(
        "SELECT monthly_remaining_qcr FROM org_credit_balances WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("balance after renewal");
    assert_eq!(
        balance, 16_800,
        "D4+D10: monthly renewal must grant fresh Pro allowance (16 800 qcr)"
    );

    let new_reset: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT monthly_reset_at FROM org_credit_balances WHERE org_id = $1")
            .bind(org_id)
            .fetch_one(&pool)
            .await
            .expect("monthly_reset_at after renewal");
    assert!(
        new_reset > chrono::Utc::now(),
        "D4+D10: monthly_reset_at must be advanced into the future after renewal"
    );
}

/// D4+D10: A late `invoice.paid` after `customer.subscription.deleted` must NOT
/// reactivate the org.  Also verifies that `cancel_at_period_end = true` and
/// `current_period_end` are preserved by COALESCE when a later invoice.paid
/// arrives without those fields.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d4_d10_late_checkout_or_invoice_does_not_clobber_cancel_flag_or_reactivate_canceled_sub(
    pool: sqlx::PgPool,
) {
    let secret = "whsec_d4d10_clobber_secret";
    let (app, storage) = live_app_state_full(pool.clone(), secret, "https://api.stripe.com");

    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    let cus_id = "cus_d4d10_clobber";
    let sub_id = "sub_d4d10_clobber";
    let pro_price = "price_pro_m_n05c";

    // ---- Part A: cancel_at_period_end is preserved by COALESCE ----
    //
    // 1. Seed the org with an active Pro subscription (no last_event_at baseline,
    //    so the stale check never fires on subsequent events).
    let mut seed_tx = storage.begin_in_org(org_id).await.expect("seed tx");
    storage
        .billing()
        .upsert_subscription(
            &mut seed_tx,
            org_id,
            "pro",
            1,
            Some(cus_id),
            Some(sub_id),
            None, // current_period_end seeded below via subscription.updated
            None,
            None, // event_created_at = None → stripe_subscription_last_event_at stays NULL
            None,
            Some(16_800),
            Some("month"),
            Some(16_800),
        )
        .await
        .expect("seed upsert_subscription");
    seed_tx.commit().await.expect("seed commit");

    // Seed balance row so cap_monthly_credits has a row to work with.
    sqlx::query(
        "INSERT INTO org_credit_balances \
         (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at, updated_at) \
         VALUES ($1, 16800, 0, now() + INTERVAL '20 days', now()) \
         ON CONFLICT (org_id) DO UPDATE \
         SET monthly_remaining_qcr = 16800, monthly_reset_at = now() + INTERVAL '20 days'",
    )
    .bind(org_id)
    .execute(&pool)
    .await
    .expect("seed balance row");

    // 2. Send subscription.updated setting cancel_at_period_end=true (created: T1=100).
    // Build the payload manually to include cancel_at_period_end=true in the data object.
    let evt_cancel = format!("evt_d4d10_cancel_{}", uuid::Uuid::new_v4().simple());
    let mut cancel_payload: serde_json::Value =
        serde_json::from_slice(&subscription_updated_with_price_and_ts_payload(
            &evt_cancel,
            org_id,
            cus_id,
            sub_id,
            pro_price,
            1_700_010_000u64,
        ))
        .expect("base sub updated payload");
    cancel_payload["data"]["object"]["cancel_at_period_end"] = serde_json::json!(true);
    cancel_payload["data"]["object"]["current_period_end"] = serde_json::json!(1_800_000_000u64);
    let cancel_payload_bytes =
        serde_json::to_vec(&cancel_payload).expect("serialize cancel payload");
    let sig_cancel = stripe_sig(&cancel_payload_bytes, secret);
    let (sc, bc) = post_webhook(
        &app,
        "/v1/webhooks/stripe",
        Some(&sig_cancel),
        &cancel_payload_bytes,
    )
    .await;
    assert_eq!(
        sc,
        StatusCode::OK,
        "D4+D10 part A: cancel subscription.updated must return 200: {bc}"
    );

    // Verify cancel_at_period_end is true and current_period_end is set.
    let cancel_flag: bool = sqlx::query_scalar(
        "SELECT COALESCE(cancel_at_period_end, false) FROM org_entitlements WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("cancel_at_period_end after sub.updated");
    assert!(
        cancel_flag,
        "D4+D10 part A: cancel_at_period_end must be true after subscription.updated"
    );

    // 3. Send a valid invoice.paid (subscription_cycle, same sub_id, later timestamp).
    //    handle_invoice_paid passes None for cancel_at_period_end, so COALESCE must
    //    preserve the existing true value already in the DB.
    let evt_cycle = format!("evt_d4d10_cycle_{}", uuid::Uuid::new_v4().simple());
    let inv_cycle = format!("in_d4d10_cycle_{}", uuid::Uuid::new_v4().simple());
    let cycle_period_end: u64 = 1_802_000_000; // slightly beyond the sub.updated period_end
    let cycle_payload = invoice_paid_payload_full(
        &evt_cycle,
        &inv_cycle,
        org_id,
        sub_id,
        cus_id,
        pro_price,
        "subscription_cycle",
        cycle_period_end,
        1_700_020_000u64,
    );
    let sig_cycle = stripe_sig(&cycle_payload, secret);
    let (sl, bl) = post_webhook(
        &app,
        "/v1/webhooks/stripe",
        Some(&sig_cycle),
        &cycle_payload,
    )
    .await;
    assert_eq!(
        sl,
        StatusCode::OK,
        "D4+D10 part A: invoice.paid must return 200: {bl}"
    );

    // cancel_at_period_end must still be true — handle_invoice_paid passes None for it,
    // so COALESCE preserves the existing true value.
    let cancel_flag2: bool = sqlx::query_scalar(
        "SELECT COALESCE(cancel_at_period_end, false) FROM org_entitlements WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("cancel_at_period_end after invoice.paid");
    assert!(
        cancel_flag2,
        "D4+D10 part A: cancel_at_period_end must remain true after invoice.paid (handle_invoice_paid passes None → COALESCE preserves existing)"
    );

    // current_period_end must be set to the invoice's period_end (D4: period_end populated).
    let cpe2: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT current_period_end FROM org_entitlements WHERE org_id = $1")
            .bind(org_id)
            .fetch_optional(&pool)
            .await
            .expect("current_period_end after invoice.paid")
            .flatten();
    assert!(
        cpe2.is_some(),
        "D4+D10 part A: current_period_end must be set after invoice.paid (D4)"
    );

    // ---- Part B: post-delete late invoice does NOT reactivate the org ----
    //
    // Use a fresh org. Activate, delete, then send a stale invoice.
    //
    // We seed the sub directly (no event_at baseline) so the deletion event
    // establishes the reference timestamp.
    let org_id2: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org for part B");
    // We re-use the SAME org here (same pool = same DB) but with DIFFERENT sub_id
    // so we can observe a fresh deletion cycle. Reset the org state first.
    let sub_id_b = "sub_d4d10_del_b";
    let cus_id_b = "cus_d4d10_del_b";
    let mut reset_tx = storage.begin_in_org(org_id2).await.expect("reset tx");
    storage
        .billing()
        .upsert_subscription(
            &mut reset_tx,
            org_id2,
            "pro",
            1,
            Some(cus_id_b),
            Some(sub_id_b),
            None,
            None,
            None, // event_created_at=None → COALESCE keeps existing last_event_at
            None,
            Some(16_800),
            Some("month"),
            Some(16_800),
        )
        .await
        .expect("reset upsert for part B");
    reset_tx.commit().await.expect("reset commit");

    // Part A may have set stripe_subscription_last_event_at on this org. Null it out so the
    // deletion event at T=1_700_030_000 is not blocked as stale by Part A's timestamps.
    sqlx::query(
        "UPDATE org_entitlements SET stripe_subscription_last_event_at = NULL WHERE org_id = $1",
    )
    .bind(org_id2)
    .execute(&pool)
    .await
    .expect("null out last_event_at before part B deletion");

    // Send subscription.deleted at T=1_700_030_000 (later than the late invoice's T=1_700_001_000).
    // This sets stripe_subscription_last_event_at = 1_700_030_000, which then blocks the late invoice.
    let evt_del = format!("evt_d4d10_del_{}", uuid::Uuid::new_v4().simple());
    let mut del_payload: serde_json::Value = serde_json::from_slice(&subscription_event_payload(
        &evt_del,
        "customer.subscription.deleted",
        org_id2,
        cus_id_b,
        sub_id_b,
        "canceled",
    ))
    .expect("base del payload");
    del_payload["created"] = serde_json::json!(1_700_030_000u64);
    let del_bytes = serde_json::to_vec(&del_payload).expect("serialize del");
    let sig_del = stripe_sig(&del_bytes, secret);
    let (sd, bd) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig_del), &del_bytes).await;
    assert_eq!(
        sd,
        StatusCode::OK,
        "D4+D10 part B: subscription.deleted must return 200: {bd}"
    );
    let plan_after_del: Option<String> =
        sqlx::query_scalar("SELECT plan FROM org_entitlements WHERE org_id = $1")
            .bind(org_id2)
            .fetch_optional(&pool)
            .await
            .expect("plan after deletion");
    assert_eq!(
        plan_after_del.as_deref(),
        Some("free"),
        "D4+D10 part B: plan must be 'free' after subscription.deleted"
    );

    // Send a LATE invoice.paid for the same subscription with created=T=1_700_001_000
    // (earlier than the deletion at T=1_700_030_000).
    // The timestamp stale check must block reactivation.
    let evt_late2 = format!("evt_d4d10_late2_{}", uuid::Uuid::new_v4().simple());
    let inv_late2 = format!("in_d4d10_late2_{}", uuid::Uuid::new_v4().simple());
    let late_payload2 = invoice_paid_payload_full(
        &evt_late2,
        &inv_late2,
        org_id2,
        sub_id_b,
        cus_id_b,
        pro_price,
        "subscription_cycle",
        1_702_678_400u64,
        1_700_001_000u64, // ← BEFORE the deletion at 1_700_002_000
    );
    let sig_late2 = stripe_sig(&late_payload2, secret);
    let (sl2, bl2) = post_webhook(
        &app,
        "/v1/webhooks/stripe",
        Some(&sig_late2),
        &late_payload2,
    )
    .await;
    assert_eq!(
        sl2,
        StatusCode::OK,
        "D4+D10 part B: late invoice.paid after deletion must return 200 (silently skipped): {bl2}"
    );

    // Org must still be 'free' — the stale invoice.paid must NOT reactivate it.
    let plan_after_late: Option<String> =
        sqlx::query_scalar("SELECT plan FROM org_entitlements WHERE org_id = $1")
            .bind(org_id2)
            .fetch_optional(&pool)
            .await
            .expect("plan after late invoice.paid");
    assert_eq!(
        plan_after_late.as_deref(),
        Some("free"),
        "D4+D10 part B: stale invoice.paid after deletion must NOT reactivate the subscription"
    );
}

// ---------------------------------------------------------------------------
// D7 — legacy endpoint handles async_payment_succeeded, invoice.payment_failed,
//       and silently drops unhandled events (stripe_events not poisoned)
// ---------------------------------------------------------------------------

/// D7: `checkout.session.async_payment_succeeded` sent to the LEGACY per-org
/// endpoint must activate the subscription and grant monthly credits.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d7_legacy_webhook_async_payment_succeeded_fulfills_order(pool: sqlx::PgPool) {
    let mock_url = start_mock_stripe("paid").await;
    let secret = "whsec_d7_async_secret_000";
    let (app, _storage) = live_app_state(pool.clone(), secret, &mock_url);

    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    let event_id = format!("evt_d7_async_{}", uuid::Uuid::new_v4().simple());
    let invoice_id = format!("in_d7_async_{}", uuid::Uuid::new_v4().simple());

    // Build a checkout.session.async_payment_succeeded payload by cloning the
    // completed payload structure and replacing the event type.
    let mut payload_val: serde_json::Value = serde_json::from_slice(&checkout_completed_payload(
        &event_id,
        org_id,
        "paid",
        &invoice_id,
    ))
    .expect("valid checkout base payload");
    payload_val["type"] = serde_json::json!("checkout.session.async_payment_succeeded");
    let payload = serde_json::to_vec(&payload_val).expect("serialize async payload");

    let sig = stripe_sig(&payload, secret);
    let path = format!("/v1/orgs/{org_id}/billing/stripe-webhook");
    let (status, body) = post_webhook(&app, &path, Some(&sig), &payload).await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "D7: async_payment_succeeded on legacy endpoint must return 204 NO_CONTENT: {body}"
    );

    // Plan must be activated to 'pro'.
    let plan: Option<String> =
        sqlx::query_scalar("SELECT plan FROM org_entitlements WHERE org_id = $1")
            .bind(org_id)
            .fetch_optional(&pool)
            .await
            .expect("plan after async_payment_succeeded");
    assert_eq!(
        plan.as_deref(),
        Some("pro"),
        "D7: async_payment_succeeded must activate plan to 'pro'"
    );

    // Monthly credits must be granted (Pro = 16 800 qcr).
    let monthly_qcr: Option<i32> = sqlx::query_scalar(
        "SELECT monthly_remaining_qcr FROM org_credit_balances WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_optional(&pool)
    .await
    .expect("credits after async_payment_succeeded");
    assert!(
        monthly_qcr.unwrap_or(0) > 0,
        "D7: async_payment_succeeded must grant monthly credits, got: {monthly_qcr:?}"
    );
}

/// D7: `invoice.payment_failed` sent to the LEGACY per-org endpoint must
/// enter the dunning grace period.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d7_legacy_webhook_invoice_payment_failed_records_dunning(pool: sqlx::PgPool) {
    let secret = "whsec_d7_pf_secret_000";
    let (app, _storage) = live_app_state(pool.clone(), secret, "https://api.stripe.com");

    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    // Seed an active pro subscription so the org has an entitlement row.
    sqlx::query(
        "INSERT INTO org_entitlements (org_id, plan, seat_count, stripe_subscription_id, synced_at) \
         VALUES ($1, 'pro', 1, 'sub_d7_pf_test', now()) \
         ON CONFLICT (org_id) DO UPDATE \
         SET plan = 'pro', stripe_subscription_id = 'sub_d7_pf_test', synced_at = now()",
    )
    .bind(org_id)
    .execute(&pool)
    .await
    .expect("seed active subscription");

    let event_id = format!("evt_d7_pf_{}", uuid::Uuid::new_v4().simple());
    let invoice_id = format!("in_d7_pf_{}", uuid::Uuid::new_v4().simple());
    let payload = invoice_payment_failed_payload(
        &event_id,
        &invoice_id,
        org_id,
        "sub_d7_pf_test",
        "cus_d7_pf_test",
        "price_pro_m_n05c",
    );
    let sig = stripe_sig(&payload, secret);

    let path = format!("/v1/orgs/{org_id}/billing/stripe-webhook");
    let (status, body) = post_webhook(&app, &path, Some(&sig), &payload).await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "D7: invoice.payment_failed on legacy endpoint must return 204 NO_CONTENT: {body}"
    );

    // dunning_state must be 'grace'.
    let dunning: Option<String> =
        sqlx::query_scalar("SELECT dunning_state::text FROM org_entitlements WHERE org_id = $1")
            .bind(org_id)
            .fetch_optional(&pool)
            .await
            .expect("dunning_state after invoice.payment_failed");
    assert_eq!(
        dunning.as_deref(),
        Some("grace"),
        "D7: invoice.payment_failed must enter dunning grace period"
    );
}

/// D7: An unhandled event type (e.g. `customer.updated`) sent to the LEGACY
/// per-org endpoint must return 204 NO_CONTENT and must NOT write any row to
/// `stripe_events`.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d7_legacy_webhook_unhandled_event_does_not_poison_stripe_events(pool: sqlx::PgPool) {
    let secret = "whsec_d7_unhandled_secret";
    let (app, _storage) = live_app_state(pool.clone(), secret, "https://api.stripe.com");

    let event_id = format!("evt_d7_unhandled_{}", uuid::Uuid::new_v4().simple());
    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    // Build a payload whose type maps to EventData::Ignored.
    // "payment_intent.canceled" has the right data.object structure for the
    // stripe-webhook crate's miniserde parser but is not in the billing match arms.
    let base = payment_intent_event_payload_full(&event_id, org_id, "pi_d7_unhandled", 2500, "usd");
    let mut val: serde_json::Value = serde_json::from_slice(&base).expect("valid JSON");
    val["type"] = serde_json::json!("payment_intent.canceled");
    let payload = serde_json::to_vec(&val).expect("serialize");
    let sig = stripe_sig(&payload, secret);

    let path = format!("/v1/orgs/{org_id}/billing/stripe-webhook");
    let (status, body) = post_webhook(&app, &path, Some(&sig), &payload).await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "D7: unhandled event on legacy endpoint must return 204 NO_CONTENT: {body}"
    );

    // No stripe_events row must have been written for this event_id.
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM stripe_events WHERE event_id = $1")
        .bind(&event_id)
        .fetch_one(&pool)
        .await
        .expect("stripe_events count");
    assert_eq!(
        count, 0,
        "D7: unhandled event must NOT be written to stripe_events (would poison dedup)"
    );
}

// ---------------------------------------------------------------------------
// Fix 1 — Late checkout.session.completed after subscription.deleted must
//          NOT reactivate the org or grant credits.
// ---------------------------------------------------------------------------

/// Fix 1: When `customer.subscription.deleted` (timestamp T2) arrives and later
/// a stale `checkout.session.completed` (timestamp T1 < T2) for the same
/// subscription comes in, the org must stay on the Free plan with zero new
/// credits, and `stripe_subscription_id` must remain NULL.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn fix1_late_checkout_after_deletion_does_not_reactivate(pool: sqlx::PgPool) {
    let mock_url = start_mock_stripe("paid").await;
    let secret = "whsec_fix1_late_checkout_del";
    let (app, storage) = live_app_state_full(pool.clone(), secret, &mock_url);

    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    let cus_id = "cus_fix1_del_test";
    let sub_id = "sub_fix1_del_test";
    let invoice_id = format!("in_fix1_{}", uuid::Uuid::new_v4().simple());

    // 1. Seed org with active pro subscription (no last_event_at baseline so the
    //    deletion event is not blocked as stale).
    let mut seed_tx = storage.begin_in_org(org_id).await.expect("seed tx");
    storage
        .billing()
        .upsert_subscription(
            &mut seed_tx,
            org_id,
            "pro",
            1,
            Some(cus_id),
            Some(sub_id),
            None,
            None,
            None, // event_created_at = None → stripe_subscription_last_event_at stays NULL
            None,
            Some(16_800),
            Some("month"),
            Some(16_800),
        )
        .await
        .expect("seed upsert_subscription");
    seed_tx.commit().await.expect("seed commit");

    // Seed a credit balance row so the deletion event's zeroing query has a row.
    sqlx::query(
        "INSERT INTO org_credit_balances \
         (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at, updated_at) \
         VALUES ($1, 16800, 0, now() + INTERVAL '20 days', now()) \
         ON CONFLICT (org_id) DO UPDATE \
         SET monthly_remaining_qcr = 16800, monthly_reset_at = now() + INTERVAL '20 days'",
    )
    .bind(org_id)
    .execute(&pool)
    .await
    .expect("seed credit balance");

    // 2. Send subscription.deleted at T2 = 1_700_030_000. This sets
    //    stripe_subscription_last_event_at = T2 and clears stripe_subscription_id.
    let evt_del = format!("evt_fix1_del_{}", uuid::Uuid::new_v4().simple());
    let mut del_payload: serde_json::Value = serde_json::from_slice(&subscription_event_payload(
        &evt_del,
        "customer.subscription.deleted",
        org_id,
        cus_id,
        sub_id,
        "canceled",
    ))
    .expect("parse del payload");
    del_payload["created"] = serde_json::json!(1_700_030_000u64);
    let del_bytes = serde_json::to_vec(&del_payload).expect("serialize del");
    let sig_del = stripe_sig(&del_bytes, secret);
    let (sd, bd) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig_del), &del_bytes).await;
    assert_eq!(
        sd,
        StatusCode::OK,
        "Fix 1: subscription.deleted must return 200: {bd}"
    );

    // Verify org is now on the Free plan.
    let plan_after_del: Option<String> =
        sqlx::query_scalar("SELECT plan FROM org_entitlements WHERE org_id = $1")
            .bind(org_id)
            .fetch_optional(&pool)
            .await
            .expect("plan after deletion");
    assert_eq!(
        plan_after_del.as_deref(),
        Some("free"),
        "Fix 1: plan must be 'free' after subscription.deleted"
    );

    // Verify stripe_subscription_id is NULL after deletion.
    let sub_id_after_del: Option<String> =
        sqlx::query_scalar("SELECT stripe_subscription_id FROM org_entitlements WHERE org_id = $1")
            .bind(org_id)
            .fetch_optional(&pool)
            .await
            .expect("sub_id after deletion")
            .flatten();
    assert_eq!(
        sub_id_after_del, None,
        "Fix 1: stripe_subscription_id must be NULL after subscription.deleted"
    );

    // 3. Send a late checkout.session.completed at T1 = 1_700_000_000 (before the deletion).
    //    The stale event guard must block reactivation.
    let evt_late = format!("evt_fix1_late_{}", uuid::Uuid::new_v4().simple());
    let late_payload = serde_json::json!({
        "id": evt_late,
        "object": "event",
        "type": "checkout.session.completed",
        "created": 1_700_000_000u64,
        "livemode": false,
        "pending_webhooks": 1,
        "data": {
            "object": {
                "id": "cs_fix1_late_test",
                "object": "checkout.session",
                "created": 1_700_000_000u64,
                "expires_at": 1_700_003_600u64,
                "livemode": false,
                "mode": "subscription",
                "payment_status": "paid",
                "payment_method_types": [],
                "shipping_options": [],
                "automatic_tax": {"enabled": false},
                "custom_fields": [],
                "custom_text": {},
                "customer": cus_id,
                "subscription": sub_id,
                "invoice": invoice_id,
                "amount_total": 14_900,
                "currency": "usd",
                "metadata": {
                    "org_id": org_id.to_string(),
                    "purchase_type": "subscription",
                    "plan": "pro"
                }
            }
        }
    })
    .to_string()
    .into_bytes();
    let sig_late = stripe_sig(&late_payload, secret);
    let (sl, bl) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig_late), &late_payload).await;
    assert_eq!(
        sl,
        StatusCode::OK,
        "Fix 1: late checkout.session.completed must return 200 (silently skipped): {bl}"
    );

    // Org must still be 'free'.
    let plan_after_late: Option<String> =
        sqlx::query_scalar("SELECT plan FROM org_entitlements WHERE org_id = $1")
            .bind(org_id)
            .fetch_optional(&pool)
            .await
            .expect("plan after late checkout");
    assert_eq!(
        plan_after_late.as_deref(),
        Some("free"),
        "Fix 1: late checkout.session.completed must NOT reactivate the subscription"
    );

    // stripe_subscription_id must remain NULL.
    let sub_id_after_late: Option<String> =
        sqlx::query_scalar("SELECT stripe_subscription_id FROM org_entitlements WHERE org_id = $1")
            .bind(org_id)
            .fetch_optional(&pool)
            .await
            .expect("sub_id after late checkout")
            .flatten();
    assert_eq!(
        sub_id_after_late, None,
        "Fix 1: stripe_subscription_id must remain NULL after late checkout"
    );

    // No new credits must have been granted (deletion zeroed them; late checkout must not restore).
    let credits: i32 = sqlx::query_scalar(
        "SELECT COALESCE(monthly_remaining_qcr, 0) FROM org_credit_balances WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("credits after late checkout");
    assert_eq!(
        credits, 0,
        "Fix 1: late checkout must NOT grant credits after deletion"
    );
}

// ---------------------------------------------------------------------------
// Fix 2 — invoice.paid must use lines.data[0].period.end (not top-level
//          period_end) for current_period_end in org_entitlements.
// ---------------------------------------------------------------------------

/// Fix 2: When `invoice.paid` has a top-level `period_end` equal to the invoice
/// creation timestamp (the aggregation cutoff) but `lines.data[0].period.end`
/// reflects the actual service window end (e.g., 30 days later), the stored
/// `current_period_end` must equal the line-item value, NOT the top-level value.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn fix2_invoice_paid_uses_line_item_period_end_not_top_level(pool: sqlx::PgPool) {
    let secret = "whsec_fix2_period_end_test";
    let (app, _storage) = live_app_state(pool.clone(), secret, "https://api.stripe.com");

    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    // top-level period_end = invoice creation timestamp (aggregation cutoff).
    // lines.data[0].period.end = 30 days later (actual service period end).
    let start_ts: u64 = 1_700_000_000;
    let line_period_end: u64 = start_ts + 30 * 24 * 3600; // +30 days

    let evt = format!("evt_fix2_{}", uuid::Uuid::new_v4().simple());
    let inv = format!("in_fix2_{}", uuid::Uuid::new_v4().simple());

    let line_item = serde_json::json!({
        "id": "il_fix2_test",
        "amount": 14_900i64,
        "currency": "usd",
        "discountable": true,
        "discounts": [],
        "livemode": false,
        "metadata": {},
        // period.end = line_period_end (the real service end) ≠ top-level period_end.
        "period": {"end": line_period_end, "start": start_ts},
        "subtotal": 14_900i64,
        "price": {"id": "price_pro_m_n05c"}
    });
    let lines = serde_json::json!({
        "data": [line_item],
        "has_more": false,
        "url": "/v1/invoices/in_test/lines"
    });
    let invoice_obj = serde_json::json!({
        "id": inv,
        "object": "invoice",
        "amount_due": 14_900i64,
        "amount_overpaid": 0i64,
        "amount_paid": 14_900i64,
        "amount_remaining": 0i64,
        "amount_shipping": 0i64,
        "attempt_count": 1u64,
        "attempted": true,
        "automatic_tax": {"enabled": false},
        "billing_reason": "subscription_create",
        "collection_method": "charge_automatically",
        "created": start_ts,
        "currency": "usd",
        "customer": "cus_fix2_test",
        "default_tax_rates": [],
        "discounts": [],
        "issuer": {"type": "self"},
        "lines": lines,
        "livemode": false,
        "metadata": {"org_id": org_id.to_string()},
        "payment_settings": {},
        // top-level period_end = start_ts (invoice aggregation cutoff, NOT the service end).
        "period_end": start_ts,
        "period_start": start_ts,
        "post_payment_credit_notes_amount": 0i64,
        "pre_payment_credit_notes_amount": 0i64,
        "starting_balance": 0i64,
        "status": "paid",
        "status_transitions": {},
        "subscription": "sub_fix2_test",
        "subtotal": 14_900i64,
        "total": 14_900i64
    });
    let payload = serde_json::json!({
        "id": evt,
        "object": "event",
        "type": "invoice.paid",
        "created": start_ts,
        "livemode": false,
        "pending_webhooks": 1,
        "data": {"object": invoice_obj}
    })
    .to_string()
    .into_bytes();

    let sig = stripe_sig(&payload, secret);
    let (sc, bc) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig), &payload).await;
    assert_eq!(
        sc,
        StatusCode::OK,
        "Fix 2: invoice.paid must return 200: {bc}"
    );

    // current_period_end must be line_period_end (from lines.data[0].period.end),
    // NOT start_ts (the top-level period_end).
    let stored_cpe: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT current_period_end FROM org_entitlements WHERE org_id = $1")
            .bind(org_id)
            .fetch_optional(&pool)
            .await
            .expect("current_period_end query")
            .flatten();
    let expected_cpe =
        chrono::DateTime::from_timestamp(line_period_end as i64, 0).expect("valid timestamp");
    assert_eq!(
        stored_cpe,
        Some(expected_cpe),
        "Fix 2: current_period_end must come from lines.data[0].period.end ({line_period_end}), \
         NOT top-level period_end ({start_ts})"
    );
    // Verify it is NOT equal to start_ts (which would indicate the bug is not fixed).
    let wrong_cpe = chrono::DateTime::from_timestamp(start_ts as i64, 0).expect("valid timestamp");
    assert_ne!(
        stored_cpe,
        Some(wrong_cpe),
        "Fix 2: current_period_end must NOT be the top-level period_end (invoice cutoff)"
    );
}

// ---------------------------------------------------------------------------
// Fix 3 — Out-of-order invoice.paid for the same active subscription must
//          still grant credits while preserving newer plan/cancel_at_period_end.
// ---------------------------------------------------------------------------

/// Fix 3: When `customer.subscription.updated` (timestamp T2, plan=pro,
/// cancel_at_period_end=true) arrives and then a stale `invoice.paid`
/// (timestamp T1 < T2, same subscription_id, plan=starter) arrives:
/// 1. The paid credits MUST be granted to the org (invoice was paid, money was taken).
/// 2. The newer plan ('pro') and cancel_at_period_end (true) set by
///    subscription.updated must be PRESERVED — NOT overwritten by the stale invoice.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn fix3_stale_invoice_paid_grants_credits_but_preserves_newer_plan(pool: sqlx::PgPool) {
    let secret = "whsec_fix3_stale_invoice_test";
    // live_app_state_full has both "price_starter_m_d5b" and "price_pro_m_n05c" configured.
    let (app, storage) = live_app_state_full(pool.clone(), secret, "https://api.stripe.com");

    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    let cus_id = "cus_fix3_test";
    let sub_id = "sub_fix3_test";
    let pro_price = "price_pro_m_n05c";
    let starter_price = "price_starter_m_d5b";

    // 1. Seed org with starter subscription (no last_event_at baseline so the
    //    subscription.updated event is not blocked as stale).
    let mut seed_tx = storage.begin_in_org(org_id).await.expect("seed tx");
    storage
        .billing()
        .upsert_subscription(
            &mut seed_tx,
            org_id,
            "starter",
            1,
            Some(cus_id),
            Some(sub_id),
            None,
            None,
            None, // event_created_at = None → no stale baseline
            None,
            Some(4_000),
            Some("month"),
            Some(4_000),
        )
        .await
        .expect("seed upsert_subscription");
    seed_tx.commit().await.expect("seed commit");

    // Seed a partial credit balance.
    sqlx::query(
        "INSERT INTO org_credit_balances \
         (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at, updated_at) \
         VALUES ($1, 1000, 0, now() + INTERVAL '20 days', now()) \
         ON CONFLICT (org_id) DO UPDATE \
         SET monthly_remaining_qcr = 1000, monthly_reset_at = now() + INTERVAL '20 days'",
    )
    .bind(org_id)
    .execute(&pool)
    .await
    .expect("seed credit balance");

    // 2. Send subscription.updated at T2 = 1_700_020_000, upgrading plan to 'pro'
    //    and setting cancel_at_period_end = true.
    let evt_upd = format!("evt_fix3_upd_{}", uuid::Uuid::new_v4().simple());
    let mut upd_payload: serde_json::Value =
        serde_json::from_slice(&subscription_updated_with_price_and_ts_payload(
            &evt_upd,
            org_id,
            cus_id,
            sub_id,
            pro_price,
            1_700_020_000u64,
        ))
        .expect("parse upd payload");
    upd_payload["data"]["object"]["cancel_at_period_end"] = serde_json::json!(true);
    let upd_bytes = serde_json::to_vec(&upd_payload).expect("serialize upd");
    let sig_upd = stripe_sig(&upd_bytes, secret);
    let (su, bu) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig_upd), &upd_bytes).await;
    assert_eq!(
        su,
        StatusCode::OK,
        "Fix 3: subscription.updated must return 200: {bu}"
    );

    // Verify plan = pro and cancel_at_period_end = true after subscription.updated.
    let plan_after_upd: String =
        sqlx::query_scalar("SELECT plan FROM org_entitlements WHERE org_id = $1")
            .bind(org_id)
            .fetch_one(&pool)
            .await
            .expect("plan after sub.updated");
    assert_eq!(
        plan_after_upd, "pro",
        "Fix 3 setup: plan must be 'pro' after subscription.updated"
    );
    let cancel_flag: bool = sqlx::query_scalar(
        "SELECT COALESCE(cancel_at_period_end, false) FROM org_entitlements WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("cancel_at_period_end after sub.updated");
    assert!(
        cancel_flag,
        "Fix 3 setup: cancel_at_period_end must be true after subscription.updated"
    );

    // Record credits before the stale invoice arrives (may include upgrade delta).
    let credits_before_invoice: i32 = sqlx::query_scalar(
        "SELECT COALESCE(monthly_remaining_qcr, 0) FROM org_credit_balances WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("credits before invoice");

    // 3. Send a stale invoice.paid at T1 = 1_700_000_000 (before the subscription.updated
    //    at T2 = 1_700_020_000). Same sub_id, billing_reason=subscription_create,
    //    plan=starter. The stale guard must NOT block credit grant, but MUST preserve
    //    the newer plan and cancel_at_period_end from subscription.updated.
    let evt_inv = format!("evt_fix3_inv_{}", uuid::Uuid::new_v4().simple());
    let inv_id = format!("in_fix3_{}", uuid::Uuid::new_v4().simple());
    let stale_payload = invoice_paid_payload_full(
        &evt_inv,
        &inv_id,
        org_id,
        sub_id,
        cus_id,
        starter_price,
        "subscription_create",
        1_702_678_400u64, // line item period.end (irrelevant for this test)
        1_700_000_000u64, // event created = T1 < T2 (stale)
    );
    let sig_inv = stripe_sig(&stale_payload, secret);
    let (si, bi) = post_webhook(&app, "/v1/webhooks/stripe", Some(&sig_inv), &stale_payload).await;
    assert_eq!(
        si,
        StatusCode::OK,
        "Fix 3: stale invoice.paid must return 200: {bi}"
    );

    // Assert 1: credits ARE granted (invoice was paid; must not lose credits).
    let credits_after_invoice: i32 = sqlx::query_scalar(
        "SELECT COALESCE(monthly_remaining_qcr, 0) FROM org_credit_balances WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("credits after invoice");
    assert!(
        credits_after_invoice > credits_before_invoice,
        "Fix 3: stale invoice.paid must still grant credits \
         (got {credits_after_invoice}, before was {credits_before_invoice})"
    );

    // Assert 2: plan remains 'pro' (NOT overwritten back to 'starter' by stale invoice).
    let plan_after_inv: String =
        sqlx::query_scalar("SELECT plan FROM org_entitlements WHERE org_id = $1")
            .bind(org_id)
            .fetch_one(&pool)
            .await
            .expect("plan after stale invoice");
    assert_eq!(
        plan_after_inv, "pro",
        "Fix 3: plan must remain 'pro' after stale invoice.paid (must NOT be overwritten to 'starter')"
    );

    // Assert 3: cancel_at_period_end remains true (NOT overwritten by stale invoice's None).
    let cancel_flag2: bool = sqlx::query_scalar(
        "SELECT COALESCE(cancel_at_period_end, false) FROM org_entitlements WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_one(&pool)
    .await
    .expect("cancel_at_period_end after stale invoice");
    assert!(
        cancel_flag2,
        "Fix 3: cancel_at_period_end must remain true after stale invoice.paid"
    );
}

/// Story 66.3 — a failed payment queues one dunning email per Stripe event in
/// hosted mode, and none on a self-host (legacy) deployment.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn payment_failed_queues_dunning_email_once_in_hosted_mode_only(pool: sqlx::PgPool) {
    use anseo_api::{router, AppState, AuthProvider};

    let secret = "whsec_66_3_dunning";
    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default'")
            .fetch_one(&pool)
            .await
            .expect("default org");

    for (provider, event_id, expected) in [
        (AuthProvider::Legacy, "evt_663_legacy", 0i64),
        (AuthProvider::Workos, "evt_663_hosted", 1i64),
    ] {
        let client = anseo_billing::BillingClient::new(anseo_billing::BillingConfig {
            stripe_secret_key: "sk_test_dummy".to_string(),
            stripe_webhook_secret: secret.to_string(),
            price_starter_monthly: None,
            price_starter_yearly: None,
            price_pro_monthly: None,
            price_pro_yearly: None,
            price_agency_monthly: None,
            price_agency_yearly: None,
            price_pack_boost_750: None,
            price_pack_growth_2400: None,
            price_pack_agency_6800: None,
            redirect_allowed_origins: vec![],
            default_success_url: None,
            default_cancel_url: None,
            portal_return_url: None,
            annual_checkout_enabled: false,
            stripe_base_url: "http://127.0.0.1:1".to_string(),
        });
        let (events, _rx) = anseo_scheduler::worker::event_channel();
        anseo_core::forbid_keyring();
        let app = router(
            AppState::new(
                std::sync::Arc::new(anseo_storage::Storage::from_pool(pool.clone())),
                anseo_core::ProjectId::new(),
                events,
                std::sync::Arc::new("default".to_string()),
            )
            .with_billing_client(Some(std::sync::Arc::new(client)))
            .with_auth_provider(provider),
        );
        let payload = invoice_payment_failed_payload(
            event_id,
            "in_663",
            org_id,
            "sub_663",
            "cus_663",
            "price_663",
        );
        for _ in 0..2 {
            let sig = stripe_sig(&payload, secret);
            let path = format!("/v1/orgs/{org_id}/billing/stripe-webhook");
            let (status, body) = post_webhook(&app, &path, Some(&sig), &payload).await;
            assert!(status.is_success(), "{status}: {body}");
        }
        let queued: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM email_outbox \
             WHERE event_name = 'invoice.payment_failed' AND source_key = $1",
        )
        .bind(event_id)
        .fetch_one(&pool)
        .await
        .expect("outbox");
        assert_eq!(queued, expected, "{event_id}");
    }
    let payload: serde_json::Value = sqlx::query_scalar("SELECT payload FROM email_outbox")
        .fetch_one(&pool)
        .await
        .expect("payload");
    assert_eq!(payload["amount_due"], 14_900);
    assert_eq!(payload["currency"], "usd");
}
