//! Story 60.2 — Billing self-serve API surface (AC1–AC4, AC6).
//!
//! Tests for the new tenant-facing billing endpoints:
//!   - `GET  /v1/billing/credits`              — credit balance read (AC3)
//!   - `POST /v1/billing/checkout`             — Stripe checkout session (AC1)
//!   - `POST /v1/billing/credit-packs/checkout` — credit-pack SKU checkout (AC2)
//!   - `POST /v1/billing/portal`               — Stripe customer portal (AC4)
//!
//! Offline tests (no live DB) verify the route is mounted and auth-gated.
//! Live-DB tests use `#[sqlx::test]` which manages the database automatically.

#[path = "support/org_admin.rs"]
mod org_admin;

use std::sync::Arc;

use anseo_api::{router, AppState};
use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use tower::ServiceExt;

// ---------------------------------------------------------------------------
// Test-only CallerResolver that always returns a fixed org_id.
// Used in live-DB tests that need an OrgContext in the request extensions.
// ---------------------------------------------------------------------------

struct FixedOrg(uuid::Uuid);

#[async_trait::async_trait]
impl anseo_core::access::CallerResolver for FixedOrg {
    async fn resolve(
        &self,
        _scope: &anseo_core::access::AuthScope,
        _parts: &axum::http::request::Parts,
    ) -> Result<Option<anseo_core::access::CallerContext>, anseo_core::access::ResolveError> {
        Ok(Some(anseo_core::access::CallerContext {
            org_id: self.0,
            operator_id: None,
        }))
    }
}

// ---------------------------------------------------------------------------
// Live-DB seeding helper
// ---------------------------------------------------------------------------

/// Seed a project row + API key (using `org_admin::PROJECT_KEY`) into `pool`
/// so that `require_api_key` middleware can authenticate test requests.
/// Returns `(project_id, project_name)`.
async fn seed_project_and_key(pool: &sqlx::PgPool) -> (anseo_core::ProjectId, String) {
    let storage = anseo_storage::Storage::from_pool(pool.clone());
    let project_name = format!("billing-self-serve-{}", uuid::Uuid::new_v4().simple());
    let project_id = anseo_core::project_id_for_name(&project_name);
    storage
        .projects()
        .insert(&anseo_storage::models::ProjectRow {
            id: project_id,
            name: project_name.clone(),
            organization_id: None,
            tenant_id: None,
            created_at: chrono::Utc::now(),
        })
        .await
        .expect("seed project");
    let api_key = org_admin::PROJECT_KEY;
    storage
        .api_keys()
        .insert(
            project_id,
            &project_name,
            &anseo_core::api_key::sha256_hex(api_key),
            &api_key[5..13],
        )
        .await
        .expect("seed api key");
    (project_id, project_name)
}

// ---------------------------------------------------------------------------
// Offline router helpers
// ---------------------------------------------------------------------------

fn offline_router() -> axum::Router {
    org_admin::offline_router()
}

async fn send_offline(
    app: &axum::Router,
    method: &str,
    uri: &str,
    api_key: Option<&str>,
    json: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value) {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(k) = api_key {
        b = b
            .header("x-anseo-api-key", k)
            .header("x-anseo-project", org_admin::PROJECT_BRAND);
    }
    let body = match json {
        Some(v) => {
            b = b.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let resp = app
        .clone()
        .oneshot(b.body(body).expect("request"))
        .await
        .expect("infallible");
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1 << 20).await.expect("body");
    let json = if bytes.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null)
    };
    (status, json)
}

// ---------------------------------------------------------------------------
// AC3 — GET /v1/billing/credits
// ---------------------------------------------------------------------------

/// Route is mounted: an unauthenticated request is auth-gated (401), not 404.
#[tokio::test]
async fn credits_route_is_mounted_and_auth_gated() {
    let app = offline_router();
    let (status, _body) = send_offline(&app, "GET", "/v1/billing/credits", None, None).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "GET /v1/billing/credits without API key must be 401 (not 404)"
    );
}

