//! With no operator credential configured, the organization administration
//! routes fail closed with 503, whatever key is presented. Kept in its own
//! test binary because it needs `ANSEO_OPERATOR_API_KEY` unset for the whole
//! process.

#[path = "support/route_table.rs"]
mod route_table;

use std::sync::Arc;

use anseo_api::{router, AppState};
use anseo_core::ProjectId;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use tower::ServiceExt;

const PROJECT_KEY: &str = "ogeo_OrgAdminSurfaceProjectKey0000000";

fn offline_router() -> axum::Router {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(250))
        .connect_lazy("postgres://anseo:anseo@127.0.0.1:1/__org_admin_unconfigured__")
        .expect("connect_lazy never IOs synchronously");
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    router(AppState {
        storage: Arc::new(anseo_storage::Storage::from_pool(pool)),
        project_id: ProjectId::new(),
        events,
        config: None,
        provider_registry: None,
        configured_project: Arc::new("default".to_string()),
        setup_install_state: Arc::new(tokio::sync::RwLock::new(std::collections::HashMap::new())),
        serve_info: None,
        loaded_plugins: Arc::new(Vec::new()),
        rate_limit: anseo_api::middleware::rate_limit::RateLimitStore::new(),
    })
}

#[tokio::test]
async fn unset_operator_key_gets_503() {
    std::env::remove_var("ANSEO_OPERATOR_API_KEY");
    let app = offline_router();
    let guarded: Vec<_> = route_table::load_route_table()
        .into_iter()
        .filter(|(m, p)| {
            (p == "/v1/orgs" || p.starts_with("/v1/orgs/") || p.starts_with("/v1/admin/"))
                && !(m == "POST" && p == "/v1/orgs/:org_id/billing/stripe-webhook")
        })
        .collect();
    assert!(guarded.len() >= 36, "found {}", guarded.len());
    let mut failures = Vec::new();
    for (m, p) in &guarded {
        for key in [None, Some(PROJECT_KEY)] {
            let mut b = Request::builder()
                .method(m.as_str())
                .uri(route_table::concrete_path(p));
            if let Some(k) = key {
                b = b.header("x-anseo-api-key", k);
            }
            let st = app
                .clone()
                .oneshot(b.body(Body::empty()).expect("request"))
                .await
                .expect("infallible")
                .status();
            if st != StatusCode::SERVICE_UNAVAILABLE {
                failures.push(format!("{m} {p} (key: {}): {st}", key.is_some()));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "not failing closed:\n{}",
        failures.join("\n")
    );
}
