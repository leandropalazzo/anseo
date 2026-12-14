//! Shared fixtures for the organization-administration route tests.

#![allow(dead_code)]

use std::sync::Arc;

use anseo_api::{router, AppState};
use anseo_core::ProjectId;
use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use tower::ServiceExt;
use uuid::Uuid;

/// Operator credential configured for every test in this binary.
pub const OPERATOR_KEY: &str = "ogeo_operator_admin_surface_key_00";
/// A well-formed project API key (`ogeo_<32 base62>`).
pub const PROJECT_KEY: &str = "ogeo_OrgAdminSurfaceProjectKey0000000";
pub const PROJECT_BRAND: &str = "org-admin-surface-brand";

/// Routes under the org-administration prefixes that are deliberately NOT
/// behind the operator credential, with the reason.
pub const PUBLIC_EXCEPTIONS: &[(&str, &str, &str)] = &[(
    "POST",
    "/v1/orgs/:org_id/billing/stripe-webhook",
    "called by the payment provider; authenticated by its signature header",
)];

pub fn configure_operator_key() {
    std::env::set_var("ANSEO_OPERATOR_API_KEY", OPERATOR_KEY);
}

pub fn is_org_admin_path(path: &str) -> bool {
    path == "/v1/orgs"
        || path.starts_with("/v1/orgs/")
        || path == "/v1/admin"
        || path.starts_with("/v1/admin/")
}

pub fn is_public_exception(method: &str, path: &str) -> bool {
    PUBLIC_EXCEPTIONS
        .iter()
        .any(|(m, p, _)| *m == method && *p == path)
}

pub fn state_for(pool: sqlx::PgPool, project_id: ProjectId) -> AppState {
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    AppState {
        storage: Arc::new(anseo_storage::Storage::from_pool(pool)),
        project_id,
        events,
        config: None,
        provider_registry: None,
        configured_project: Arc::new(PROJECT_BRAND.to_string()),
        setup_install_state: Arc::new(tokio::sync::RwLock::new(std::collections::HashMap::new())),
        serve_info: None,
        loaded_plugins: Arc::new(Vec::new()),
        rate_limit: anseo_api::middleware::rate_limit::RateLimitStore::new(),
    }
}

/// State over a pool that never connects: every DB call fails fast.
pub fn offline_state() -> AppState {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(250))
        .connect_lazy("postgres://anseo:anseo@127.0.0.1:1/__org_admin_surface__")
        .expect("connect_lazy never IOs synchronously");
    state_for(pool, ProjectId::new())
}

/// Router over [`offline_state`].
pub fn offline_router() -> axum::Router {
    router(offline_state())
}

pub async fn send(
    app: &axum::Router,
    method: &str,
    uri: &str,
    key: Option<&str>,
    json: Option<serde_json::Value>,
) -> (StatusCode, String) {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(k) = key {
        b = b
            .header("x-anseo-api-key", k)
            .header("x-anseo-project", PROJECT_BRAND);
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
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

pub struct Fixture {
    pub app: axum::Router,
    pub pool: sqlx::PgPool,
    pub org_home: Uuid,
    pub org_other: Uuid,
    pub operator: Uuid,
    pub brand: Uuid,
}

pub async fn fixture(pool: sqlx::PgPool) -> Fixture {
    configure_operator_key();
    assert!(anseo_core::api_key::looks_like_key(PROJECT_KEY));
    let storage = anseo_storage::Storage::from_pool(pool.clone());
    let pid = anseo_core::project_id_for_name(PROJECT_BRAND);
    storage
        .projects()
        .insert(&anseo_storage::models::ProjectRow {
            id: pid,
            name: PROJECT_BRAND.into(),
            organization_id: None,
            tenant_id: None,
            created_at: chrono::Utc::now(),
        })
        .await
        .expect("seed project");
    storage
        .api_keys()
        .insert(
            pid,
            "org-admin-surface",
            &anseo_core::api_key::sha256_hex(PROJECT_KEY),
            &PROJECT_KEY[5..13],
        )
        .await
        .expect("seed key");
    let org_home: Uuid = sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default'")
        .fetch_one(&pool)
        .await
        .expect("default org");
    let org_other: Uuid = sqlx::query_scalar(
        "INSERT INTO organizations (slug, name) VALUES ('second-org', 'Second') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .expect("seed org");
    let operator: Uuid =
        sqlx::query_scalar("INSERT INTO operators (login) VALUES ('portal-user') RETURNING id")
            .fetch_one(&pool)
            .await
            .expect("seed operator");
    let support: Uuid =
        sqlx::query_scalar("INSERT INTO operators (login) VALUES ('support-user') RETURNING id")
            .fetch_one(&pool)
            .await
            .expect("seed operator");
    let brand = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO brand_grants (operator_id, project_id, org_id, is_portal) \
         VALUES ($1, $2, $3, true)",
    )
    .bind(operator)
    .bind(brand)
    .bind(org_other)
    .execute(&pool)
    .await
    .expect("seed portal grant");
    sqlx::query(
        "INSERT INTO impersonation_grants \
         (support_operator_id, target_org_id, granted_by, expires_at, reason) \
         VALUES ($1, $2, $1, now() + interval '1 hour', 'scheduled support')",
    )
    .bind(support)
    .bind(org_other)
    .execute(&pool)
    .await
    .expect("seed impersonation grant");
    sqlx::query(
        "INSERT INTO dsar_requests (org_id, kind, subject_email) \
         VALUES ($1, 'access', 'subject@example.com')",
    )
    .bind(org_other)
    .execute(&pool)
    .await
    .expect("seed dsar request");
    Fixture {
        app: router(state_for(pool.clone(), pid)),
        pool,
        org_home,
        org_other,
        operator,
        brand,
    }
}

/// Snapshot of every table the org-administration routes write.
pub async fn table_state(pool: &sqlx::PgPool) -> Vec<String> {
    let mut out = Vec::new();
    let grants: Vec<(Uuid, Uuid, Uuid, bool)> = sqlx::query_as(
        "SELECT operator_id, project_id, org_id, is_portal FROM brand_grants \
         ORDER BY operator_id, project_id",
    )
    .fetch_all(pool)
    .await
    .expect("brand_grants");
    out.push(format!("brand_grants={grants:?}"));
    for table in [
        "impersonation_grants",
        "dsar_requests",
        "org_offboarding",
        "oidc_sso_connectors",
        "org_audit_events",
    ] {
        let n: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
            .fetch_one(pool)
            .await
            .expect("count");
        out.push(format!("{table}={n}"));
    }
    out
}
