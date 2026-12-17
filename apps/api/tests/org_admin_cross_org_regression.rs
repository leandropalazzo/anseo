//! A project API key cannot read or change organization administration
//! state (Story 57.0 AC3).
//!
//! A caller holding only a valid project API key (its project lives in the
//! default organisation) sends requests that act on a second organisation, or
//! that name its own organisation for a row owned by the second one. Every
//! request must answer 403 and leave the org-administration tables exactly as
//! they were: the full contents of `brand_grants`, `impersonation_grants`,
//! `dsar_requests`, `org_offboarding`, `oidc_sso_connectors` and
//! `org_audit_events` are compared before and after.
//!
//! Live Postgres required:
//!
//! ```text
//! DATABASE_URL=postgres://anseo:anseo@localhost:5432/anseo_test \
//!   cargo test -p anseo-api --test org_admin_cross_org_regression -- --ignored
//! ```

#[path = "support/org_admin.rs"]
mod org_admin;

use axum::http::StatusCode;
use uuid::Uuid;

use org_admin::{fixture, send, table_state, PROJECT_KEY};

/// (a) Revoking a portal grant owned by the second organisation, naming the
/// caller's own organisation in the path and, separately, the owning one.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
#[ignore]
async fn portal_grant_delete_cross_org_403(pool: sqlx::PgPool) {
    let f = fixture(pool).await;
    let before = table_state(&f.pool).await;
    for org in [f.org_home, f.org_other] {
        let uri = format!(
            "/v1/orgs/{org}/brands/{}/portal-grants/{}",
            f.brand, f.operator
        );
        let (st, body) = send(&f.app, "DELETE", &uri, Some(PROJECT_KEY), None).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "DELETE {uri}: {body}");
    }
    assert_eq!(table_state(&f.pool).await, before, "tables changed");
}

/// (b) Creating a portal grant in an organisation the caller does not belong
/// to, or into the caller's own organisation.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
#[ignore]
async fn portal_grant_create_cross_org_403(pool: sqlx::PgPool) {
    let f = fixture(pool).await;
    let before = table_state(&f.pool).await;
    let body = serde_json::json!({ "operator_id": f.operator });
    for (org, brand) in [
        (f.org_other, f.brand),
        (f.org_home, Uuid::new_v4()),
        (f.org_home, f.brand),
    ] {
        let uri = format!("/v1/orgs/{org}/brands/{brand}/portal-grants");
        let (st, resp) = send(&f.app, "POST", &uri, Some(PROJECT_KEY), Some(body.clone())).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "POST {uri}: {resp}");
    }
    assert_eq!(table_state(&f.pool).await, before, "tables changed");
}

/// (c) Listing the second organisation's impersonation grants.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
#[ignore]
async fn impersonate_list_cross_org_403(pool: sqlx::PgPool) {
    let f = fixture(pool).await;
    let before = table_state(&f.pool).await;
    let uri = format!("/v1/admin/orgs/{}/impersonate", f.org_other);
    let (st, body) = send(&f.app, "GET", &uri, Some(PROJECT_KEY), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "GET {uri}: {body}");
    assert!(
        !body.contains("scheduled support"),
        "response must not carry grant data"
    );
    assert_eq!(table_state(&f.pool).await, before, "tables changed");
}

/// (d) Listing the second organisation's data-subject requests.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
#[ignore]
async fn dsar_list_cross_org_403(pool: sqlx::PgPool) {
    let f = fixture(pool).await;
    let before = table_state(&f.pool).await;
    let uri = format!("/v1/admin/orgs/{}/dsar", f.org_other);
    let (st, body) = send(&f.app, "GET", &uri, Some(PROJECT_KEY), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "GET {uri}: {body}");
    assert!(
        !body.contains("subject@example.com"),
        "response must not carry request data"
    );
    assert_eq!(table_state(&f.pool).await, before, "tables changed");
}
