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

use std::sync::atomic::{AtomicUsize, Ordering};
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
    sqlx::query("INSERT INTO projects (id, name, organization_id, org_id) VALUES ($1, $2, $3, $3)")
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
            &api_key[6..14],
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
// 403 — Plan gate: Free/Starter/Pro plans cannot set a key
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
        Some(serde_json::json!({ "provider": "openai", "api_key": "sk-abcdefghijklmno" })),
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

// ---------------------------------------------------------------------------
// Story 66.7 — a plan without own keys: list and delete, no set, rotate or use
// ---------------------------------------------------------------------------

const PLANS_WITHOUT_OWN_KEYS: [&str; 3] = ["free", "starter", "pro"];
const STORED_KEY: &str = "sk-stored-NEVER-SHOWN-wxyz";

/// Store a key as an upsert would, encrypted with the bytes of
/// `TEST_MASTER_KEY_B64`, without needing that key in this process.
async fn store_key(pool: &sqlx::PgPool, org_id: Uuid, project: Option<Uuid>, provider: &str) {
    let id = Uuid::new_v4();
    let (ciphertext, nonce) = anseo_core::vault_cipher::encrypt_key(
        &[0x42; 32],
        id,
        org_id,
        project,
        provider,
        STORED_KEY.as_bytes(),
    )
    .expect("encrypt");
    sqlx::query(
        "INSERT INTO org_provider_keys \
         (id, org_id, project_id, provider, ciphertext, nonce, key_hint) \
         VALUES ($1, $2, $3, $4, $5, $6, 'wxyz')",
    )
    .bind(id)
    .bind(org_id)
    .bind(project)
    .bind(provider)
    .bind(ciphertext)
    .bind(&nonce as &[u8])
    .execute(pool)
    .await
    .expect("store key");
}

