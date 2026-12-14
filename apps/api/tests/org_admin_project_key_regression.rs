//! A project API key cannot change or read organization administration state.
//!
//! Each request below is sent with a valid project API key of the default
//! organization against routes that act on an organization named in the path.
//! All of them must answer 403 and leave every org-administration table
//! exactly as it was (row contents and counts compared before and after).
//!
//! Live Postgres required:
//!
//! ```text
//! DATABASE_URL=postgres://anseo:anseo@localhost:5432/anseo_test \
//!   cargo test -p anseo-api --test org_admin_project_key_regression -- --ignored
//! ```

#[path = "support/org_admin.rs"]
mod org_admin;

use axum::http::StatusCode;
use uuid::Uuid;

use org_admin::{fixture, send, table_state, PROJECT_KEY};

#[sqlx::test(migrations = "../../crates/storage/migrations")]
#[ignore]
async fn project_key_cannot_revoke_portal_grants(pool: sqlx::PgPool) {
    let f = fixture(pool).await;
    let before = table_state(&f.pool).await;
    for org in [f.org_home, f.org_other] {
        let uri = format!(
            "/v1/orgs/{org}/brands/{}/portal-grants/{}",
            f.brand, f.operator
        );
        let (st, _) = send(&f.app, "DELETE", &uri, Some(PROJECT_KEY), None).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "DELETE {uri}");
    }
    assert_eq!(table_state(&f.pool).await, before);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
#[ignore]
async fn project_key_cannot_create_or_reassign_portal_grants(pool: sqlx::PgPool) {
    let f = fixture(pool).await;
    let before = table_state(&f.pool).await;
    let body = serde_json::json!({ "operator_id": f.operator });
    for (org, brand) in [
        (f.org_other, f.brand),
        (f.org_home, Uuid::new_v4()),
        (f.org_home, f.brand),
    ] {
        let uri = format!("/v1/orgs/{org}/brands/{brand}/portal-grants");
        let (st, _) = send(&f.app, "POST", &uri, Some(PROJECT_KEY), Some(body.clone())).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "POST {uri}");
    }
    assert_eq!(table_state(&f.pool).await, before);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
#[ignore]
async fn project_key_cannot_list_impersonation_grants(pool: sqlx::PgPool) {
    let f = fixture(pool).await;
    let before = table_state(&f.pool).await;
    let uri = format!("/v1/admin/orgs/{}/impersonate", f.org_other);
    let (st, body) = send(&f.app, "GET", &uri, Some(PROJECT_KEY), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "GET {uri}");
    assert!(
        !body.contains("scheduled support"),
        "body leaked grant data"
    );
    assert_eq!(table_state(&f.pool).await, before);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
#[ignore]
async fn project_key_cannot_list_dsar_requests(pool: sqlx::PgPool) {
    let f = fixture(pool).await;
    let before = table_state(&f.pool).await;
    let uri = format!("/v1/admin/orgs/{}/dsar", f.org_other);
    let (st, body) = send(&f.app, "GET", &uri, Some(PROJECT_KEY), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "GET {uri}");
    assert!(
        !body.contains("subject@example.com"),
        "body leaked request data"
    );
    assert_eq!(table_state(&f.pool).await, before);
}
