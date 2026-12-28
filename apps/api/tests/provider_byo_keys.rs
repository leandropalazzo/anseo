//! Story 60.3 — Integration tests for BYO provider key CRUD routes.
//!
//! Endpoints under test:
//!   POST   /v1/projects/:project_id/providers/byo-key — upsert (create or rotate)
//!   GET    /v1/projects/:project_id/providers/byo-key — list metadata (no plaintext)
//!   DELETE /v1/projects/:project_id/providers/byo-key — hard-delete
//!
//! Offline tests (no live DB) verify auth gating (401).
//! Live-DB tests use `#[sqlx::test]` for plan-gate, vault, and CRUD scenarios.

#[path = "support/org_admin.rs"]
mod org_admin;

use std::sync::Arc;

use anseo_api::{router, AppState};
use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use tower::ServiceExt;
use uuid::Uuid;

const MASTER_KEY_ENV: &str = "ANSEO_PROVIDER_KEY_MASTER_KEY";

// Pre-computed STANDARD base64 of [0x42u8; 32] — same key used in storage tests.
// 32 × 0x42 → "QkJC" × 10 full groups (30 bytes) + "QkI=" (2 remaining bytes, 1 padding).
// Total: 44 base64 chars → 32 bytes exactly.
const TEST_MASTER_KEY_B64: &str = "QkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkI=";

// Serialise all env-var-touching tests so the 503 test's `remove_var` cannot
// race with the other tests' `set_var`.  `std::sync::Mutex` works across the
// separate Tokio runtimes that `#[sqlx::test]` creates per test; a
// `tokio::sync::Mutex` would not because cross-runtime wakeup is unreliable.
static VAULT_ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

// ---------------------------------------------------------------------------
// CallerResolver that always returns a fixed org_id.
// ---------------------------------------------------------------------------

struct FixedOrg(Uuid);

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
// Helpers
// ---------------------------------------------------------------------------

/// Brand name used for seeded test projects.  MUST match the `x-anseo-project`
/// header sent by `oneshot_json` so the `project_header_guard` middleware can
/// resolve the project via `project_id_for_name` + `get_project`.
const PROJECT_BRAND: &str = "byok-test-brand";

/// Seed an org, project, and project API key; return (org_id, project_uuid).
async fn seed_org_project_key(pool: &sqlx::PgPool) -> (Uuid, Uuid) {
    let org_id: Uuid =
        sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ($1, $1) RETURNING id")
            .bind(format!("byok-test-{}", Uuid::new_v4().simple()))
            .fetch_one(pool)
            .await
            .expect("seed org");

    // The middleware resolves the project via project_id_for_name(PROJECT_BRAND) + get_project.
    // The project UUID MUST match what project_id_for_name derives, or the middleware returns 404.
    let project_id = anseo_core::project_id_for_name(PROJECT_BRAND);
    let project_uuid = Uuid::from_u128(project_id.into_ulid().0);
    sqlx::query("INSERT INTO projects (id, name, organization_id) VALUES ($1, $2, $3)")
        .bind(project_uuid)
        .bind(PROJECT_BRAND)
        .bind(org_id)
        .execute(pool)
        .await
        .expect("seed project");

    // Seed API key tied to the project using the storage API (correct column names).
    let api_key = org_admin::PROJECT_KEY;
    let storage = anseo_storage::Storage::from_pool(pool.clone());
    let project_id_typed =
        anseo_core::ProjectId::from_ulid(ulid::Ulid::from_bytes(*project_uuid.as_bytes()));
    storage
        .api_keys()
        .insert(
            project_id_typed,
            PROJECT_BRAND,
            &anseo_core::api_key::sha256_hex(api_key),
            &api_key[5..13],
        )
        .await
        .expect("seed api key");

    (org_id, project_uuid)
}

/// Seed an org_entitlement row for the given org/plan.
async fn seed_entitlement(pool: &sqlx::PgPool, org_id: Uuid, plan: &str) {
    sqlx::query(
        "INSERT INTO org_entitlements (org_id, plan, seat_count) \
         VALUES ($1, $2, 1) \
         ON CONFLICT (org_id) DO UPDATE SET plan = EXCLUDED.plan",
    )
    .bind(org_id)
    .bind(plan)
    .execute(pool)
    .await
    .expect("seed entitlement");
}