/// The rows of the vault as text, to compare before and after a refused write.
async fn vault(pool: &sqlx::PgPool, org_id: Uuid) -> Vec<String> {
    sqlx::query_scalar("SELECT k::text FROM org_provider_keys k WHERE org_id = $1 ORDER BY id")
        .bind(org_id)
        .fetch_all(pool)
        .await
        .expect("read vault")
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn get_byo_key_lists_metadata_on_a_plan_without_own_keys(pool: sqlx::PgPool) {
    let (org_id, project_uuid) = seed_org_project_key(&pool).await;
    let state =
        build_state(pool.clone(), project_uuid).with_caller_resolver(Arc::new(FixedOrg(org_id)));
    let app = router(state);
    let uri = format!("/v1/projects/{project_uuid}/providers/byo-key");
    let list = || oneshot_json(app.clone(), "GET", &uri, Some(org_admin::PROJECT_KEY), None);

    // No entitlement row at all is the Free plan, with nothing stored.
    let (status, body) = list().await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        serde_json::json!({"keys": [], "usable_on_plan": false})
    );

    store_key(&pool, org_id, Some(project_uuid), "openai").await;
    store_key(&pool, org_id, None, "mistral").await;
    for plan in PLANS_WITHOUT_OWN_KEYS {
        seed_entitlement(&pool, org_id, plan).await;
        let (status, body) = list().await;
        assert_eq!(status, StatusCode::OK, "{plan}: {body}");
        assert_eq!(body["usable_on_plan"], false, "{plan}: {body}");
        let keys = body["keys"].as_array().expect("keys");
        assert_eq!(keys.len(), 2, "{plan}: {body}");
        for (provider, project) in [
            ("openai", serde_json::json!(project_uuid)),
            ("mistral", serde_json::Value::Null),
        ] {
            let entry = keys
                .iter()
                .find(|k| k["provider"] == provider)
                .unwrap_or_else(|| panic!("{plan}: no {provider} in {body}"));
            let mut fields: Vec<_> = entry.as_object().unwrap().keys().cloned().collect();
            fields.sort();
            assert_eq!(
                fields,
                [
                    "created_at",
                    "id",
                    "key_hint",
                    "project_id",
                    "provider",
                    "updated_at"
                ],
                "{plan}"
            );
            assert_eq!(entry["project_id"], project, "{plan}");
            assert_eq!(entry["key_hint"], "wxyz", "{plan}");
        }
        assert!(!body.to_string().contains("NEVER-SHOWN"), "{plan}: {body}");
    }

    // A plan with own keys answers as it did before: no extra field.
    for plan in ["agency", "enterprise"] {
        seed_entitlement(&pool, org_id, plan).await;
        let (status, body) = list().await;
        assert_eq!(status, StatusCode::OK, "{plan}: {body}");
        let fields: Vec<_> = body.as_object().unwrap().keys().cloned().collect();
        assert_eq!(fields, ["keys"], "{plan}: {body}");
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn delete_byo_key_removes_stored_keys_on_a_plan_without_own_keys(pool: sqlx::PgPool) {
    let (org_id, project_uuid) = seed_org_project_key(&pool).await;
    let state =
        build_state(pool.clone(), project_uuid).with_caller_resolver(Arc::new(FixedOrg(org_id)));
    let app = router(state);
    let uri = format!("/v1/projects/{project_uuid}/providers/byo-key");
    let send = |method: &'static str, query: &'static str| {
        let (app, uri) = (app.clone(), format!("{uri}{query}"));
        async move { oneshot_json(app, method, &uri, Some(org_admin::PROJECT_KEY), None).await }
    };

    for plan in PLANS_WITHOUT_OWN_KEYS {
        seed_entitlement(&pool, org_id, plan).await;
        // The same provider in both scopes: each removal takes only its own.
        store_key(&pool, org_id, Some(project_uuid), "openai").await;
        store_key(&pool, org_id, None, "openai").await;

        let (status, body) = send("DELETE", "?provider=openai").await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{plan}: {body}");
        let (_, body) = send("GET", "").await;
        let keys = body["keys"].as_array().expect("keys");
        assert_eq!(keys.len(), 1, "{plan}: {body}");
        assert!(keys[0]["project_id"].is_null(), "{plan}: {body}");

        let (status, body) = send("DELETE", "?provider=openai&scope=organization").await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{plan}: {body}");
        let (status, body) = send("GET", "").await;
        assert_eq!(status, StatusCode::OK, "{plan}: {body}");
        assert_eq!(
            body,
            serde_json::json!({"keys": [], "usable_on_plan": false}),
            "{plan}"
        );
        assert!(vault(&pool, org_id).await.is_empty(), "{plan}");

        let (status, body) = send("DELETE", "?provider=openai").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{plan}: {body}");
        assert_eq!(body["error"], "key_not_found", "{plan}: {body}");
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn set_and_rotate_stay_refused_on_a_plan_without_own_keys(pool: sqlx::PgPool) {
    let (org_id, project_uuid) = seed_org_project_key(&pool).await;
    store_key(&pool, org_id, Some(project_uuid), "openai").await;
    store_key(&pool, org_id, None, "mistral").await;
    let before = vault(&pool, org_id).await;
    let state =
        build_state(pool.clone(), project_uuid).with_caller_resolver(Arc::new(FixedOrg(org_id)));
    let app = router(state);

    for plan in PLANS_WITHOUT_OWN_KEYS {
        seed_entitlement(&pool, org_id, plan).await;
        // Rotate the project's key, rotate the organization's, set a new one.
        for (provider, scope) in [
            ("openai", "project"),
            ("mistral", "organization"),
            ("anthropic", "project"),
        ] {
            let (status, body) = oneshot_json(
                app.clone(),
                "POST",
                &format!("/v1/projects/{project_uuid}/providers/byo-key"),
                Some(org_admin::PROJECT_KEY),
                Some(serde_json::json!({
                    "provider": provider, "api_key": "sk-another-key-abcdefgh", "scope": scope
                })),
            )
            .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{plan} {provider}: {body}");
            assert_eq!(
                body["error"], "byok_requires_agency_or_enterprise",
                "{plan} {provider}: {body}"
            );
        }
        assert_eq!(vault(&pool, org_id).await, before, "{plan}");
    }
}

/// A stored key is not used for a provider call on a plan without own keys.
/// `byo_key` is refused and `auto` records a failed run: neither calls a
/// provider, charges credits or falls back to managed access. `managed` runs as
/// it does without a stored key.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_stored_key_is_not_used_on_a_plan_without_own_keys(pool: sqlx::PgPool) {
    use anseo_providers::PreFlightHook;

    let (app, org_id, project_uuid, calls) =
        model_gate_app(&pool, "free", "openai", "gpt-4o").await;
    store_key(&pool, org_id, Some(project_uuid), "openai").await;
    let gate = anseo_api::billing_gate::BillingCreditGate::new(Arc::new(
        anseo_storage::Storage::from_pool(pool.clone()),
    ));

    for (n, plan) in (1i64..).zip(PLANS_WITHOUT_OWN_KEYS) {
        seed_entitlement(&pool, org_id, plan).await;

        let (status, body) = post_run(app.clone(), "openai", "byo_key").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{plan}: {body}");
        assert_eq!(
            body["error"], "byok_requires_agency_or_enterprise",
            "{plan}: {body}"
        );

        let (status, body) = post_run(app.clone(), "openai", "auto").await;
        assert_eq!(status, StatusCode::ACCEPTED, "{plan}: {body}");
        assert_eq!(body["status"], "failed", "{plan}: {body}");
        // The one kind a plan refusal has; a key that could not be decrypted,
        // or a provider that was called, would leave another.
        let kinds: Vec<Option<String>> = sqlx::query_scalar(
            "SELECT r.error_kind FROM prompt_runs r \
             JOIN prompts p ON p.id = r.prompt_id WHERE p.project_id = $1",
        )
        .bind(project_uuid)
        .fetch_all(&pool)
        .await
        .expect("read runs");
        assert_eq!(
            kinds,
            vec![Some("provider_unauthorized".to_string()); n as usize],
            "{plan}"
        );
        let resolved = gate
            .try_resolve_byo(org_id, project_uuid, "openai")
            .await
            .map(|provider| provider.is_some());
        assert!(
            matches!(
                resolved,
                Err(anseo_providers::PreFlightError::ByokIneligible)
            ),
            "{plan}: {resolved:?}"
        );

        assert_eq!(calls.load(Ordering::SeqCst), 0, "{plan}");
        assert_eq!(
            side_effects(&pool, org_id, project_uuid).await,
            (SEEDED_QCR, 0, n),
            "{plan}"
        );
    }

    let (status, body) = post_run(app, "openai", "managed").await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["status"], "ok", "{body}");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let tiers: Vec<String> = sqlx::query_scalar(
        "SELECT engine_tier FROM credit_ledger WHERE org_id = $1 AND reason = 'debit'",
    )
    .bind(org_id)
    .fetch_all(&pool)
    .await
    .expect("read ledger");
    assert_eq!(tiers.len(), 1, "{tiers:?}");
    assert!(!tiers[0].contains("byo"), "charged as managed: {tiers:?}");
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
        Some(serde_json::json!({ "provider": "openai", "api_key": "sk-abcdefghijklmno" })),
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
        Some(serde_json::json!({ "provider": "openai", "api_key": "sk-first-key-abcdefgh" })),
    )
    .await;
    assert_eq!(
        status1,
        StatusCode::CREATED,
        "first POST must be 201: {body1}"
    );
    assert_eq!(body1["provider"], "openai");
    assert!(body1["id"].is_string(), "must have id: {body1}");
    assert!(body1["key_hint"].is_string(), "must have key_hint");
    assert!(!body1["key_hint"].as_str().unwrap().is_empty());
    assert_ne!(body1["key_hint"], "sk-first-key-abcdefgh");
    assert!(
        body1["created_at"].is_string(),
        "must have created_at: {body1}"
    );
    assert!(
        body1["updated_at"].is_string(),
        "must have updated_at: {body1}"
    );
    assert!(
        body1.get("created").is_none(),
        "must not have `created` field"
    );

    // Second POST (rotation) → 200 OK.
    let (status2, body2) = oneshot_json(
        app,
        "POST",
        &format!("/v1/projects/{project_uuid}/providers/byo-key"),
        Some(org_admin::PROJECT_KEY),
        Some(serde_json::json!({ "provider": "openai", "api_key": "sk-second-key-xyzwvuts" })),
    )
    .await;
    assert_eq!(
        status2,
        StatusCode::OK,
        "rotation POST must be 200: {body2}"
    );
    assert!(body2["id"].is_string(), "rotation must return id: {body2}");
    assert!(
        body2["updated_at"].is_string(),
        "rotation must return updated_at: {body2}"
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
        Some(serde_json::json!({ "provider": "anthropic", "api_key": "sk-ant-test-key-1234567" })),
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
    assert!(entry["id"].is_string(), "must have id: {body}");
    assert!(entry["key_hint"].is_string(), "must have key_hint");
    assert!(
        entry["created_at"].is_string(),
        "must have created_at: {body}"
    );
    assert!(
        entry["updated_at"].is_string(),
        "must have updated_at: {body}"
    );
    // project_id is null for project-scoped key (scope = "project" maps to Some(project_uuid))
    // but the entry shape just has project_id: Option<Uuid>.
    assert!(
        entry["project_id"].is_null() || entry["project_id"].is_string(),
        "project_id must be null or a UUID string: {body}"
    );
    // Response must NOT contain plaintext or ciphertext fields.
    assert!(entry.get("key").is_none(), "must not expose plaintext key");
    assert!(entry.get("api_key").is_none(), "must not expose api_key");
    assert!(
        entry.get("ciphertext").is_none(),
        "must not expose ciphertext"
    );
    assert!(entry.get("nonce").is_none(), "must not expose nonce");
    assert!(
        entry.get("project_scoped").is_none(),
        "must not have legacy project_scoped field"
    );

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
        Some(serde_json::json!({ "provider": "grok", "api_key": "grok-api-key-xxxxxxxxxxx" })),
    )
    .await;

    // First DELETE → 204.
    let (del1, _) = oneshot_json(
        app.clone(),
        "DELETE",
        &format!("/v1/projects/{project_uuid}/providers/byo-key?provider=grok"),
        Some(org_admin::PROJECT_KEY),
        None,
    )
    .await;
    assert_eq!(del1, StatusCode::NO_CONTENT, "first DELETE must be 204");

    // Second DELETE → 404.
    let (del2, body2) = oneshot_json(
        app,
        "DELETE",
        &format!("/v1/projects/{project_uuid}/providers/byo-key?provider=grok"),
        Some(org_admin::PROJECT_KEY),
        None,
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

    // Seed a real project belonging to a DIFFERENT org, plus an API key for it.
    // With FixedOrg(org_id), the key matches path `unknown_project` (so the
    // cross-project guard passes), and `verify_project(&state, unknown_project, org_id)`
    // must fail closed with 404 project_not_found because the project does not belong to org_id.
    let other_org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name, slug) VALUES ($1, $2, $3)")
        .bind(other_org_id)
        .bind("Other Org")
        .bind(format!("other-org-{other_org_id}"))
        .execute(&pool)
        .await
        .expect("seed other org");
    let unknown_project = Uuid::new_v4();
    let unknown_project_id =
        anseo_core::ProjectId::from_ulid(ulid::Ulid::from_bytes(*unknown_project.as_bytes()));
    sqlx::query("INSERT INTO projects (id, name, organization_id, org_id) VALUES ($1, $2, $3, $3)")
        .bind(unknown_project)
        .bind("Other Project")
        .bind(other_org_id)
        .execute(&pool)
        .await
        .expect("seed other project");
    const UNKNOWN_PROJECT_KEY: &str = "anseo_UnknownProjKey000000000000000000";
    let storage = anseo_storage::Storage::from_pool(pool.clone());
    storage
        .api_keys()
        .insert(
            unknown_project_id,
            "unknown-brand",
            &anseo_core::api_key::sha256_hex(UNKNOWN_PROJECT_KEY),
            &UNKNOWN_PROJECT_KEY[6..14],
        )
        .await
        .expect("seed unknown project key");

    let state = build_state(pool, project_uuid).with_caller_resolver(Arc::new(FixedOrg(org_id)));
    let app = router(state);

    let (status, body) = oneshot_json(
        app,
        "POST",
        &format!("/v1/projects/{unknown_project}/providers/byo-key"),
        Some(UNKNOWN_PROJECT_KEY),
        Some(serde_json::json!({ "provider": "openai", "api_key": "sk-abcdefghijklmno" })),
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
// 400 — validation errors (invalid provider, unknown fields)
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn post_byo_key_returns_400_for_invalid_provider(pool: sqlx::PgPool) {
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
        Some(serde_json::json!({ "provider": "not-a-real-provider", "api_key": "sk-abcdefghijklmno" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "invalid provider must be 400: {body}"
    );
    assert_eq!(body["error"], "validation_failed");

    std::env::remove_var(MASTER_KEY_ENV);
}

/// D2: `#[serde(deny_unknown_fields)]` on `UpsertBYOKeyRequest` — extra fields must
/// cause a 400 (not a silent discard).
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn post_byo_key_returns_400_for_unknown_fields(pool: sqlx::PgPool) {
    let _lock = VAULT_ENV.lock().await;
    std::env::set_var(MASTER_KEY_ENV, TEST_MASTER_KEY_B64);

    let (org_id, project_uuid) = seed_org_project_key(&pool).await;
    seed_entitlement(&pool, org_id, "agency").await;
    let state = build_state(pool, project_uuid).with_caller_resolver(Arc::new(FixedOrg(org_id)));
    let app = router(state);

    let (status, _body) = oneshot_json(
        app,
        "POST",
        &format!("/v1/projects/{project_uuid}/providers/byo-key"),
        Some(org_admin::PROJECT_KEY),
        // `key` is the old field name; with deny_unknown_fields it should be rejected.
        Some(serde_json::json!({ "provider": "openai", "api_key": "sk-abcdefghijklmno", "key": "sk-abcdefghijklmno" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "unknown field must be rejected with 422 (serde body rejection)"
    );

    std::env::remove_var(MASTER_KEY_ENV);
}

// ---------------------------------------------------------------------------
// D3: DELETE via query params (not request body)
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn delete_byo_key_query_params_not_body(pool: sqlx::PgPool) {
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
        Some(serde_json::json!({ "provider": "mistral", "api_key": "sk-abcdefghijklmno" })),
    )
    .await;

    // DELETE with provider as a query param — no request body.
    let (status, _) = oneshot_json(
        app,
        "DELETE",
        &format!("/v1/projects/{project_uuid}/providers/byo-key?provider=mistral"),
        Some(org_admin::PROJECT_KEY),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "DELETE with query param must be 204"
    );

    std::env::remove_var(MASTER_KEY_ENV);
}

// ---------------------------------------------------------------------------
// D6 — credential_mode prompt-run integration tests
// ---------------------------------------------------------------------------

/// Seed a prompt row so `PromptRepo::find_by_name(project_id, name)` succeeds.
async fn seed_prompt(pool: &sqlx::PgPool, project_uuid: Uuid, name: &str) {
    let prompt_id = Uuid::from_u128(ulid::Ulid::new().0);
    sqlx::query(
        "INSERT INTO prompts (id, project_id, name, text, created_at, org_id) \
         VALUES ($1, $2, $3, 'test prompt text', now(), (SELECT org_id FROM projects WHERE id = $2))",
    )
    .bind(prompt_id)
    .bind(project_uuid)
    .bind(name)
    .execute(pool)
    .await
    .expect("seed prompt");
}

/// Build an AppState with Config, ProviderRegistry, and BillingCreditGate so
/// the live-provider path in `create_prompt_run` is fully wired.
fn build_state_with_credit_gate(pool: sqlx::PgPool, project_uuid: Uuid, org_id: Uuid) -> AppState {
    let config = anseo_core::Config::from_yaml_str(
        r#"
schema_version: "0.1"
brand:
  name: "byok-test-brand"
prompts:
  - name: test-prompt
    text: "test"
providers:
  - name: openai
    model: gpt-4o
"#,
    )
    .expect("valid test config");

    let mut registry: anseo_providers::ProviderRegistry = std::collections::HashMap::new();
    let mock =
        anseo_providers::MockProvider::new(anseo_core::ProviderName::Openai).accept_model("gpt-4o");
    registry.insert(anseo_core::ProviderName::Openai, Arc::new(mock));

    let storage = Arc::new(anseo_storage::Storage::from_pool(pool.clone()));
    let credit_gate: Arc<dyn anseo_providers::PreFlightHook> = Arc::new(
        anseo_api::billing_gate::BillingCreditGate::new(Arc::clone(&storage)),
    );

    build_state(pool, project_uuid)
        .with_config(Some(Arc::new(config)))
        .with_provider_registry(Some(Arc::new(registry)))
        .with_credit_gate(Some(credit_gate))
        .with_caller_resolver(Arc::new(FixedOrg(org_id)))
}

/// Free plan + `credential_mode: "byo_key"` → 403 `byok_requires_agency_or_enterprise`
/// (plan check fires before the key vault is ever touched; 0 credits debited).
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn credential_mode_byo_key_returns_403_for_free_plan(pool: sqlx::PgPool) {
    let (org_id, project_uuid) = seed_org_project_key(&pool).await;
    // No org_entitlement row → Free plan.
    seed_prompt(&pool, project_uuid, "test-prompt").await;
    let state = build_state_with_credit_gate(pool, project_uuid, org_id);
    let app = router(state);

    let (status, body) = oneshot_json(
        app,
        "POST",
        "/v1/prompt-runs",
        Some(org_admin::PROJECT_KEY),
        Some(serde_json::json!({
            "prompt_name": "test-prompt",
            "provider": "openai",
            "credential_mode": "byo_key",
        })),
    )
    .await;

    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "Free plan + credential_mode=byo_key must return 403: {body}"
    );
    assert_eq!(
        body["error"], "byok_requires_agency_or_enterprise",
        "error code must match: {body}"
    );
}

/// Agency plan + `credential_mode: "byo_key"` with no BYO key stored
/// → 202 (failed run, not 403); pre_flight is never called so 0 credits debited.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn credential_mode_byo_key_on_agency_no_key_returns_202(pool: sqlx::PgPool) {
    let (org_id, project_uuid) = seed_org_project_key(&pool).await;
    seed_entitlement(&pool, org_id, "agency").await;
    seed_prompt(&pool, project_uuid, "test-prompt").await;
    let state = build_state_with_credit_gate(pool, project_uuid, org_id);
    let app = router(state);

    let (status, body) = oneshot_json(
        app,
        "POST",
        "/v1/prompt-runs",
        Some(org_admin::PROJECT_KEY),
        Some(serde_json::json!({
            "prompt_name": "test-prompt",
            "provider": "openai",
            "credential_mode": "byo_key",
        })),
    )
    .await;

    // BYOK-eligible org, no key stored → failed run record → 202 (not 403).
    assert_eq!(
        status,
        StatusCode::ACCEPTED,
        "Agency + no BYO key → failed run → 202: {body}"
    );
}

/// Explicit `credential_mode: "managed"` bypasses BYOK gating even on a Free plan.
/// The run fails (insufficient credits) but returns 202, not 403.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn credential_mode_managed_bypasses_byok_gate(pool: sqlx::PgPool) {
    let (org_id, project_uuid) = seed_org_project_key(&pool).await;
    // No entitlement row → Free plan. With `managed` mode, BYOK gate is never invoked.
    seed_prompt(&pool, project_uuid, "test-prompt").await;
    let state = build_state_with_credit_gate(pool, project_uuid, org_id);
    let app = router(state);

    let (status, body) = oneshot_json(
        app,
        "POST",
        "/v1/prompt-runs",
        Some(org_admin::PROJECT_KEY),
        Some(serde_json::json!({
            "prompt_name": "test-prompt",
            "provider": "openai",
            "credential_mode": "managed",
        })),
    )
    .await;

    // Must NOT be 403 — managed mode skips BYOK gating entirely.
    // Run fails (no credits in balance) but returns 202 Accepted.
    assert_ne!(
        status,
        StatusCode::FORBIDDEN,
        "credential_mode=managed must not trigger BYOK gate: {body}"
    );
    assert_eq!(
        status,
        StatusCode::ACCEPTED,
        "managed mode → failed run (no credits) → still 202: {body}"
    );
}

// ---------------------------------------------------------------------------
// Story 60.3 Defect 5 — project-scoped API key cross-project 403 guard
// ---------------------------------------------------------------------------

/// D5: A project-scoped API key for Project A used against Project B's BYO
/// key endpoint must receive 403 for all three verbs.
///
/// The fix: all three BYO key handlers extract `AuthenticatedProject` and
/// compare it against the path `project_id` before any other check.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d5_cross_project_api_key_post_returns_403(pool: sqlx::PgPool) {
    let _lock = VAULT_ENV.lock().await;
    std::env::set_var(MASTER_KEY_ENV, TEST_MASTER_KEY_B64);

    let (org_id, project_a_uuid) = seed_org_project_key(&pool).await;
    seed_entitlement(&pool, org_id, "agency").await;

    // project_B_uuid is a random UUID not matching the API key's project.
    let project_b_uuid = Uuid::new_v4();

    let state = build_state(pool, project_a_uuid).with_caller_resolver(Arc::new(FixedOrg(org_id)));
    let app = router(state);

    let (status, body) = oneshot_json(
        app,
        "POST",
        &format!("/v1/projects/{project_b_uuid}/providers/byo-key"),
        Some(org_admin::PROJECT_KEY),
        Some(serde_json::json!({ "provider": "openai", "api_key": "sk-test" })),
    )
    .await;

    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "POST with cross-project key must return 403; body={body}"
    );

    std::env::remove_var(MASTER_KEY_ENV);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d5_cross_project_api_key_get_returns_403(pool: sqlx::PgPool) {
    let (org_id, project_a_uuid) = seed_org_project_key(&pool).await;
    seed_entitlement(&pool, org_id, "agency").await;

    let project_b_uuid = Uuid::new_v4();

    let state = build_state(pool, project_a_uuid).with_caller_resolver(Arc::new(FixedOrg(org_id)));
    let app = router(state);

    let (status, body) = oneshot_json(
        app,
        "GET",
        &format!("/v1/projects/{project_b_uuid}/providers/byo-key"),
        Some(org_admin::PROJECT_KEY),
        None,
    )
    .await;

    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "GET with cross-project key must return 403; body={body}"
    );
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d5_cross_project_api_key_delete_returns_403(pool: sqlx::PgPool) {
    let (org_id, project_a_uuid) = seed_org_project_key(&pool).await;
    seed_entitlement(&pool, org_id, "agency").await;

    let project_b_uuid = Uuid::new_v4();

    let state = build_state(pool, project_a_uuid).with_caller_resolver(Arc::new(FixedOrg(org_id)));
    let app = router(state);

    let (status, body) = oneshot_json(
        app,
        "DELETE",
        &format!("/v1/projects/{project_b_uuid}/providers/byo-key?provider=openai"),
        Some(org_admin::PROJECT_KEY),
        None,
    )
    .await;

    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "DELETE with cross-project key must return 403; body={body}"
    );
}

/// D5 extra: scope="organization" with an unknown `:project_id` must still
/// return 404 (`verify_project` fires unconditionally before `resolve_scope`).
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d5_org_scope_unknown_project_fails_closed(pool: sqlx::PgPool) {
    let _lock = VAULT_ENV.lock().await;
    std::env::set_var(MASTER_KEY_ENV, TEST_MASTER_KEY_B64);

    let (org_id, project_uuid) = seed_org_project_key(&pool).await;
    seed_entitlement(&pool, org_id, "agency").await;

    // Seed a real project belonging to a DIFFERENT org, plus an API key for it.
    // With FixedOrg(org_id), the key matches path `unknown_project` (so the
    // cross-project guard passes), and `verify_project` must fail closed with 404
    // even when scope="organization".
    let other_org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name, slug) VALUES ($1, $2, $3)")
        .bind(other_org_id)
        .bind("Other Org Scope")
        .bind(format!("other-org-scope-{other_org_id}"))
        .execute(&pool)
        .await
        .expect("seed other org");
    let unknown_project = Uuid::new_v4();
    let unknown_project_id =
        anseo_core::ProjectId::from_ulid(ulid::Ulid::from_bytes(*unknown_project.as_bytes()));
    sqlx::query("INSERT INTO projects (id, name, organization_id, org_id) VALUES ($1, $2, $3, $3)")
        .bind(unknown_project)
        .bind("Other Org Scope Project")
        .bind(other_org_id)
        .execute(&pool)
        .await
        .expect("seed other project");
    const UNKNOWN_ORG_KEY: &str = "anseo_UnknownOrgScopeKey00000000000000";
    let storage = anseo_storage::Storage::from_pool(pool.clone());
    storage
        .api_keys()
        .insert(
            unknown_project_id,
            "unknown-org-brand",
            &anseo_core::api_key::sha256_hex(UNKNOWN_ORG_KEY),
            &UNKNOWN_ORG_KEY[6..14],
        )
        .await
        .expect("seed key");

    let state = build_state(pool, project_uuid).with_caller_resolver(Arc::new(FixedOrg(org_id)));
    let app = router(state);

    // POST with scope="organization" and unknown project_id → 404.
    let (post_status, post_body) = oneshot_json(
        app.clone(),
        "POST",
        &format!("/v1/projects/{unknown_project}/providers/byo-key"),
        Some(UNKNOWN_ORG_KEY),
        Some(serde_json::json!({
            "provider": "openai",
            "api_key": "sk-abcdefghijklmno",
            "scope": "organization",
        })),
    )
    .await;
    assert_eq!(
        post_status,
        StatusCode::NOT_FOUND,
        "org-scope POST to unknown project must be 404: {post_body}"
    );
    assert_eq!(post_body["error"], "project_not_found");

    // GET with unknown project_id → 404.
    let (get_status, get_body) = oneshot_json(
        app.clone(),
        "GET",
        &format!("/v1/projects/{unknown_project}/providers/byo-key"),
        Some(UNKNOWN_ORG_KEY),
        None,
    )
    .await;
    assert_eq!(
        get_status,
        StatusCode::NOT_FOUND,
        "GET unknown project must be 404: {get_body}"
    );
    assert_eq!(get_body["error"], "project_not_found");

    // DELETE with scope=organization and unknown project_id → 404.
    let (del_status, del_body) = oneshot_json(
        app,
        "DELETE",
        &format!(
            "/v1/projects/{unknown_project}/providers/byo-key?provider=openai&scope=organization"
        ),
        Some(UNKNOWN_ORG_KEY),
        None,
    )
    .await;
    assert_eq!(
        del_status,
        StatusCode::NOT_FOUND,
        "DELETE unknown project with org scope must be 404: {del_body}"
    );
    assert_eq!(del_body["error"], "project_not_found");

    std::env::remove_var(MASTER_KEY_ENV);
}

// ---------------------------------------------------------------------------
// D3a — Schedule CRUD: credential_mode field validation
// ---------------------------------------------------------------------------

/// Helper: build a minimal schedule request body.
fn schedule_body(name: &str, credential_mode: Option<&str>) -> serde_json::Value {
    let mut body = serde_json::json!({
        "name": name,
        "cron": "hourly",
        "prompts": ["test-prompt"],
        "providers": ["openai"],
    });
    if let Some(cm) = credential_mode {
        body["credential_mode"] = serde_json::json!(cm);
    }
    body
}

/// D3a: Creating a schedule with `credential_mode` = "auto" / "managed" /
/// "byo_key" succeeds; the value is persisted and returned in GET.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn d3a_schedule_crud_credential_mode(pool: sqlx::PgPool) {
    let (org_id, project_uuid) = seed_org_project_key(&pool).await;
    seed_entitlement(&pool, org_id, "agency").await;
    seed_prompt(&pool, project_uuid, "test-prompt").await;

    let state = build_state(pool, project_uuid).with_caller_resolver(Arc::new(FixedOrg(org_id)));
    let app = router(state);

    // POST with credential_mode = "byo_key" → 201.
    let (status1, body1) = oneshot_json(
        app.clone(),
        "POST",
        "/v1/schedules",
        Some(org_admin::PROJECT_KEY),
        Some(schedule_body("cred-mode-byok", Some("byo_key"))),
    )
    .await;
    assert_eq!(
        status1,
        StatusCode::CREATED,
        "POST with byo_key must be 201: {body1}"
    );
    assert_eq!(
        body1["credential_mode"], "byo_key",
        "credential_mode must be persisted: {body1}"
    );
    let schedule_id = body1["id"].as_str().expect("id must be string");

    // GET → credential_mode round-trips.
    let (get_status, get_body) = oneshot_json(
        app.clone(),
        "GET",
        &format!("/v1/schedules/{schedule_id}"),
        Some(org_admin::PROJECT_KEY),
        None,
    )
    .await;
    assert_eq!(get_status, StatusCode::OK, "GET must be 200: {get_body}");
    assert_eq!(
        get_body["credential_mode"], "byo_key",
        "GET must return persisted credential_mode: {get_body}"
    );

    // PUT → update credential_mode to "managed".
    let (put_status, put_body) = oneshot_json(
        app.clone(),
        "PUT",
        &format!("/v1/schedules/{schedule_id}"),
        Some(org_admin::PROJECT_KEY),
        Some(serde_json::json!({ "credential_mode": "managed" })),
    )
    .await;
    assert_eq!(put_status, StatusCode::OK, "PUT must be 200: {put_body}");
    assert_eq!(
        put_body["credential_mode"], "managed",
        "PUT must update credential_mode: {put_body}"
    );

    // POST with credential_mode = "auto" (default) → 201.
    let (status2, body2) = oneshot_json(
        app.clone(),
        "POST",
        "/v1/schedules",
        Some(org_admin::PROJECT_KEY),
        Some(schedule_body("cred-mode-auto", Some("auto"))),
    )
    .await;
    assert_eq!(
        status2,
        StatusCode::CREATED,
        "POST with auto must be 201: {body2}"
    );
    assert_eq!(body2["credential_mode"], "auto");

    // POST with invalid credential_mode → 400 "invalid_credential_mode".
    let (bad_status, bad_body) = oneshot_json(
        app,
        "POST",
        "/v1/schedules",
        Some(org_admin::PROJECT_KEY),
        Some(schedule_body("cred-mode-invalid", Some("invalid_value"))),
    )
    .await;
    assert_eq!(
        bad_status,
        StatusCode::BAD_REQUEST,
        "invalid credential_mode must be 400: {bad_body}"
    );
    assert_eq!(
        bad_body["error"], "invalid_credential_mode",
        "error code must be invalid_credential_mode: {bad_body}"
    );
}

