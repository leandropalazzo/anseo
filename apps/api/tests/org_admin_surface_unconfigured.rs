//! With no operator credential configured, the organization administration
//! routes and the operator credit and Stripe event routes fail closed with 503,
//! whatever key is presented. Kept in its own test binary because it needs
//! `ANSEO_OPERATOR_API_KEY` unset for the whole process.

#[path = "support/route_table.rs"]
mod route_table;

use std::sync::Arc;

use anseo_api::{router, AppState};
use anseo_core::ProjectId;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use tower::ServiceExt;

const PROJECT_KEY: &str = "anseo_OrgAdminSurfaceProjectKey0000000";

fn offline_router() -> axum::Router {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(250))
        .connect_lazy("postgres://anseo:anseo@127.0.0.1:1/__org_admin_unconfigured__")
        .expect("connect_lazy never IOs synchronously");
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    anseo_core::forbid_keyring();
    router(AppState::new(
        Arc::new(anseo_storage::Storage::from_pool(pool)),
        ProjectId::new(),
        events,
        Arc::new("default".to_string()),
    ))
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

/// Story 65.3: the 503 of these routes has no body, as their OpenAPI entries
/// say.
#[tokio::test]
async fn unset_operator_key_gets_an_empty_503_on_credit_and_stripe_event_routes() {
    std::env::remove_var("ANSEO_OPERATOR_API_KEY");
    let app = offline_router();
    let routes: Vec<_> = route_table::load_route_table()
        .into_iter()
        .filter(|(_, p)| {
            p.starts_with("/v1/operator/credits/") || p.starts_with("/v1/operator/stripe/")
        })
        .collect();
    assert_eq!(routes.len(), 6);
    for (method, path) in &routes {
        for key in [None, Some(PROJECT_KEY)] {
            let mut request = Request::builder()
                .method(method.as_str())
                .uri(route_table::concrete_path(path));
            if let Some(key) = key {
                request = request.header("x-anseo-api-key", key);
            }
            let response = app
                .clone()
                .oneshot(request.body(Body::empty()).expect("request"))
                .await
                .expect("infallible");
            assert_eq!(
                response.status(),
                StatusCode::SERVICE_UNAVAILABLE,
                "{method} {path}"
            );
            let body = axum::body::to_bytes(response.into_body(), 1024)
                .await
                .expect("body");
            assert!(body.is_empty(), "{method} {path}: {body:?}");
        }
    }
}