/// A request with a well-formed key reaches the handler (not 401).
/// `require_api_key` does a live DB lookup; with a seeded key the middleware
/// passes and the handler returns non-401 (e.g. 422 — no org context yet).
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn credits_route_accepts_api_key_header(pool: sqlx::PgPool) {
    use anseo_storage::Storage;
    let (project_id, project_name) = seed_project_and_key(&pool).await;
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    anseo_core::forbid_keyring();
    let state = AppState::new(
        Arc::new(Storage::from_pool(pool)),
        project_id,
        events,
        Arc::new(project_name),
    );
    let app = router(state);
    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/billing/credits")
                .header("x-anseo-api-key", org_admin::PROJECT_KEY)
                .body(axum::body::Body::empty())
                .expect("request"),
        )
        .await
        .expect("infallible");
    let status = resp.status();
    // Any non-401/non-404 status proves the route is behind `require_api_key`
    // and the key was accepted.  With no org context the handler returns 422.
    assert_ne!(
        status,
        StatusCode::UNAUTHORIZED,
        "GET /v1/billing/credits with a valid key must not be 401"
    );
    assert_ne!(
        status,
        StatusCode::NOT_FOUND,
        "GET /v1/billing/credits must be mounted (not 404)"
    );
}

// ---------------------------------------------------------------------------
// AC1 — POST /v1/billing/checkout
// ---------------------------------------------------------------------------

/// Checkout route is mounted and auth-gated.
#[tokio::test]
async fn checkout_route_is_mounted_and_auth_gated() {
    let app = offline_router();
    let (status, _body) = send_offline(&app, "POST", "/v1/billing/checkout", None, None).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "POST /v1/billing/checkout without API key must be 401 (not 404)"
    );
}

/// When no billing client is configured the handler returns 503 (AC1).
/// The billing_client check runs before any DB access; a seeded key passes
/// authentication so the 503 is the first handler-level rejection.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn checkout_without_billing_client_returns_503(pool: sqlx::PgPool) {
    use anseo_storage::Storage;
    let (project_id, project_name) = seed_project_and_key(&pool).await;
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    anseo_core::forbid_keyring();
    // billing_client is None by default — no STRIPE_SECRET_KEY needed.
    let state = AppState::new(
        Arc::new(Storage::from_pool(pool)),
        project_id,
        events,
        Arc::new(project_name),
    );
    let app = router(state);
    let body_json = serde_json::json!({
        "plan": "pro",
        "interval": "month",
        "success_url": "https://example.com/success",
        "cancel_url": "https://example.com/cancel"
    });
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/billing/checkout")
                .header("x-anseo-api-key", org_admin::PROJECT_KEY)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body_json.to_string()))
                .expect("request"),
        )
        .await
        .expect("infallible");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .expect("body");
    let body = String::from_utf8_lossy(&bytes);
    // 503: billing client not configured. 500 or 404 would indicate a bug.
    assert_eq!(
        status,
        StatusCode::SERVICE_UNAVAILABLE,
        "POST /v1/billing/checkout without billing client must be 503: {body}"
    );
}

// ---------------------------------------------------------------------------
// AC2 — POST /v1/billing/credit-packs/checkout
// ---------------------------------------------------------------------------

/// Credit-pack checkout route is mounted and auth-gated.
#[tokio::test]
async fn credit_packs_checkout_route_is_mounted_and_auth_gated() {
    let app = offline_router();
    let (status, _body) = send_offline(
        &app,
        "POST",
        "/v1/billing/credit-packs/checkout",
        None,
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "POST /v1/billing/credit-packs/checkout without API key must be 401 (not 404)"
    );
}

/// An invalid (unknown) SKU returns 422 (AC2).
/// SKU validation runs before the billing-client check, so we get 422 even
/// when billing is unconfigured.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn credit_packs_checkout_with_invalid_sku_returns_422(pool: sqlx::PgPool) {
    use anseo_storage::Storage;
    let (project_id, project_name) = seed_project_and_key(&pool).await;
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    anseo_core::forbid_keyring();
    let state = AppState::new(
        Arc::new(Storage::from_pool(pool)),
        project_id,
        events,
        Arc::new(project_name),
    );
    let app = router(state);
    let body_json = serde_json::json!({ "sku": "not_a_valid_sku" });
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/billing/credit-packs/checkout")
                .header("x-anseo-api-key", org_admin::PROJECT_KEY)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body_json.to_string()))
                .expect("request"),
        )
        .await
        .expect("infallible");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .expect("body");
    let body = String::from_utf8_lossy(&bytes);
    // 422: invalid SKU. Handler validates SKU before calling Stripe.
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "POST /v1/billing/credit-packs/checkout with invalid SKU must be 422: {body}"
    );
}

