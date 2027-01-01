//! Shared fixtures of the Story 65.3 route tests.
//!
//! The app under test runs on [`restricted`]: a pool whose connections act as a
//! NOSUPERUSER NOBYPASSRLS role. The superuser pool that `sqlx::test` hands to
//! each test only seeds and inspects.

#![allow(dead_code)]

use std::sync::Arc;

use anseo_api::{router, AppState};
use anseo_core::ProjectId;
use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use axum::Router;
use serde_json::Value;
use sqlx::postgres::PgPoolOptions;
use sqlx::{Executor, PgPool};
use tower::ServiceExt;
use uuid::Uuid;

pub const ROLE: &str = "operator_console_api";
pub const OPERATOR_KEY: &str = "operator-console-test-key";
pub const ACTOR: &str = "ops@console";
/// A well-formed project API key.
pub const PROJECT_KEY: &str = "anseo_OperatorConsoleProjectKey0000000";
/// Made up for these tests.
pub const WEBHOOK_SECRET: &str = "whsec_operator_console_test";
pub const PRO_PRICE: &str = "price_pro_monthly_test";

pub async fn restricted(admin: &PgPool) -> PgPool {
    // Roles belong to the whole cluster, so parallel tests create it once.
    sqlx::raw_sql(&format!(
        "DO $$ BEGIN CREATE ROLE {ROLE} NOLOGIN NOSUPERUSER NOBYPASSRLS; \
         EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END $$; \
         GRANT USAGE ON SCHEMA public TO {ROLE}; \
         GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {ROLE}; \
         GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO {ROLE}; \
         GRANT EXECUTE ON FUNCTION resolve_org_by_stripe_customer(TEXT) TO {ROLE}"
    ))
    .execute(admin)
    .await
    .expect("runtime role");
    let pool = PgPoolOptions::new()
        .max_connections(10)
        .after_connect(|conn, _| {
            Box::pin(async move {
                conn.execute(format!("SET ROLE {ROLE}").as_str())
                    .await
                    .map(|_| ())
            })
        })
        .connect_with((*admin.connect_options()).clone())
        .await
        .expect("restricted pool");
    let flags: (String, bool, bool) = sqlx::query_as(
        "SELECT rolname::text, rolsuper, rolbypassrls FROM pg_roles WHERE rolname = current_user",
    )
    .fetch_one(&pool)
    .await
    .expect("role");
    assert_eq!(flags, (ROLE.to_string(), false, false));
    pool
}

/// The API on `pool`. Without `pro_price`, no Stripe price maps to a plan.
pub fn app_on(pool: &PgPool, pro_price: Option<&str>) -> Router {
    std::env::set_var("ANSEO_OPERATOR_API_KEY", OPERATOR_KEY);
    anseo_core::forbid_keyring();
    let client = anseo_billing::BillingClient::new(anseo_billing::BillingConfig {
        stripe_secret_key: "sk_test_unused".into(),
        stripe_webhook_secret: WEBHOOK_SECRET.into(),
        price_starter_monthly: None,
        price_starter_yearly: None,
        price_pro_monthly: pro_price.map(str::to_string),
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
        // Nothing listens here, so a Stripe call would fail at once.
        stripe_base_url: "http://127.0.0.1:1".into(),
    });
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    router(
        AppState::new(
            Arc::new(anseo_storage::Storage::from_pool(pool.clone())),
            ProjectId::new(),
            events,
            Arc::new("unused".to_string()),
        )
        .with_billing_client(Some(Arc::new(client))),
    )
}

pub async fn org(admin: &PgPool, slug: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ($1, $2) RETURNING id")
        .bind(slug)
        .bind(format!("Name of {slug}"))
        .fetch_one(admin)
        .await
        .expect("org")
}

/// Send a request and return its status and raw body.
pub async fn send(
    app: &Router,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: Vec<u8>,
) -> (StatusCode, String) {
    let mut request = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::from(body)).expect("request"))
        .await
        .expect("infallible");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1 << 22).await.expect("body");
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// A request by the operator `ACTOR`.
pub async fn operator(
    app: &Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let headers = [
        ("x-anseo-api-key", OPERATOR_KEY),
        ("x-anseo-operator-actor", ACTOR),
        ("content-type", "application/json"),
    ];
    let body = body.map(|b| b.to_string().into_bytes()).unwrap_or_default();
    let (status, text) = send(app, method, uri, &headers, body).await;
    let value = serde_json::from_str(&text).unwrap_or(Value::String(text));
    (status, value)
}

