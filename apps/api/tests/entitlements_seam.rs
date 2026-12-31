//! Story 57.3 AC-3, AC-4 — entitlements seam tests.
//!
//! AC-3 (`org_branding_402_unchanged_on_free`, `org_branding_200_on_pro`):
//!   Live-DB tests. `PlanEntitlements` (the default) gates `PUT /v1/orgs/:id/branding`
//!   exactly as the inline billing check did before 57.3: Free → 402, Pro → 200.
//!   Run with:
//!   ```
//!   DATABASE_URL=postgres://... cargo test -p anseo-api --test entitlements_seam --ignored
//!   ```
//!
//! AC-4: verified in `crates/core/src/entitlements.rs` (unit) and
//!       `apps/worker/tests/run_quota_characterization.rs` (oss_types_are_not_defaults).

#[path = "../../../crates/storage/tests/support/restricted.rs"]
mod restricted;

use std::sync::{Arc, OnceLock};

use anseo_api::{router, AppState};
use anseo_core::{entitlements::OssEntitlements, ProjectId};
use axum::{
    body::{to_bytes, Body},
    http::{Request, StatusCode},
};
use tower::ServiceExt;
use uuid::Uuid;

// ── Serialise env-var mutations across concurrent tests ──────────────────────

static OPERATOR_ENV_MUTEX: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
fn operator_env_mutex() -> &'static tokio::sync::Mutex<()> {
    OPERATOR_ENV_MUTEX.get_or_init(|| tokio::sync::Mutex::new(()))
}

const OPERATOR_KEY: &str = "entitlements-seam-op-key-57-3";

// ── Helpers ───────────────────────────────────────────────────────────────────

fn app_for(pool: &sqlx::PgPool) -> axum::Router {
    anseo_core::forbid_keyring();
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    router(AppState::new(
        Arc::new(restricted::app_storage(pool)),
        ProjectId::new(),
        events,
        Arc::new("entitlements-seam-brand".to_string()),
    ))
}

/// Create an org and return its id.
async fn create_org(pool: &sqlx::PgPool, slug: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ($1, $2) RETURNING id")
        .bind(slug)
        .bind(slug)
        .fetch_one(pool)
        .await
        .expect("insert org")
}

/// Upsert the plan for `org_id`.
async fn set_plan(pool: &sqlx::PgPool, org_id: Uuid, plan: &str) {
    sqlx::query(
        "INSERT INTO org_entitlements (org_id, plan, seat_count, synced_at) \
         VALUES ($1, $2, 1, now()) \
         ON CONFLICT (org_id) DO UPDATE SET plan = EXCLUDED.plan",
    )
    .bind(org_id)
    .bind(plan)
    .execute(pool)
    .await
    .expect("upsert entitlements");
}

/// Send PUT /v1/orgs/:org_id/branding with the operator key.
async fn put_branding(app: axum::Router, org_id: Uuid, key: &str) -> (StatusCode, String) {
    let body = serde_json::to_vec(&serde_json::json!({"logo_url": "https://example.com/logo.png"}))
        .unwrap();
    let req = Request::builder()
        .method("PUT")
        .uri(format!("/v1/orgs/{org_id}/branding"))
        .header("x-anseo-api-key", key)
        .header("content-type", "application/json")
        .body(Body::from(body))
        .expect("request");
    let resp = app.oneshot(req).await.expect("infallible");
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1 << 20).await.expect("body");
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

// ── AC-3 live-DB tests ────────────────────────────────────────────────────────

/// AC-3: PlanEntitlements (default) returns 402 for a Free org — identical to
/// the pre-57.3 inline billing check. The body shape is byte-identical to what
/// the handler produced before the seam was introduced.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
#[ignore]
async fn org_branding_402_unchanged_on_free(pool: sqlx::PgPool) {
    anseo_core::forbid_keyring();
    let _guard = operator_env_mutex().lock().await;
    std::env::set_var("ANSEO_OPERATOR_API_KEY", OPERATOR_KEY);

    let org_id = create_org(&pool, "entitlements-seam-free").await;
    // No set_plan → defaults to Free (no org_entitlements row).

    let (status, body) = put_branding(app_for(&pool), org_id, OPERATOR_KEY).await;

    assert_eq!(
        status,
        StatusCode::PAYMENT_REQUIRED,
        "Free org must return 402 (body: {body})"
    );
    let json: serde_json::Value = serde_json::from_str(&body).expect("valid JSON");
    assert_eq!(
        json["error"], "plan_upgrade_required",
        "error code must be plan_upgrade_required (body: {body})"
    );
    assert_eq!(
        json["message"], "org branding is available on Pro and Enterprise plans",
        "message must be byte-identical to pre-57.3 (body: {body})"
    );
}