// ---------------------------------------------------------------------------
// Story 60.4 — synchronous model rejection on POST /v1/prompt-runs
// ---------------------------------------------------------------------------

const SEEDED_QCR: i32 = 500;

/// Counts `run` calls so tests can prove whether a provider was invoked.
struct CountingProvider {
    inner: Arc<dyn anseo_providers::Provider>,
    calls: Arc<AtomicUsize>,
    /// Parameters of every request that reached `run`.
    seen: Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
}

fn counting_provider(
    name: anseo_core::ProviderName,
    model: &str,
    calls: &Arc<AtomicUsize>,
) -> Arc<dyn anseo_providers::Provider> {
    Arc::new(CountingProvider {
        inner: Arc::new(
            anseo_providers::MockProvider::new(name)
                .accept_model(model)
                .queue_response("counted response"),
        ),
        calls: Arc::clone(calls),
        seen: Arc::default(),
    })
}

#[async_trait::async_trait]
impl anseo_providers::Provider for CountingProvider {
    fn name(&self) -> anseo_core::ProviderName {
        self.inner.name()
    }

    fn validate_model(&self, model: &str) -> Result<String, anseo_providers::ProviderError> {
        self.inner.validate_model(model)
    }

    async fn run(
        &self,
        request: anseo_providers::ProviderRequest,
    ) -> Result<anseo_providers::ProviderResponse, anseo_providers::ProviderError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.seen
            .lock()
            .unwrap()
            .push(request.request_parameters.clone());
        self.inner.run(request).await
    }
}