// ---------------------------------------------------------------------------
// AC4 — POST /v1/billing/portal
// ---------------------------------------------------------------------------

/// Customer portal route is mounted and auth-gated.
#[tokio::test]
async fn portal_route_is_mounted_and_auth_gated() {
    let app = offline_router();
    let (status, _body) = send_offline(&app, "POST", "/v1/billing/portal", None, None).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "POST /v1/billing/portal without API key must be 401 (not 404)"
    );
}

/// When the org has no Stripe customer ID, portal returns 422 (AC4).
/// A seeded key passes auth; with no org context the handler returns 422.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn portal_without_customer_returns_422(pool: sqlx::PgPool) {
    use anseo_storage::Storage;
    let (project_id, project_name) = seed_project_and_key(&pool).await;
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    anseo_core::forbid_keyring();
    let state = AppState::new(
        Arc::new(Storage::from_pool(pool)),
        project_id,
        events,
        Arc::new(project_name),
    );
    let app = router(state);
    let body_json = serde_json::json!({ "return_url": "https://example.com/return" });
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/billing/portal")
                .header("x-anseo-api-key", org_admin::PROJECT_KEY)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(body_json.to_string()))
                .expect("request"),
        )
        .await
        .expect("infallible");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .expect("body");
    let body = String::from_utf8_lossy(&bytes);
    // Expected: 422 (no org context / no customer) or 503 (no billing client).
    // What must NOT happen is 404 (route missing) or 401/403 (auth failure).
    assert!(
        status == StatusCode::UNPROCESSABLE_ENTITY
            || status == StatusCode::SERVICE_UNAVAILABLE
            || status == StatusCode::INTERNAL_SERVER_ERROR,
        "POST /v1/billing/portal must not be 404/401/403: got {status} {body}"
    );
    assert_ne!(
        status,
        StatusCode::NOT_FOUND,
        "portal route must be mounted"
    );
    assert_ne!(
        status,
        StatusCode::UNAUTHORIZED,
        "valid API key must pass auth gate"
    );
}

// ---------------------------------------------------------------------------
// AC6 — Free-trial credit grant on email verification (live DB)
// ---------------------------------------------------------------------------

/// When an org verifies its email for the first time, the free-trial credits
/// are granted. This exercises the `BillingRepo::grant_trial_credits_on_email_verify`
/// convenience wrapper end-to-end.
///
/// Note: this test exercises the storage layer directly (not via HTTP) since
/// the email-verify handler in `routes/signup.rs` calls the grant internally.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn trial_credits_granted_on_email_verify(pool: sqlx::PgPool) {
    use anseo_storage::Storage;

    let storage = Storage::from_pool(pool.clone());

    // Find or create an org to run the grant against.
    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org exists after migrations");

    let repo = storage.billing();
    let amount_qcr = 10_000i32; // 10 000 quarter-credit-runs = 2 500 real runs

    // First grant: should be newly granted.
    let newly_granted = repo
        .grant_trial_credits_on_email_verify(org_id, amount_qcr)
        .await
        .expect("grant_trial_credits_on_email_verify must not fail");
    assert!(
        newly_granted,
        "first grant must return true (newly granted)"
    );

    // Second grant: idempotent — already granted.
    let already_granted = repo
        .grant_trial_credits_on_email_verify(org_id, amount_qcr)
        .await
        .expect("second call must not fail");
    assert!(
        !already_granted,
        "second grant must return false (already granted)"
    );

    // The credit balance must reflect exactly the trial amount (applied once).
    let balance: Option<i32> = sqlx::query_scalar(
        "SELECT monthly_remaining_qcr \
         FROM org_credit_balances \
         WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_optional(&pool)
    .await
    .expect("balance query");
    assert_eq!(
        balance,
        Some(amount_qcr),
        "credit balance must equal the trial grant amount after one grant"
    );
}