/// AC-3: PlanEntitlements (default) returns 200 for a Pro org — the handler
/// proceeds past the plan gate and upserts the branding row.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
#[ignore]
async fn org_branding_200_on_pro(pool: sqlx::PgPool) {
    anseo_core::forbid_keyring();
    let _guard = operator_env_mutex().lock().await;
    std::env::set_var("ANSEO_OPERATOR_API_KEY", OPERATOR_KEY);

    let org_id = create_org(&pool, "entitlements-seam-pro").await;
    set_plan(&pool, org_id, "pro").await;

    let (status, body) = put_branding(app_for(&pool), org_id, OPERATOR_KEY).await;

    assert_eq!(
        status,
        StatusCode::OK,
        "Pro org must return 200 from update_branding (body: {body})"
    );
}

/// AC-3: Same for Enterprise.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
#[ignore]
async fn org_branding_200_on_enterprise(pool: sqlx::PgPool) {
    anseo_core::forbid_keyring();
    let _guard = operator_env_mutex().lock().await;
    std::env::set_var("ANSEO_OPERATOR_API_KEY", OPERATOR_KEY);

    let org_id = create_org(&pool, "entitlements-seam-enterprise").await;
    set_plan(&pool, org_id, "enterprise").await;

    let (status, body) = put_branding(app_for(&pool), org_id, OPERATOR_KEY).await;

    assert_eq!(
        status,
        StatusCode::OK,
        "Enterprise org must return 200 from update_branding (body: {body})"
    );
}

/// AC-4: AppState default entitlements are `PlanEntitlements` (kind=`"plan"`), not
/// `OssEntitlements` (kind=`"oss"`).
///
/// Behavioral separator: for a Pro org, the default (`PlanEntitlements`) grants
/// `org.white_label` and returns 200; `OssEntitlements` refuses all `PRO_FEATURES`
/// and would return 402 for the same request. This observable is what separates the
/// two implementations — a Free-org check cannot distinguish them because both refuse.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
#[ignore]
async fn oss_types_are_not_defaults(pool: sqlx::PgPool) {
    anseo_core::forbid_keyring();
    let _guard = operator_env_mutex().lock().await;
    std::env::set_var("ANSEO_OPERATOR_API_KEY", OPERATOR_KEY);

    // Type-level assertion: AppState::new uses PlanEntitlements, not OssEntitlements.
    let storage = Arc::new(restricted::app_storage(&pool));
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    let state = AppState::new(
        Arc::clone(&storage),
        ProjectId::new(),
        events,
        Arc::new("oss-sep-test".to_string()),
    );
    assert_eq!(
        state.entitlements.kind(),
        "plan",
        "AppState default entitlements must be PlanEntitlements (kind='plan')"
    );
    assert_ne!(
        state.entitlements.kind(),
        "oss",
        "OssEntitlements must NOT be the AppState default"
    );

    // Behavioral separator: Pro org → PlanEntitlements (default) → Granted → 200.
    let org_id = create_org(&pool, "oss-sep-pro-57-3").await;
    set_plan(&pool, org_id, "pro").await;

    let (status_plan, body_plan) = put_branding(app_for(&pool), org_id, OPERATOR_KEY).await;
    assert_eq!(
        status_plan,
        StatusCode::OK,
        "Pro org with PlanEntitlements (default) must return 200 (body: {body_plan})"
    );

    // Same Pro org with OssEntitlements swapped in → UpgradeRequired → 402.
    let oss_app = {
        let (ev2, _) = anseo_scheduler::worker::event_channel();
        let oss_state = AppState::new(
            Arc::new(restricted::app_storage(&pool)),
            ProjectId::new(),
            ev2,
            Arc::new("oss-sep-oss".to_string()),
        )
        .with_entitlements(Arc::new(OssEntitlements));
        router(oss_state)
    };
    let (status_oss, body_oss) = put_branding(oss_app, org_id, OPERATOR_KEY).await;
    assert_eq!(
        status_oss,
        StatusCode::PAYMENT_REQUIRED,
        "Pro org with OssEntitlements must return 402 (body: {body_oss})"
    );
}