/// The real `BillingCreditGate`, except that a successfully resolved BYO
/// provider is swapped for a counting mock so no request leaves the process.
/// Plan eligibility and key decryption still run in the real gate.
struct MockByoGate {
    inner: anseo_api::billing_gate::BillingCreditGate,
    byo: Arc<dyn anseo_providers::Provider>,
}

#[async_trait::async_trait]
impl anseo_providers::PreFlightHook for MockByoGate {
    async fn pre_flight(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        ref_id: &str,
        provider: &str,
        model: &str,
        is_byok: bool,
        params: &serde_json::Value,
    ) -> Result<anseo_providers::PreFlightDecision, anseo_providers::PreFlightError> {
        self.inner
            .pre_flight(org_id, project_id, ref_id, provider, model, is_byok, params)
            .await
    }

    async fn on_success(
        &self,
        org_id: Uuid,
        ref_id: &str,
    ) -> Result<(), anseo_providers::PreFlightError> {
        self.inner.on_success(org_id, ref_id).await
    }

    async fn on_provider_error(
        &self,
        org_id: Uuid,
        ref_id: &str,
        receipt: &anseo_storage::repositories::credits::DebitReceipt,
    ) -> Result<(), anseo_providers::PreFlightError> {
        self.inner.on_provider_error(org_id, ref_id, receipt).await
    }