/// Status and error code of a refused operator request.
pub async fn refusal(app: &Router, method: &str, uri: &str, body: Option<Value>) -> (u16, String) {
    let (status, value) = operator(app, method, uri, body).await;
    assert!(value["message"].is_string(), "{method} {uri}: {value}");
    let code = value["error"].as_str().unwrap_or_default().to_string();
    (status.as_u16(), code)
}

/// Credentials other than the operator key are refused, and so is the operator
/// key without an actor or with one that is too long.
pub async fn assert_operator_only(
    admin: &PgPool,
    app: &Router,
    method: &str,
    uri: &str,
    body: &str,
) {
    let project = anseo_core::project_id_for_name("operator-console-brand");
    let storage = anseo_storage::Storage::from_pool(admin.clone());
    if storage
        .projects()
        .insert(&anseo_storage::models::ProjectRow {
            id: project,
            name: "operator-console-brand".into(),
            organization_id: None,
            tenant_id: None,
            created_at: chrono::Utc::now(),
        })
        .await
        .is_ok()
    {
        assert!(anseo_core::api_key::looks_like_key(PROJECT_KEY));
        storage
            .api_keys()
            .insert(
                project,
                "console",
                &anseo_core::api_key::sha256_hex(PROJECT_KEY),
                &PROJECT_KEY[6..14],
            )
            .await
            .expect("project key");
    }
    // The project key itself works on a tenant route.
    let (status, text) = send(
        app,
        "GET",
        "/v1/prompts",
        &[("x-anseo-api-key", PROJECT_KEY)],
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");

    let actor = ("x-anseo-operator-actor", ACTOR);
    let json = ("content-type", "application/json");
    for (what, expected, credential) in [
        ("no key", 401, None),
        ("empty key", 401, Some(("x-anseo-api-key", ""))),
        (
            "wrong key",
            403,
            Some(("x-anseo-api-key", "operator-console-test-kez")),
        ),
        ("project key", 403, Some(("x-anseo-api-key", PROJECT_KEY))),
        (
            "customer token",
            401,
            Some(("authorization", "Bearer eyJhbGciOiJSUzI1NiJ9.e30.c2ln")),
        ),
        (
            "operator key as bearer",
            401,
            Some(("authorization", "Bearer operator-console-test-key")),
        ),
    ] {
        let headers: Vec<_> = [actor, json].into_iter().chain(credential).collect();
        let (status, text) = send(app, method, uri, &headers, body.into()).await;
        assert_eq!(status.as_u16(), expected, "{method} {uri}, {what}: {text}");
    }
    let key = ("x-anseo-api-key", OPERATOR_KEY);
    for (what, headers) in [
        ("no actor", vec![key, json]),
        (
            "blank actor",
            vec![key, json, ("x-anseo-operator-actor", "  ")],
        ),
    ] {
        let (status, text) = send(app, method, uri, &headers, body.into()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{what}: {text}");
        assert!(text.contains("operator_actor_required"), "{what}: {text}");
    }
    let long = "a".repeat(201);
    let headers = [key, json, ("x-anseo-operator-actor", long.as_str())];
    let (status, text) = send(app, method, uri, &headers, body.into()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{text}");
    assert!(text.contains("invalid_operator_actor"), "{text}");
}

/// `(actor, action, target)` of every audit event of an organization.
pub async fn audits(admin: &PgPool, org_id: Uuid) -> Vec<(String, String, Option<String>)> {
    sqlx::query_as(
        "SELECT actor_login, action, target FROM org_audit_events WHERE org_id = $1 ORDER BY id",
    )
    .bind(org_id)
    .fetch_all(admin)
    .await
    .expect("audits")
}

pub async fn count(admin: &PgPool, sql: &str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(admin).await.expect(sql)
}

/// `(monthly, topup)` of an organization; zero without a balance row.
pub async fn balance(admin: &PgPool, org_id: Uuid) -> (i32, i32) {
    sqlx::query_as(
        "SELECT monthly_remaining_qcr, topup_remaining_qcr FROM org_credit_balances \
         WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_optional(admin)
    .await
    .expect("balance")
    .unwrap_or_default()
}

// ── Stripe events, signed locally ───────────────────────────────────────────

pub fn signature(payload: &[u8], secret: &str) -> String {
    use hmac::{Hmac, Mac};
    let now = chrono::Utc::now().timestamp();
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()).expect("key");
    mac.update(format!("{now}.").as_bytes());
    mac.update(payload);
    format!("t={now},v1={}", hex::encode(mac.finalize().into_bytes()))
}

pub async fn webhook(app: &Router, path: &str, event: &Value) -> (StatusCode, String) {
    let payload = event.to_string().into_bytes();
    let signature = signature(&payload, WEBHOOK_SECRET);
    let headers = [
        ("content-type", "application/json"),
        ("stripe-signature", signature.as_str()),
    ];
    send(app, "POST", path, &headers, payload).await
}

/// The fields `construct_event` requires around an object.
fn event(id: &str, event_type: &str, created: i64, object: Value) -> Value {
    serde_json::json!({
        "id": id, "object": "event", "type": event_type, "created": created,
        "livemode": false, "pending_webhooks": 1, "data": { "object": object }
    })
}

/// A paid 25 USD `boost_750` auto top-up: 3000 qcr.
pub fn topup_event(id: &str, org_id: Uuid, intent: &str) -> Value {
    event(
        id,
        "payment_intent.succeeded",
        1_700_000_000,
        serde_json::json!({
            "id": intent, "amount": 2500, "amount_capturable": 0, "amount_received": 2500,
            "capture_method": "automatic", "confirmation_method": "automatic",
            "created": 1_700_000_000, "currency": "usd", "livemode": false,
            "metadata": { "org_id": org_id, "auto_topup": "true",
                          "purchase_type": "credit_pack", "pack_sku": "boost_750" },
            "payment_method_types": ["card"], "status": "succeeded"
        }),
    )
}

/// The first paid invoice of a Pro subscription: 16800 qcr.
pub fn invoice_event(id: &str, org_id: Uuid, tag: &str) -> Value {
    let (start, end) = (1_700_000_000, 4_000_000_000_i64);
    event(
        id,
        "invoice.paid",
        start,
        serde_json::json!({
            "id": format!("in_{tag}"), "object": "invoice", "amount_due": 14900,
            "amount_overpaid": 0, "amount_paid": 14900, "amount_remaining": 0,
            "amount_shipping": 0, "attempt_count": 1, "attempted": true,
            "automatic_tax": { "enabled": false }, "billing_reason": "subscription_create",
            "collection_method": "charge_automatically", "created": start, "currency": "usd",
            "customer": format!("cus_{tag}"), "default_tax_rates": [], "discounts": [],
            "issuer": { "type": "self" }, "livemode": false, "metadata": { "org_id": org_id },
            "lines": { "has_more": false, "url": "/v1/invoices/in/lines", "data": [{
                "id": "il_1", "amount": 14900, "currency": "usd", "discountable": true,
                "discounts": [], "livemode": false, "metadata": {},
                "period": { "start": start, "end": end }, "subtotal": 14900,
                "price": { "id": PRO_PRICE }
            }] },
            "payment_settings": {}, "period_start": start, "period_end": end,
            "post_payment_credit_notes_amount": 0, "pre_payment_credit_notes_amount": 0,
            "starting_balance": 0, "status": "paid", "status_transitions": {},
            "subscription": format!("sub_{tag}"), "subtotal": 14900, "total": 14900
        }),
    )
}

/// `customer.subscription.updated` or `.deleted` without items.
pub fn subscription_event(
    id: &str,
    event_type: &str,
    org_id: Uuid,
    tag: &str,
    created: i64,
) -> Value {
    event(
        id,
        event_type,
        created,
        serde_json::json!({
            "id": format!("sub_{tag}"), "automatic_tax": { "enabled": false },
            "billing_cycle_anchor": 1_700_000_000, "billing_mode": { "type": "classic" },
            "cancel_at_period_end": false, "collection_method": "charge_automatically",
            "created": 1_700_000_000, "currency": "usd", "customer": format!("cus_{tag}"),
            "discounts": [], "invoice_settings": { "issuer": { "type": "self" } },
            "billing_schedules": [],
            "items": { "data": [], "has_more": false, "url": "/v1/subscription_items" },
            "livemode": false, "metadata": { "org_id": org_id },
            "start_date": 1_700_000_000, "status": "canceled"
        }),
    )
}
