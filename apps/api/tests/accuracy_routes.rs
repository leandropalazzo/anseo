//! Story 34.2 / 34.4 — mounting and behaviour of the brand-accuracy routes.
//!
//! Regression guard for the PR #124 rewrite of `routes/claims.rs`, which (a)
//! deleted `GET /v1/brands/:brand_id/accuracy` and (b) registered the 402
//! evaluate gate with an absolute `/v1/...` path inside a router that is
//! already nested under `/v1`, so it was only reachable at the doubled path
//! `/v1/v1/brands/:brand_id/accuracy/evaluate`.
//!
//! The offline tests run against the real `anseo_api::router` over a lazy pool
//! (no IO). The live-DB tests are `#[ignore]`d:
//!
//! ```text
//! DATABASE_URL=postgres://anseo:anseo@localhost:5432/anseo_test \
//!   cargo test -p anseo-api --test accuracy_routes -- --ignored
//! ```

#[path = "accuracy_support/mod.rs"]
mod support;

use anseo_api::routes::claims;
use axum::http::{Method, StatusCode};
use support::{key_header, send, tenant_headers, uuid_of, BRAND};

fn list_path(brand: &str) -> String {
    format!("/v1/brands/{brand}/accuracy")
}

fn evaluate_path(brand: &str) -> String {
    format!("/v1/brands/{brand}/accuracy/evaluate")
}

// ── Offline: the real router ────────────────────────────────────────────────

/// Route existence at the exact path: an unauthenticated call reaches the auth
/// gate (401). A missing route would be a 404 (the pre-fix list behaviour).
#[tokio::test]
async fn list_route_is_mounted_at_v1_and_auth_gated() {
    let app = support::offline_router();
    let (status, _) = send(&app, Method::GET, &list_path(BRAND), &[]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "GET {}", list_path(BRAND));
}

#[tokio::test]
async fn evaluate_route_is_mounted_at_v1_and_auth_gated() {
    let app = support::offline_router();
    let (status, _) = send(&app, Method::POST, &evaluate_path(BRAND), &[]).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "POST {}",
        evaluate_path(BRAND)
    );
}

/// The doubled `/v1/v1/...` mount must not exist. Pre-fix, the evaluate gate
/// answered here (401 behind the auth gate) and nowhere else.
#[tokio::test]
async fn accuracy_routes_are_not_double_mounted_under_v1_v1() {
    let app = support::offline_router();
    for (method, path) in [
        (Method::POST, format!("/v1{}", evaluate_path(BRAND))),
        (Method::GET, format!("/v1{}", evaluate_path(BRAND))),
        (Method::GET, format!("/v1{}", list_path(BRAND))),
    ] {
        let (status, _) = send(&app, method.clone(), &path, &[]).await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "{method} {path} must not be routed"
        );
    }
}

/// The operator-key variant exists and is gated: 503 when the operator key is
/// unconfigured, 401 when it is configured but absent from the request. Either
/// way it is routed (never 404) and never served anonymously.
#[tokio::test]
async fn operator_list_route_is_mounted_and_gated() {
    let app = support::offline_router();
    let path = format!("/v1/operator/brands/{BRAND}/accuracy");
    let (status, _) = send(&app, Method::GET, &path, &[]).await;
    assert!(
        matches!(
            status,
            StatusCode::UNAUTHORIZED | StatusCode::SERVICE_UNAVAILABLE
        ),
        "GET {path} -> {status}"
    );
}

// ── Offline: the handler behind the gate ────────────────────────────────────