    async fn try_resolve_byo(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        provider: &str,
    ) -> Result<Option<Arc<dyn anseo_providers::Provider>>, anseo_providers::PreFlightError> {
        let resolved = self
            .inner
            .try_resolve_byo(org_id, project_id, provider)
            .await?;
        Ok(resolved.map(|_| Arc::clone(&self.byo)))
    }

    async fn has_byo_key_stored(
        &self,
        org_id: Uuid,
        project_id: Uuid,
        provider: &str,
    ) -> Result<bool, anseo_providers::PreFlightError> {
        self.inner
            .has_byo_key_stored(org_id, project_id, provider)
            .await
    }
}

/// Router with one configured (provider, model), a funded credit balance and
/// a counter shared by the managed and BYO providers.
async fn model_gate_app(
    pool: &sqlx::PgPool,
    plan: &str,
    provider: &str,
    model: &str,
) -> (axum::Router, Uuid, Uuid, Arc<AtomicUsize>) {
    let (org_id, project_uuid) = seed_org_project_key(pool).await;
    seed_entitlement(pool, org_id, plan).await;
    seed_prompt(pool, project_uuid, "test-prompt").await;

    let storage = Arc::new(anseo_storage::Storage::from_pool(pool.clone()));
    storage
        .credits()
        .grant_monthly_credits(
            org_id,
            SEEDED_QCR,
            chrono::Utc::now() + chrono::Duration::days(30),
            Some("model-gate-grant"),
        )
        .await
        .expect("grant credits");

    let config = anseo_core::Config::from_yaml_str(&format!(
        r#"
schema_version: "0.1"
brand:
  name: "byok-test-brand"
prompts:
  - name: test-prompt
    text: "test"
providers:
  - name: {provider}
    model: {model}
"#
    ))
    .expect("valid test config");

    let name = anseo_core::ProviderName::parse(provider).expect("known provider");
    let calls = Arc::new(AtomicUsize::new(0));
    let mut registry: anseo_providers::ProviderRegistry = std::collections::HashMap::new();
    registry.insert(name.clone(), counting_provider(name.clone(), model, &calls));
    let gate = MockByoGate {
        inner: anseo_api::billing_gate::BillingCreditGate::new(storage),
        byo: counting_provider(name, model, &calls),
    };

    let state = build_state(pool.clone(), project_uuid)
        .with_config(Some(Arc::new(config)))
        .with_provider_registry(Some(Arc::new(registry)))
        .with_credit_gate(Some(Arc::new(gate)))
        .with_caller_resolver(Arc::new(FixedOrg(org_id)));
    (router(state), org_id, project_uuid, calls)
}

