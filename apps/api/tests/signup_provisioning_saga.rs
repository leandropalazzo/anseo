//! Story 57.18 — HTTP regression test: POST /v1/auth/signup and
//! POST /v1/auth/verify-email under a NOSUPERUSER NOBYPASSRLS role.
//!
//! All three tests use a pool whose every connection does SET ROLE to a role
//! that is neither a superuser nor BYPASSRLS, so they prove the signup flow
//! works under row-level security without privilege escalation.
//!
//! These are live-Postgres tests:
//!
//! ```text
//! DATABASE_URL=postgres://anseo:anseo@localhost:5432/postgres \
//!   ANSEO_DISABLE_KEYRING=1 \
//!   cargo test -p anseo-api --test signup_provisioning_saga
//! ```

use std::sync::Arc;

use anseo_api::{router, AppState};
use anseo_core::ProjectId;
use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use sha2::{Digest, Sha256};
use sqlx::postgres::PgPoolOptions;
use sqlx::{Executor, PgPool};
use tower::ServiceExt;
use uuid::Uuid;

const APP_ROLE: &str = "rls_signup_app";

/// Build an AppState backed by a pool whose connections run as APP_ROLE
/// (NOSUPERUSER NOBYPASSRLS). The superuser `pool` is used only to create
/// the role and grant it privileges.
async fn app_state(pool: &PgPool) -> AppState {
    pool.execute(
        format!(
            "DO $$ BEGIN \
                CREATE ROLE {APP_ROLE} NOLOGIN NOSUPERUSER NOBYPASSRLS; \
             EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; \
             END $$"
        )
        .as_str(),
    )
    .await
    .expect("create app role");

    pool.execute(
        format!(
            "GRANT USAGE ON SCHEMA public TO {APP_ROLE}; \
             GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {APP_ROLE}; \
             GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO {APP_ROLE}; \
             GRANT ALL ON ALL SEQUENCES IN SCHEMA public TO {APP_ROLE}"
        )
        .as_str(),
    )
    .await
    .expect("grant app role privileges");

    // Also need USAGE on custom types (enums).
    pool.execute(
        format!(
            "GRANT USAGE ON TYPE saga_step TO {APP_ROLE}; \
                 GRANT USAGE ON TYPE org_state TO {APP_ROLE}; \
                 GRANT USAGE ON TYPE notification_kind TO {APP_ROLE}"
        )
        .as_str(),
    )
    .await
    .ok(); // Best-effort: not all Postgres versions require explicit enum grants.

    let role_pool = PgPoolOptions::new()
        .max_connections(4)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                conn.execute(format!("SET ROLE {APP_ROLE}").as_str())
                    .await?;
                Ok(())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await
        .expect("connect role pool");

    // Verify the role is non-privileged.
    let (user, superuser, bypass): (String, bool, bool) = sqlx::query_as(
        "SELECT current_user::text, rolsuper, rolbypassrls \
         FROM pg_roles WHERE rolname = current_user",
    )
    .fetch_one(&role_pool)
    .await
    .expect("check role attributes");
    assert_eq!(user, APP_ROLE);
    assert!(!superuser, "signup tests must not run as a superuser");
    assert!(!bypass, "signup tests must not run with BYPASSRLS");

    let (events, _rx) = anseo_scheduler::worker::event_channel();
    anseo_core::forbid_keyring();
    AppState::new(
        Arc::new(anseo_storage::Storage::from_pool(role_pool)),
        ProjectId::new(),
        events,
        Arc::new("signup-saga-test".to_string()),
    )
}

async fn send(
    app: &axum::Router,
    method: &str,
    uri: &str,
    json: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(json.to_string()))
        .expect("request");
    let resp = app.clone().oneshot(req).await.expect("infallible");
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1 << 20).await.expect("body");
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, body)
}

// ---------------------------------------------------------------------------
// AC1 — POST /v1/auth/signup returns 201 and creates a saga at owner_set
// ---------------------------------------------------------------------------