/// The 402 body and the HTTP method contract, exercised on the module router
/// nested exactly the way `lib.rs` nests it (`/v1`), bypassing the auth gate
/// (which needs a database).
#[tokio::test]
async fn evaluate_gate_answers_402_upgrade_required_at_the_exact_path() {
    let app = axum::Router::new()
        .nest("/v1", claims::v1_router())
        .with_state(support::offline_state());

    let (status, body) = send(&app, Method::POST, &evaluate_path(BRAND), &[]).await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED);
    assert_eq!(body["error"], "upgrade_required");
    assert_eq!(body["feature"], "hallucination_evaluation");
    assert!(
        body["message"].as_str().is_some_and(|m| !m.is_empty()),
        "402 body carries a human-readable message: {body}"
    );

    // Evaluation is an action, not a read: GET is not the contract (405).
    let (status, _) = send(&app, Method::GET, &evaluate_path(BRAND), &[]).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);

    // The doubled path is genuinely absent.
    let (status, _) = send(
        &app,
        Method::POST,
        &format!("/v1{}", evaluate_path(BRAND)),
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A non-UUID brand id is rejected by the extractor, not answered with 402.
    let (status, _) = send(&app, Method::POST, &evaluate_path("not-a-uuid"), &[]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

// ── Live DB ─────────────────────────────────────────────────────────────────

#[tokio::test]
#[ignore = "requires DATABASE_URL"]
async fn live_list_returns_own_verdicts_newest_first() {
    let s = support::seed_live().await;
    let uri = list_path(&uuid_of(s.project_a).to_string());
    let name = s.name_a.clone();
    let (status, body) = send(&s.app, Method::GET, &uri, &tenant_headers(&s.key_a, &name)).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let items = body["items"].as_array().expect("items is an array");
    assert_eq!(items.len(), 2, "project A has exactly two verdicts: {body}");
    // Newest first.
    assert_eq!(items[0]["status"], "inaccurate");
    assert_eq!(items[0]["matched_fact"], "founded_year=2019");
    assert_eq!(items[0]["provider"], "openai");
    assert_eq!(items[0]["severity"], "high");
    assert_eq!(items[1]["status"], "unverifiable");
    assert!(items[1]["matched_fact"].is_null());
    assert!(items[1]["provider"].is_null());
    // Project B's row never leaks.
    assert!(items.iter().all(|i| i["entity"] != "Globex"), "{body}");
}

#[tokio::test]
#[ignore = "requires DATABASE_URL"]
async fn live_list_is_empty_not_an_error_when_nothing_was_evaluated() {
    let s = support::seed_live().await;
    let uri = list_path(&uuid_of(s.project_c).to_string());
    let name = s.name_c.clone();
    let (status, body) = send(&s.app, Method::GET, &uri, &tenant_headers(&s.key_c, &name)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, serde_json::json!({ "items": [] }));
}

#[tokio::test]
#[ignore = "requires DATABASE_URL"]
async fn live_list_rejects_a_key_scoped_to_another_brand() {
    let s = support::seed_live().await;
    // Key A asks for project B's verdicts.
    let uri = list_path(&uuid_of(s.project_b).to_string());
    let name = s.name_a.clone();
    let (status, body) = send(&s.app, Method::GET, &uri, &tenant_headers(&s.key_a, &name)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(
        body.get("items").is_none(),
        "no verdict data in a 403: {body}"
    );
}

#[tokio::test]
#[ignore = "requires DATABASE_URL"]
async fn live_evaluate_gate_is_402_through_the_real_stack_and_absent_when_doubled() {
    let s = support::seed_live().await;
    let brand = uuid_of(s.project_a).to_string();
    let name = s.name_a.clone();
    let headers = tenant_headers(&s.key_a, &name);

    let (status, body) = send(&s.app, Method::POST, &evaluate_path(&brand), &headers).await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
    assert_eq!(body["error"], "upgrade_required");

    let (status, _) = send(
        &s.app,
        Method::POST,
        &format!("/v1{}", evaluate_path(&brand)),
        &headers,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
#[ignore = "requires DATABASE_URL"]
async fn live_operator_list_requires_the_operator_key() {
    let s = support::seed_live().await;
    let operator_key = format!("op-{}", uuid::Uuid::new_v4().simple());
    std::env::set_var("ANSEO_OPERATOR_API_KEY", &operator_key);

    let uri = format!("/v1/operator/brands/{}/accuracy", uuid_of(s.project_a));

    // Operator credential: any brand, no project scoping.
    let (status, body) = send(&s.app, Method::GET, &uri, &key_header(&operator_key)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["items"].as_array().map(Vec::len), Some(2), "{body}");

    // A tenant key is not the operator credential.
    let (status, _) = send(&s.app, Method::GET, &uri, &key_header(&s.key_a)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // No credential at all.
    let (status, _) = send(&s.app, Method::GET, &uri, &[]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Unknown brand: 404, not an empty list (the org scope cannot be resolved).
    let unknown = format!("/v1/operator/brands/{}/accuracy", uuid::Uuid::new_v4());
    let (status, body) = send(&s.app, Method::GET, &unknown, &key_header(&operator_key)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "brand_not_found");

    std::env::remove_var("ANSEO_OPERATOR_API_KEY");
}