async fn post_run(
    app: axum::Router,
    provider: &str,
    mode: &str,
) -> (StatusCode, serde_json::Value) {
    oneshot_json(
        app,
        "POST",
        "/v1/prompt-runs",
        Some(org_admin::PROJECT_KEY),
        Some(serde_json::json!({
            "prompt_name": "test-prompt",
            "provider": provider,
            "credential_mode": mode,
        })),
    )
    .await
}

/// (monthly balance, ledger debit rows, prompt_runs rows)
async fn side_effects(pool: &sqlx::PgPool, org_id: Uuid, project_uuid: Uuid) -> (i32, i64, i64) {
    let balance = anseo_storage::Storage::from_pool(pool.clone())
        .credits()
        .get_balance(org_id)
        .await
        .expect("get_balance")
        .expect("balance row")
        .monthly_remaining_qcr;
    let debits = sqlx::query_scalar(
        "SELECT COUNT(*) FROM credit_ledger WHERE org_id = $1 AND reason = 'debit'",
    )
    .bind(org_id)
    .fetch_one(pool)
    .await
    .expect("count debits");
    let runs = sqlx::query_scalar(
        "SELECT COUNT(*) FROM prompt_runs r JOIN prompts p ON p.id = r.prompt_id \
         WHERE p.project_id = $1",
    )
    .bind(project_uuid)
    .fetch_one(pool)
    .await
    .expect("count runs");
    (balance, debits, runs)
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn managed_frontier_model_returns_403_with_no_side_effects(pool: sqlx::PgPool) {
    let (app, org_id, project_uuid, calls) =
        model_gate_app(&pool, "agency", "openai", "gpt-6.3-astra").await;

    let (status, body) = post_run(app, "openai", "managed").await;

    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["error"], "frontier_model_requires_byok", "{body}");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        side_effects(&pool, org_id, project_uuid).await,
        (SEEDED_QCR, 0, 0)
    );
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn managed_openrouter_auto_returns_422_with_no_side_effects(pool: sqlx::PgPool) {
    let (app, org_id, project_uuid, calls) =
        model_gate_app(&pool, "agency", "openrouter", "openrouter/auto").await;

    let (status, body) = post_run(app, "openrouter", "managed").await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"], "unsupported_model", "{body}");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        side_effects(&pool, org_id, project_uuid).await,
        (SEEDED_QCR, 0, 0)
    );
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn agency_byok_frontier_model_succeeds_at_one_qcr(pool: sqlx::PgPool) {
    let _lock = VAULT_ENV.lock().await;
    std::env::set_var(MASTER_KEY_ENV, TEST_MASTER_KEY_B64);
    let (app, org_id, project_uuid, calls) =
        model_gate_app(&pool, "agency", "openai", "gpt-6.3-astra").await;

    let (key_status, key_body) = oneshot_json(
        app.clone(),
        "POST",
        &format!("/v1/projects/{project_uuid}/providers/byo-key"),
        Some(org_admin::PROJECT_KEY),
        Some(serde_json::json!({ "provider": "openai", "api_key": "sk-abcdefghijklmno" })),
    )
    .await;
    assert_eq!(key_status, StatusCode::CREATED, "{key_body}");

    let (status, body) = post_run(app, "openai", "byo_key").await;

    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["status"], "ok", "{body}");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        side_effects(&pool, org_id, project_uuid).await,
        (SEEDED_QCR - 1, 1, 1)
    );
    std::env::remove_var(MASTER_KEY_ENV);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn starter_and_pro_byok_frontier_model_stays_blocked(pool: sqlx::PgPool) {
    let (app, org_id, project_uuid, calls) =
        model_gate_app(&pool, "starter", "openai", "gpt-6.3-astra").await;

    for plan in ["starter", "pro"] {
        seed_entitlement(&pool, org_id, plan).await;
        let (status, body) = post_run(app.clone(), "openai", "byo_key").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{plan}: {body}");
        assert_eq!(
            body["error"], "byok_requires_agency_or_enterprise",
            "{plan}"
        );
    }

    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        side_effects(&pool, org_id, project_uuid).await,
        (SEEDED_QCR, 0, 0)
    );
}

