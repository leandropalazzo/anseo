use std::sync::Arc;

use anseo_api::{router, AppState};
use anseo_core::ProjectId;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use tower::ServiceExt;

fn build_router() -> axum::Router {
    let lazy_pool = sqlx::PgPool::connect_lazy("postgres://anseo:anseo@127.0.0.1:1/__suite_test__")
        .expect("connect_lazy never IOs synchronously");
    let storage = Arc::new(anseo_storage::Storage::from_pool(lazy_pool));
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    anseo_core::forbid_keyring();
    let state = AppState::new(
        storage,
        ProjectId::new(),
        events,
        Arc::new("default".to_string()),
    );
    router(state)
}

#[tokio::test]
async fn suite_prompts_endpoint_requires_auth() {
    let app = build_router();
    let response = app
        .oneshot(
            Request::builder()
                .uri("/v1/suite/prompts")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}