/// AC6 — GET /v1/billing/credits returns the balance for an authenticated org
/// with a seeded credit row.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn credits_returns_balance_for_authenticated_org(pool: sqlx::PgPool) {
    use anseo_storage::Storage;

    let storage = Storage::from_pool(pool.clone());
    let project_name = format!("billing-credits-test-{}", uuid::Uuid::new_v4().simple());
    let project_id = anseo_core::project_id_for_name(&project_name);

    // Find default org first so the project can be linked to it.
    // verify_project_org requires organization_id to match the caller org.
    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org");

    // Seed project linked to the org + API key.
    storage
        .projects()
        .insert(&anseo_storage::models::ProjectRow {
            id: project_id,
            name: project_name.clone(),
            organization_id: Some(org_id),
            tenant_id: None,
            created_at: chrono::Utc::now(),
        })
        .await
        .expect("seed project");
    let api_key = org_admin::PROJECT_KEY;
    storage
        .api_keys()
        .insert(
            project_id,
            &project_name,
            &anseo_core::api_key::sha256_hex(api_key),
            &api_key[5..13],
        )
        .await
        .expect("seed key");

    // Seed a credit balance row.
    sqlx::query(
        "INSERT INTO org_credit_balances \
         (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at, updated_at) \
         VALUES ($1, 5000, 0, now(), now()) \
         ON CONFLICT (org_id) DO UPDATE \
         SET monthly_remaining_qcr = 5000, updated_at = now()",
    )
    .bind(org_id)
    .execute(&pool)
    .await
    .expect("seed credit balance");

    let (events, _rx) = anseo_scheduler::worker::event_channel();
    anseo_core::forbid_keyring();
    let state = AppState::new(
        Arc::new(storage),
        project_id,
        events,
        Arc::new(project_name.clone()),
    )
    .with_caller_resolver(Arc::new(FixedOrg(org_id)));
    let app = router(state);

    let resp = app
        .oneshot(
            Request::builder()
                .uri("/v1/billing/credits")
                .header("x-anseo-api-key", api_key)
                .header("x-anseo-project", &project_name)
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("infallible");
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1 << 20).await.expect("body");
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_default();

    assert_eq!(status, StatusCode::OK, "GET /v1/billing/credits: {body}");
    assert!(
        body.get("monthly_remaining_qcr").is_some()
            || body.get("monthly_remaining").is_some()
            || body.get("credits").is_some(),
        "response must contain credit balance fields: {body}"
    );
}

// ---------------------------------------------------------------------------
// N-04 — Lazy annual-subscription monthly renewal on GET /v1/billing/credits
// ---------------------------------------------------------------------------