/// D6: a direct adapter's own `validate_model` rejection is a synchronous 422.
/// The unreachable base URL guarantees nothing leaves the process.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn direct_provider_unknown_model_returns_422_with_no_side_effects(pool: sqlx::PgPool) {
    let calls = Arc::new(AtomicUsize::new(0));
    let openai = anseo_providers::openai::OpenAiProvider::with_base_url(
        anseo_core::Secret::new("test"),
        "http://127.0.0.1:1",
    );
    let provider = Arc::new(CountingProvider {
        inner: Arc::new(openai),
        calls: Arc::clone(&calls),
        seen: Arc::default(),
    });
    let (app, org_id, project_uuid) =
        single_provider_app(&pool, "openai", "gpt-nonexistent", provider).await;

    let (status, body) = post_run(app, "openai", "managed").await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"], "unsupported_model", "{body}");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        side_effects(&pool, org_id, project_uuid).await,
        (SEEDED_QCR, 0, 0)
    );
}

/// D1: `web_search` is charged at the search tier AND reaches the provider and
/// the persisted row; client billing overrides reach neither.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn web_search_parameter_is_charged_forwarded_and_persisted(pool: sqlx::PgPool) {
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let provider = Arc::new(CountingProvider {
        inner: Arc::new(
            anseo_providers::MockProvider::new(anseo_core::ProviderName::Openai)
                .accept_model("gpt-4o")
                .queue_response("searched"),
        ),
        calls: Arc::default(),
        seen: Arc::clone(&seen),
    });
    let (app, org_id, project_uuid) =
        single_provider_app(&pool, "openai", "gpt-4o", provider).await;

    let (status, body) = oneshot_json(
        app,
        "POST",
        "/v1/prompt-runs",
        Some(org_admin::PROJECT_KEY),
        Some(serde_json::json!({
            "prompt_name": "test-prompt",
            "provider": "openai",
            "credential_mode": "managed",
            "request_parameters": {"web_search": true, "tier": "tier1_standard", "cost": 0},
        })),
    )
    .await;

    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(
        *seen.lock().unwrap(),
        vec![serde_json::json!({"web_search": true})]
    );
    assert_eq!(
        side_effects(&pool, org_id, project_uuid).await,
        (SEEDED_QCR - 40, 1, 1)
    );
    let persisted: serde_json::Value = sqlx::query_scalar(
        "SELECT r.request_parameters FROM prompt_runs r JOIN prompts p ON p.id = r.prompt_id \
         WHERE p.project_id = $1",
    )
    .bind(project_uuid)
    .fetch_one(&pool)
    .await
    .expect("persisted row");
    assert_eq!(
        persisted,
        serde_json::json!({"web_search": true, "triggered_by": null})
    );
}

