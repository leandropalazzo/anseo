//! Story 66.2 — a verified access token whose identity Anseo does not know is
//! told apart from a token that fails verification. Both stay `401`, so the
//! dashboard can show "no workspace" for one and renew the session for the
//! other.

use std::sync::Arc;

use anseo_api::middleware::workos_auth::{AccessClaims, AccessTokenVerifier, TokenRejected};
use anseo_api::{router, AppState};
use anseo_core::ProjectId;
use anseo_storage::Storage;
use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use sqlx::PgPool;
use tower::ServiceExt;

/// Accepts `sub|org` and refuses everything else, standing in for signature
/// verification, which `workos_auth.rs` covers.
struct Verified;

#[async_trait::async_trait]
impl AccessTokenVerifier for Verified {
    async fn verify(&self, token: &str) -> Result<AccessClaims, TokenRejected> {
        let (sub, org) = token
            .split_once('|')
            .ok_or_else(|| TokenRejected("malformed".into()))?;
        Ok(AccessClaims {
            sub: sub.into(),
            org_id: Some(org.into()),
            role: Some("admin".into()),
        })
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn an_unmapped_identity_is_not_an_invalid_token(admin: PgPool) {
    sqlx::query(
        "INSERT INTO organizations (slug, name, workos_org_id) VALUES ('known-org', 'Known Organization', 'org_known')",
    )
    .execute(&admin)
    .await
    .unwrap();
    sqlx::query("INSERT INTO operators (login, workos_user_id) VALUES ('u', 'user_known')")
        .execute(&admin)
        .await
        .unwrap();
    let (events, _) = tokio::sync::broadcast::channel(8);
    let state = AppState::new(
        Arc::new(Storage::from_pool(admin)),
        ProjectId::new(),
        events,
        Arc::new("unused".to_string()),
    )
    .with_workos(Arc::new(Verified));
    let app = router(state);

    for (token, code) in [
        ("user_unknown|org_known", "identity_unmapped"),
        ("user_known|org_unknown", "identity_unmapped"),
        ("not-a-token", "auth_invalid"),
    ] {
        let request = Request::get("/v1/projects")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{token}");
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["error"], code, "{token}");
    }
}