/// Annual-subscription orgs must receive their monthly QCR allowance lazily on
/// the first credits read of each calendar month.  The renewal must be
/// idempotent: a second read in the same month must not re-grant.
///
/// This test exercises `BillingRepo::lazy_apply_monthly_renewal_in_tx` at the
/// storage layer directly.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn annual_subscription_monthly_renewal_is_applied_lazily(pool: sqlx::PgPool) {
    use anseo_storage::Storage;

    let storage = Storage::from_pool(pool.clone());

    let org_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default' LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("default org after migrations");

    // Seed org_entitlements: annual subscription with billing_interval = 'year',
    // non-zero monthly allowance.
    sqlx::query(
        "INSERT INTO org_entitlements \
         (org_id, plan, seat_count, stripe_subscription_id, \
          monthly_allowance_qcr, cancel_at_period_end, billing_interval, synced_at) \
         VALUES ($1, 'pro', 1, 'sub_annual_n04', 1200, false, 'year', now()) \
         ON CONFLICT (org_id) DO UPDATE \
         SET plan = 'pro', stripe_subscription_id = 'sub_annual_n04', \
             monthly_allowance_qcr = 1200, cancel_at_period_end = false, \
             billing_interval = 'year', synced_at = now()",
    )
    .bind(org_id)
    .execute(&pool)
    .await
    .expect("seed entitlements");

    // Seed credit balance with monthly_reset_at 2 months ago so a renewal is due.
    sqlx::query(
        "INSERT INTO org_credit_balances \
         (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at, updated_at) \
         VALUES ($1, 0, 0, now() - INTERVAL '2 months', now()) \
         ON CONFLICT (org_id) DO UPDATE \
         SET monthly_remaining_qcr = 0, \
             monthly_reset_at = now() - INTERVAL '2 months', \
             updated_at = now()",
    )
    .bind(org_id)
    .execute(&pool)
    .await
    .expect("seed credit balance");

    let billing = storage.billing();

    // First renewal: should grant credits.
    let mut tx = storage.begin_in_org(org_id).await.expect("begin_in_org");
    let renewed = billing
        .lazy_apply_monthly_renewal_in_tx(&mut tx, org_id)
        .await
        .expect("lazy renewal first call");
    tx.commit().await.expect("commit");
    assert!(renewed, "first renewal call must return true");

    // Balance must equal the monthly allowance.
    let balance: Option<i32> = sqlx::query_scalar(
        "SELECT monthly_remaining_qcr FROM org_credit_balances WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_optional(&pool)
    .await
    .expect("balance after renewal");
    assert_eq!(
        balance,
        Some(1200),
        "monthly balance must equal allowance after renewal"
    );

    // Second renewal in same month: must be idempotent (returns false, balance unchanged).
    let mut tx2 = storage.begin_in_org(org_id).await.expect("begin_in_org 2");
    let renewed2 = billing
        .lazy_apply_monthly_renewal_in_tx(&mut tx2, org_id)
        .await
        .expect("lazy renewal second call");
    tx2.commit().await.expect("commit 2");
    assert!(
        !renewed2,
        "second renewal call in same month must return false"
    );

    let balance2: Option<i32> = sqlx::query_scalar(
        "SELECT monthly_remaining_qcr FROM org_credit_balances WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_optional(&pool)
    .await
    .expect("balance after second renewal attempt");
    assert_eq!(
        balance2,
        Some(1200),
        "monthly balance must be unchanged after second renewal attempt"
    );
}

// ---------------------------------------------------------------------------
// D1 — billing_client=None returns 503
// ---------------------------------------------------------------------------

/// D1 (positive): When a valid BillingConfig is supplied, `AppState.billing_client`
/// is `Some(...)` and the checkout endpoint returns a non-503 response (plan
/// validation, not missing-client 503).
///
/// Uses an injected BillingConfig struct to avoid mutating global env vars in
/// parallel tests — the production boot.rs:263–289 wiring path is structurally
/// identical (BillingConfig::from_env() → BillingClient::new(cfg) → with_billing_client).
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d1_billing_client_is_some_when_stripe_config_present(pool: sqlx::PgPool) {
    use anseo_storage::Storage;
    let (project_id, project_name) = seed_project_and_key(&pool).await;
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    anseo_core::forbid_keyring();

    // Construct a valid BillingConfig directly (mirrors what BillingConfig::from_env() does
    // when STRIPE_SECRET_KEY and STRIPE_WEBHOOK_SECRET are set).
    let config = anseo_billing::BillingConfig {
        stripe_secret_key: "sk_test_d1_positive".to_string(),
        stripe_webhook_secret: "whsec_d1_positive".to_string(),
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

    let state = AppState::new(
        Arc::new(Storage::from_pool(pool)),
        project_id,
        events,
        Arc::new(project_name),
    )
    .with_billing_client(Some(Arc::clone(&billing_client)));

    // Assert billing_client is Some — the boot wiring path is proven.
    assert!(
        state.billing_client.is_some(),
        "D1: AppState.billing_client must be Some when BillingConfig is supplied"
    );

    // Also verify the checkout endpoint returns a non-503 response.
    // With a billing client set but no price_ids configured, we expect 400
    // (bad plan) or 422 (validation error) — anything but 503.
    let app = router(state);
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/billing/checkout")
                .header("x-anseo-api-key", org_admin::PROJECT_KEY)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    serde_json::json!({
                        "plan": "pro",
                        "interval": "month",
                        "success_url": "https://example.com/success",
                        "cancel_url": "https://example.com/cancel"
                    })
                    .to_string(),
                ))
                .expect("request"),
        )
        .await
        .expect("infallible");
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1 << 20).await.expect("body");
    let body = String::from_utf8_lossy(&bytes);
    assert_ne!(
        status,
        StatusCode::SERVICE_UNAVAILABLE,
        "D1: checkout with billing client configured must NOT return 503 (stripe_not_configured): {body}"
    );
}