/// Router with one funded Agency org and exactly one managed provider.
async fn single_provider_app(
    pool: &sqlx::PgPool,
    provider: &str,
    model: &str,
    instance: Arc<dyn anseo_providers::Provider>,
) -> (axum::Router, Uuid, Uuid) {
    let (org_id, project_uuid) = seed_org_project_key(pool).await;
    seed_entitlement(pool, org_id, "agency").await;
    seed_prompt(pool, project_uuid, "test-prompt").await;

    let storage = Arc::new(anseo_storage::Storage::from_pool(pool.clone()));
    storage
        .credits()
        .grant_monthly_credits(
            org_id,
            SEEDED_QCR,
            chrono::Utc::now() + chrono::Duration::days(30),
            Some("single-provider-grant"),
        )
        .await
        .expect("grant credits");

    let config = anseo_core::Config::from_yaml_str(&format!(
        r#"
schema_version: "0.1"
brand:
  name: "byok-test-brand"
prompts:
  - name: test-prompt
    text: "test"
providers:
  - name: {provider}
    model: {model}
"#
    ))
    .expect("valid test config");

    let name = anseo_core::ProviderName::parse(provider).expect("known provider");
    let mut registry: anseo_providers::ProviderRegistry = std::collections::HashMap::new();
    registry.insert(name, instance);
    let gate = anseo_api::billing_gate::BillingCreditGate::new(storage);

    let state = build_state(pool.clone(), project_uuid)
        .with_config(Some(Arc::new(config)))
        .with_provider_registry(Some(Arc::new(registry)))
        .with_credit_gate(Some(Arc::new(gate)))
        .with_caller_resolver(Arc::new(FixedOrg(org_id)));
    (router(state), org_id, project_uuid)
}