/// Signing up with a valid email, org_name and password returns 201 with a
/// saga_id, org_id and message; the saga row is at step owner_set.
///
/// This test is run BEFORE and AFTER the Story 57.18 fix:
///   Before fix (branch point): returns 500 due to the deferrable-constraint
///   ON CONFLICT error — that failing output is saved as the red baseline.
///   After fix: returns 201 — saved as the green output.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn signup_returns_201_and_creates_saga(pool: PgPool) {
    let state = app_state(&pool).await;
    let app = router(state);

    let (status, body) = send(
        &app,
        "POST",
        "/v1/auth/signup",
        serde_json::json!({
            "email": format!("signup-saga-{}@example.test", Uuid::new_v4().simple()),
            "org_name": "Saga Test Org",
            "password": "hunter2hunter2",
        }),
    )
    .await;

    assert_eq!(status, StatusCode::CREATED, "signup body: {body}");

    let saga_id: Uuid = body["saga_id"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .expect("saga_id in response");
    let org_id: Uuid = body["org_id"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .expect("org_id in response");
    assert!(body["message"].as_str().is_some(), "message in response");
    assert!(!org_id.is_nil(), "org_id must not be nil");
    assert!(!saga_id.is_nil(), "saga_id must not be nil");

    // Verify the saga row reached the owner_set step (superuser can read it
    // directly because superusers bypass RLS).
    let step: String =
        sqlx::query_scalar("SELECT step::text FROM org_provisioning_sagas WHERE id = $1")
            .bind(saga_id)
            .fetch_one(&pool)
            .await
            .expect("saga row in DB");
    assert_eq!(step, "owner_set", "saga must be at owner_set after signup");
}

// ---------------------------------------------------------------------------
// AC3 — verify-email completes the saga and org reaches trial
// ---------------------------------------------------------------------------

/// POST /v1/auth/verify-email with a valid saga_id + token returns 200 and
/// transitions the org state to trial.
///
/// The saga comes from a real POST /v1/auth/signup. The request runs through
/// a pool whose connections are NOSUPERUSER NOBYPASSRLS (proving AC3 without
/// BYPASSRLS, without USING(true), without SECURITY DEFINER).
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn verify_email_completes_saga(pool: PgPool) {
    let state = app_state(&pool).await;
    let app = router(state);

    // AC3 "Given a signup from AC1": create the saga through the public endpoint.
    let (status, body) = send(
        &app,
        "POST",
        "/v1/auth/signup",
        serde_json::json!({
            "email": format!("verify-saga-{}@example.test", Uuid::new_v4().simple()),
            "org_name": "Verify Email Test Org",
            "password": "hunter2hunter2",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "signup body: {body}");
    let saga_id: Uuid = body["saga_id"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .expect("saga_id");
    let org_id: Uuid = body["org_id"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .expect("org_id");

    // The raw token is only delivered by (mock) email, so install a known token
    // hash on the signup-created saga (superuser write, setup only).
    let raw_token = "verify-email-test-token-57-18-abc";
    let token_hash = hex::encode(Sha256::digest(raw_token.as_bytes()));
    sqlx::query("UPDATE org_provisioning_sagas SET verify_token_hash = $2 WHERE id = $1")
        .bind(saga_id)
        .bind(&token_hash)
        .execute(&pool)
        .await
        .expect("install known token hash");

    let (status, body) = send(
        &app,
        "POST",
        "/v1/auth/verify-email",
        serde_json::json!({ "saga_id": saga_id, "token": raw_token }),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "verify-email body: {body}");
    let resp_org_id: Uuid = body["org_id"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .expect("org_id in verify response");
    assert_eq!(resp_org_id, org_id);
    assert!(body["message"].as_str().is_some());

    let org_state: String =
        sqlx::query_scalar("SELECT state::text FROM organizations WHERE id = $1")
            .bind(org_id)
            .fetch_one(&pool)
            .await
            .expect("org state");
    assert_eq!(org_state, "trial", "org state must be trial after verify");

    let step: String =
        sqlx::query_scalar("SELECT step::text FROM org_provisioning_sagas WHERE id = $1")
            .bind(saga_id)
            .fetch_one(&pool)
            .await
            .expect("saga step");
    assert_eq!(step, "complete", "saga must be complete after verify");

    // Replaying the same verification link is not a fresh verification: the
    // saga is no longer at owner_set, so complete() reports not-ready (422).
    let (status, _) = send(
        &app,
        "POST",
        "/v1/auth/verify-email",
        serde_json::json!({ "saga_id": saga_id, "token": raw_token }),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "replay must not succeed"
    );
}

/// POST /v1/auth/verify-email with an invalid token returns 422
/// invalid_or_expired_token.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn verify_email_rejects_bad_token(pool: PgPool) {
    let real_token = "real-token-57-18-xyz";
    let token_hash = hex::encode(Sha256::digest(real_token.as_bytes()));
    let expires_at = chrono::Utc::now() + chrono::Duration::hours(24);

    let org_id: Uuid = sqlx::query_scalar(
        "INSERT INTO organizations (slug, name) \
         VALUES ($1, 'Bad Token Test Org') RETURNING id",
    )
    .bind(format!("bad-token-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await
    .expect("seed org");

    let operator_id: Uuid =
        sqlx::query_scalar("INSERT INTO operators (login) VALUES ($1) RETURNING id")
            .bind(format!(
                "bad-token-{}@example.test",
                Uuid::new_v4().simple()
            ))
            .fetch_one(&pool)
            .await
            .expect("seed operator");

    let saga_id: Uuid = sqlx::query_scalar(
        "INSERT INTO org_provisioning_sagas \
         (operator_id, org_id, step, verify_token_hash, verify_expires_at) \
         VALUES ($1, $2, 'owner_set', $3, $4) RETURNING id",
    )
    .bind(operator_id)
    .bind(org_id)
    .bind(&token_hash)
    .bind(expires_at)
    .fetch_one(&pool)
    .await
    .expect("seed saga");

    let state = app_state(&pool).await;
    let app = router(state);

    // Wrong token.
    let (status, body) = send(
        &app,
        "POST",
        "/v1/auth/verify-email",
        serde_json::json!({
            "saga_id": saga_id,
            "token": "this-is-the-wrong-token",
        }),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "wrong token body: {body}"
    );
    assert_eq!(
        body["error"].as_str(),
        Some("invalid_or_expired_token"),
        "error code mismatch: {body}"
    );

    // Correct saga_id but completely unknown saga.
    let (status, body) = send(
        &app,
        "POST",
        "/v1/auth/verify-email",
        serde_json::json!({
            "saga_id": Uuid::new_v4(),
            "token": real_token,
        }),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "unknown saga body: {body}"
    );
    assert_eq!(body["error"].as_str(), Some("invalid_or_expired_token"));

    // Expired token: correct token, but verify_expires_at in the past.
    sqlx::query(
        "UPDATE org_provisioning_sagas SET verify_expires_at = now() - interval '1 hour' WHERE id = $1",
    )
    .bind(saga_id)
    .execute(&pool)
    .await
    .expect("expire token");
    let (status, body) = send(
        &app,
        "POST",
        "/v1/auth/verify-email",
        serde_json::json!({
            "saga_id": saga_id,
            "token": real_token,
        }),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "expired token body: {body}"
    );
    assert_eq!(body["error"].as_str(), Some("invalid_or_expired_token"));
    let step: String =
        sqlx::query_scalar("SELECT step::text FROM org_provisioning_sagas WHERE id = $1")
            .bind(saga_id)
            .fetch_one(&pool)
            .await
            .expect("saga step");
    assert_eq!(
        step, "owner_set",
        "failed verification must not advance the saga"
    );
}