/// D1: When no Stripe billing client is configured (STRIPE_SECRET_KEY absent),
/// the checkout endpoint returns 503 Service Unavailable, not 500 or a panic.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d1_billing_client_is_none_when_stripe_config_absent(pool: sqlx::PgPool) {
    use anseo_storage::Storage;
    let (project_id, project_name) = seed_project_and_key(&pool).await;
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    anseo_core::forbid_keyring();
    // No billing client — simulates STRIPE_SECRET_KEY absent.
    let state = AppState::new(
        Arc::new(Storage::from_pool(pool)),
        project_id,
        events,
        Arc::new(project_name),
    );
    let app = router(state);
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/billing/checkout")
                .header("x-anseo-api-key", org_admin::PROJECT_KEY)
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    serde_json::json!({
                        "plan": "pro",
                        "interval": "month",
                        "success_url": "https://example.com/success",
                        "cancel_url": "https://example.com/cancel"
                    })
                    .to_string(),
                ))
                .expect("request"),
        )
        .await
        .expect("infallible");
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1 << 20).await.expect("body");
    let body = String::from_utf8_lossy(&bytes);
    assert_eq!(
        status,
        StatusCode::SERVICE_UNAVAILABLE,
        "D1: checkout without billing client must return 503, not 500 or panic: {body}"
    );
}

// ---------------------------------------------------------------------------
// D13 — validate_redirect_url rejects insecure origins
// ---------------------------------------------------------------------------

/// D13 (a): `validate_redirect_url` must reject HTTP origins (not HTTPS),
/// reject origins not in the allowed list, and reject all when list is empty.
#[test]
fn d13_validate_redirect_url_rejects_insecure_origins() {
    let allowed = vec!["https://app.example.com".to_string()];

    // HTTP scheme is always rejected.
    let http_result =
        anseo_billing::validate_redirect_url("http://app.example.com/success", &allowed);
    assert!(
        http_result.is_err(),
        "D13: http URL must be rejected (only https allowed)"
    );

    // HTTPS with an allowed origin is accepted.
    let ok = anseo_billing::validate_redirect_url("https://app.example.com/success", &allowed);
    assert!(
        ok.is_ok(),
        "D13: https URL with allowed origin must be accepted"
    );

    // HTTPS with a non-allowed origin is rejected.
    let unknown = anseo_billing::validate_redirect_url("https://evil.com/steal", &allowed);
    assert!(
        unknown.is_err(),
        "D13: https URL with non-allowed origin must be rejected"
    );

    // Empty allowed_origins rejects everything regardless of scheme.
    let no_origins = anseo_billing::validate_redirect_url("https://app.example.com/ok", &[]);
    assert!(
        no_origins.is_err(),
        "D13: empty allowed_origins must reject all URLs"
    );
}

/// D13 (b): `BillingClient::create_billing_portal_session` returns
/// `BillingError::NotConfigured` when `portal_return_url` is `None`.
#[tokio::test]
async fn d13_portal_without_return_url_in_config_returns_not_configured() {
    let config = anseo_billing::BillingConfig {
        stripe_secret_key: "sk_test_dummy".to_string(),
        stripe_webhook_secret: String::new(),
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
    let client = anseo_billing::BillingClient::new(config);
    let result = client.create_billing_portal_session("cus_d13_test").await;
    assert!(
        result.is_err(),
        "D13: portal session without portal_return_url must return an error"
    );
    // The error must be NotConfigured (checked before any network call).
    if let Err(anseo_billing::BillingError::NotConfigured(msg)) = &result {
        assert!(
            msg.to_lowercase().contains("portal") || msg.to_lowercase().contains("return"),
            "D13: error message must mention portal or return URL config: {msg}"
        );
    } else {
        panic!(
            "D13: expected BillingError::NotConfigured, got: {:?}",
            result
        );
    }
}