/// Build an AppState from a pool + project UUID.
/// Converts `project_uuid` → `ProjectId` via byte-identical Ulid round-trip.
fn build_state(pool: sqlx::PgPool, project_uuid: Uuid) -> AppState {
    let project_id =
        anseo_core::ProjectId::from_ulid(ulid::Ulid::from_bytes(*project_uuid.as_bytes()));
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    anseo_core::forbid_keyring();
    AppState::new(
        Arc::new(anseo_storage::Storage::from_pool(pool)),
        project_id,
        events,
        Arc::new(PROJECT_BRAND.to_string()),
    )
}

async fn oneshot_json(
    app: axum::Router,
    method: &str,
    uri: &str,
    api_key: Option<&str>,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value) {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(k) = api_key {
        b = b
            .header("x-anseo-api-key", k)
            .header("x-anseo-project", PROJECT_BRAND);
    }
    let http_body = match body {
        Some(v) => {
            b = b.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let resp = app
        .oneshot(b.body(http_body).expect("request"))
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

fn offline_router() -> axum::Router {
    org_admin::offline_router()
}

// ---------------------------------------------------------------------------
// 401 — Auth gating (offline, no live DB needed)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn post_byo_key_returns_401_without_api_key() {
    let project_id = Uuid::new_v4();
    let app = offline_router();
    let (status, _) = oneshot_json(
        app,
        "POST",
        &format!("/v1/projects/{project_id}/providers/byo-key"),
        None,
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "POST must be 401 without API key"
    );
}

#[tokio::test]
async fn get_byo_key_returns_401_without_api_key() {
    let project_id = Uuid::new_v4();
    let app = offline_router();
    let (status, _) = oneshot_json(
        app,
        "GET",
        &format!("/v1/projects/{project_id}/providers/byo-key"),
        None,
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "GET must be 401 without API key"
    );
}

#[tokio::test]
async fn delete_byo_key_returns_401_without_api_key() {
    let project_id = Uuid::new_v4();
    let app = offline_router();
    let (status, _) = oneshot_json(
        app,
        "DELETE",
        &format!("/v1/projects/{project_id}/providers/byo-key"),
        None,
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "DELETE must be 401 without API key"
    );
}

// ---------------------------------------------------------------------------
// 403 — Plan gate: Free/Starter/Pro plans are denied
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn post_byo_key_returns_403_for_free_plan(pool: sqlx::PgPool) {
    let (org_id, project_uuid) = seed_org_project_key(&pool).await;
    // No entitlement row → defaults to Free plan.
    let state = build_state(pool, project_uuid).with_caller_resolver(Arc::new(FixedOrg(org_id)));
    let app = router(state);
    let (status, body) = oneshot_json(
        app,
        "POST",
        &format!("/v1/projects/{project_uuid}/providers/byo-key"),
        Some(org_admin::PROJECT_KEY),
        Some(serde_json::json!({ "provider": "openai", "key": "sk-abcdefghijklmno" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "POST must be 403 for Free plan: {body}"
    );
    assert_eq!(
        body["error"], "byok_requires_agency_or_enterprise",
        "error code must be byok_requires_agency_or_enterprise: {body}"
    );
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn get_byo_key_returns_403_for_starter_plan(pool: sqlx::PgPool) {
    let (org_id, project_uuid) = seed_org_project_key(&pool).await;
    seed_entitlement(&pool, org_id, "starter").await;
    let state = build_state(pool, project_uuid).with_caller_resolver(Arc::new(FixedOrg(org_id)));
    let app = router(state);
    let (status, body) = oneshot_json(
        app,
        "GET",
        &format!("/v1/projects/{project_uuid}/providers/byo-key"),
        Some(org_admin::PROJECT_KEY),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "GET must be 403 for Starter plan: {body}"
    );
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn delete_byo_key_returns_403_for_pro_plan(pool: sqlx::PgPool) {
    let (org_id, project_uuid) = seed_org_project_key(&pool).await;
    seed_entitlement(&pool, org_id, "pro").await;
    let state = build_state(pool, project_uuid).with_caller_resolver(Arc::new(FixedOrg(org_id)));
    let app = router(state);
    let (status, body) = oneshot_json(
        app,
        "DELETE",
        &format!("/v1/projects/{project_uuid}/providers/byo-key"),
        Some(org_admin::PROJECT_KEY),
        Some(serde_json::json!({ "provider": "openai" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "DELETE must be 403 for Pro plan: {body}"
    );
}

// ---------------------------------------------------------------------------
// 503 — Vault unavailable (ANSEO_PROVIDER_KEY_MASTER_KEY not set)
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn post_byo_key_returns_503_without_master_key(pool: sqlx::PgPool) {
    let _lock = VAULT_ENV.lock().await;
    std::env::remove_var(MASTER_KEY_ENV);

    let (org_id, project_uuid) = seed_org_project_key(&pool).await;
    seed_entitlement(&pool, org_id, "agency").await;
    let state = build_state(pool, project_uuid).with_caller_resolver(Arc::new(FixedOrg(org_id)));
    let app = router(state);
    let (status, body) = oneshot_json(
        app,
        "POST",
        &format!("/v1/projects/{project_uuid}/providers/byo-key"),
        Some(org_admin::PROJECT_KEY),
        Some(serde_json::json!({ "provider": "openai", "key": "sk-abcdefghijklmno" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::SERVICE_UNAVAILABLE,
        "POST must be 503 when master key not configured: {body}"
    );
    assert_eq!(
        body["error"], "vault_unavailable",
        "error code must be vault_unavailable: {body}"
    );
}

// ---------------------------------------------------------------------------
// Agency plan — full CRUD lifecycle
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn post_byo_key_creates_and_rotates_on_agency_plan(pool: sqlx::PgPool) {
    let _lock = VAULT_ENV.lock().await;
    std::env::set_var(MASTER_KEY_ENV, TEST_MASTER_KEY_B64);

    let (org_id, project_uuid) = seed_org_project_key(&pool).await;
    seed_entitlement(&pool, org_id, "agency").await;
    let state = build_state(pool, project_uuid).with_caller_resolver(Arc::new(FixedOrg(org_id)));
    let app = router(state);

    // First POST → 201 Created.
    let (status1, body1) = oneshot_json(
        app.clone(),
        "POST",
        &format!("/v1/projects/{project_uuid}/providers/byo-key"),
        Some(org_admin::PROJECT_KEY),
        Some(serde_json::json!({ "provider": "openai", "key": "sk-first-key-abcdefgh" })),
    )
    .await;
    assert_eq!(
        status1,
        StatusCode::CREATED,
        "first POST must be 201: {body1}"
    );
    assert_eq!(body1["provider"], "openai");
    assert!(body1["key_hint"].is_string(), "must have key_hint");
    assert!(!body1["key_hint"].as_str().unwrap().is_empty());
    assert_ne!(body1["key_hint"], "sk-first-key-abcdefgh");
    assert_eq!(body1["created"], true, "created must be true: {body1}");

    // Second POST (rotation) → 200 OK.
    let (status2, body2) = oneshot_json(
        app,
        "POST",
        &format!("/v1/projects/{project_uuid}/providers/byo-key"),
        Some(org_admin::PROJECT_KEY),
        Some(serde_json::json!({ "provider": "openai", "key": "sk-second-key-xyzwvuts" })),
    )
    .await;
    assert_eq!(
        status2,
        StatusCode::OK,
        "rotation POST must be 200: {body2}"
    );
    assert_eq!(
        body2["created"], false,
        "created must be false for rotation: {body2}"
    );

    std::env::remove_var(MASTER_KEY_ENV);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn get_byo_key_returns_200_with_correct_shape_no_plaintext(pool: sqlx::PgPool) {
    let _lock = VAULT_ENV.lock().await;
    std::env::set_var(MASTER_KEY_ENV, TEST_MASTER_KEY_B64);

    let (org_id, project_uuid) = seed_org_project_key(&pool).await;
    seed_entitlement(&pool, org_id, "agency").await;
    let state = build_state(pool, project_uuid).with_caller_resolver(Arc::new(FixedOrg(org_id)));
    let app = router(state);

    // Seed a key first.
    let (post_status, _) = oneshot_json(
        app.clone(),
        "POST",
        &format!("/v1/projects/{project_uuid}/providers/byo-key"),
        Some(org_admin::PROJECT_KEY),
        Some(serde_json::json!({ "provider": "anthropic", "key": "sk-ant-test-key-1234567" })),
    )
    .await;
    assert_eq!(post_status, StatusCode::CREATED);

    let (status, body) = oneshot_json(
        app,
        "GET",
        &format!("/v1/projects/{project_uuid}/providers/byo-key"),
        Some(org_admin::PROJECT_KEY),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "GET must be 200 on Agency: {body}");

    let keys = body["keys"].as_array().expect("keys must be an array");
    assert_eq!(keys.len(), 1, "must have exactly one key: {body}");

    let entry = &keys[0];
    assert_eq!(entry["provider"], "anthropic");
    assert!(entry["key_hint"].is_string(), "must have key_hint");
    // Response must NOT contain plaintext or ciphertext fields.
    assert!(entry.get("key").is_none(), "must not expose plaintext key");
    assert!(
        entry.get("ciphertext").is_none(),
        "must not expose ciphertext"
    );
    assert!(entry.get("nonce").is_none(), "must not expose nonce");
    assert!(entry["project_scoped"].is_boolean());
    assert!(entry["created_at"].is_string());
    assert!(entry["updated_at"].is_string());

    std::env::remove_var(MASTER_KEY_ENV);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn delete_byo_key_returns_204_then_404(pool: sqlx::PgPool) {
    let _lock = VAULT_ENV.lock().await;
    std::env::set_var(MASTER_KEY_ENV, TEST_MASTER_KEY_B64);

    let (org_id, project_uuid) = seed_org_project_key(&pool).await;
    seed_entitlement(&pool, org_id, "agency").await;
    let state = build_state(pool, project_uuid).with_caller_resolver(Arc::new(FixedOrg(org_id)));
    let app = router(state);

    // Seed a key.
    oneshot_json(
        app.clone(),
        "POST",
        &format!("/v1/projects/{project_uuid}/providers/byo-key"),
        Some(org_admin::PROJECT_KEY),
        Some(serde_json::json!({ "provider": "grok", "key": "grok-api-key-xxxxxxxxxxx" })),
    )
    .await;

    // First DELETE → 204.
    let (del1, _) = oneshot_json(
        app.clone(),
        "DELETE",
        &format!("/v1/projects/{project_uuid}/providers/byo-key"),
        Some(org_admin::PROJECT_KEY),
        Some(serde_json::json!({ "provider": "grok" })),
    )
    .await;
    assert_eq!(del1, StatusCode::NO_CONTENT, "first DELETE must be 204");

    // Second DELETE → 404.
    let (del2, body2) = oneshot_json(
        app,
        "DELETE",
        &format!("/v1/projects/{project_uuid}/providers/byo-key"),
        Some(org_admin::PROJECT_KEY),
        Some(serde_json::json!({ "provider": "grok" })),
    )
    .await;
    assert_eq!(
        del2,
        StatusCode::NOT_FOUND,
        "second DELETE must be 404: {body2}"
    );
    assert_eq!(body2["error"], "key_not_found");

    std::env::remove_var(MASTER_KEY_ENV);
}

// ---------------------------------------------------------------------------
// 404 — project not found or doesn't belong to org
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn post_byo_key_returns_404_for_unknown_project(pool: sqlx::PgPool) {
    let _lock = VAULT_ENV.lock().await;
    std::env::set_var(MASTER_KEY_ENV, TEST_MASTER_KEY_B64);

    let (org_id, project_uuid) = seed_org_project_key(&pool).await;
    seed_entitlement(&pool, org_id, "agency").await;
    let state = build_state(pool, project_uuid).with_caller_resolver(Arc::new(FixedOrg(org_id)));
    let app = router(state);

    let unknown_project = Uuid::new_v4();
    let (status, body) = oneshot_json(
        app,
        "POST",
        &format!("/v1/projects/{unknown_project}/providers/byo-key"),
        Some(org_admin::PROJECT_KEY),
        Some(serde_json::json!({ "provider": "openai", "key": "sk-abcdefghijklmno" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "POST with unknown project must be 404: {body}"
    );
    assert_eq!(body["error"], "project_not_found");

    std::env::remove_var(MASTER_KEY_ENV);
}

// ---------------------------------------------------------------------------
// 422 — invalid provider
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn post_byo_key_returns_422_for_invalid_provider(pool: sqlx::PgPool) {
    let _lock = VAULT_ENV.lock().await;
    std::env::set_var(MASTER_KEY_ENV, TEST_MASTER_KEY_B64);

    let (org_id, project_uuid) = seed_org_project_key(&pool).await;
    seed_entitlement(&pool, org_id, "agency").await;
    let state = build_state(pool, project_uuid).with_caller_resolver(Arc::new(FixedOrg(org_id)));
    let app = router(state);

    let (status, body) = oneshot_json(
        app,
        "POST",
        &format!("/v1/projects/{project_uuid}/providers/byo-key"),
        Some(org_admin::PROJECT_KEY),
        Some(serde_json::json!({ "provider": "not-a-real-provider", "key": "sk-abcdefghijklmno" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid provider must be 422: {body}"
    );
    assert_eq!(body["error"], "validation_failed");

    std::env::remove_var(MASTER_KEY_ENV);
}
