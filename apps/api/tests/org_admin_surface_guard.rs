//! Organization administration routes are restricted to the operator
//! credential.
//!
//! Every route mounted under `/v1/orgs/**` or `/v1/admin/**` must sit behind
//! `require_operator_key`: no key is 401, any other key (including a valid
//! project API key) is 403, and the operator key reaches the handler. The only
//! exception is the provider-signed billing webhook
//! ([`org_admin::PUBLIC_EXCEPTIONS`]), which authenticates by signature and
//! must stay reachable without a key.
//!
//! The route set is the committed table `tests/fixtures/route_table.txt`,
//! proven against both the router and the source tree (see
//! `tests/support/route_table.rs`), so an org route mounted anywhere else, or
//! a new one left off the table, fails this test. The unset-credential case
//! (503) lives in `org_admin_surface_unconfigured.rs` because it needs the
//! environment variable unset for the whole test process.
//!
//! The `#[ignore]`d test needs a live Postgres:
//!
//! ```text
//! DATABASE_URL=postgres://anseo:anseo@localhost:5432/anseo_test \
//!   cargo test -p anseo-api --test org_admin_surface_guard -- --include-ignored
//! ```

#[path = "support/org_admin.rs"]
mod org_admin;
#[path = "support/route_table.rs"]
mod route_table;

use std::collections::BTreeSet;

use axum::http::StatusCode;
use axum::Router;
use uuid::Uuid;

use org_admin::{
    configure_operator_key, fixture, is_org_admin_path, is_public_exception, offline_router, send,
    OPERATOR_KEY, PROJECT_KEY, PUBLIC_EXCEPTIONS,
};

/// Outcome of the three credential probes on one route.
struct Probe {
    route: String,
    no_key: StatusCode,
    project_key: StatusCode,
    operator_key: StatusCode,
    /// The gate answers with a bare status; a handler that itself needs an
    /// operator identity answers 401 with a JSON body, which still proves the
    /// request got past the gate.
    operator_rejected_by_gate: bool,
    no_key_bare: bool,
    project_key_bare: bool,
}

impl Probe {
    fn missing_key_is_401(&self) -> bool {
        self.no_key == StatusCode::UNAUTHORIZED && self.no_key_bare
    }
    fn project_key_is_403(&self) -> bool {
        self.project_key == StatusCode::FORBIDDEN && self.project_key_bare
    }
    fn operator_key_reaches_handler(&self) -> bool {
        !self.operator_rejected_by_gate
            && self.operator_key != StatusCode::METHOD_NOT_ALLOWED
            && self.operator_key != route_table::UNMATCHED
            && self.operator_key != StatusCode::SERVICE_UNAVAILABLE
    }
    fn guarded(&self) -> bool {
        self.missing_key_is_401()
            && self.project_key_is_403()
            && self.operator_key_reaches_handler()
    }
    fn describe(&self) -> String {
        format!(
            "{}: no key {}, project key {}, operator key {}",
            self.route, self.no_key, self.project_key, self.operator_key
        )
    }
}

async fn probe_route(app: &Router, method: &str, path: &str) -> Probe {
    let uri = route_table::concrete_path(path);
    let (no_key, b0) = send(app, method, &uri, None, None).await;
    let (project_key, b1) = send(app, method, &uri, Some(PROJECT_KEY), None).await;
    let (operator_key, b2) = send(app, method, &uri, Some(OPERATOR_KEY), None).await;
    Probe {
        route: format!("{method} {path}"),
        no_key,
        project_key,
        operator_key,
        operator_rejected_by_gate: (operator_key == StatusCode::UNAUTHORIZED
            || operator_key == StatusCode::FORBIDDEN)
            && b2.is_empty(),
        no_key_bare: b0.is_empty(),
        project_key_bare: b1.is_empty(),
    }
}

/// Every org-administration (METHOD, path) in a route set, minus the
/// documented public exceptions.
fn org_admin_routes(routes: &BTreeSet<(String, String)>) -> Vec<(String, String)> {
    routes
        .iter()
        .filter(|(m, p)| is_org_admin_path(p) && !is_public_exception(m, p))
        .cloned()
        .collect()
}

async fn probe_all(app: &Router, routes: &[(String, String)]) -> Vec<Probe> {
    let mut out = Vec::new();
    for (m, p) in routes {
        out.push(probe_route(app, m, p).await);
    }
    out
}

/// The committed table equals what the router serves and what the source
/// registers. Regenerate with `ANSEO_UPDATE_ROUTE_TABLE=1`.
#[tokio::test]
async fn route_table_matches_router_and_source() {
    configure_operator_key();
    let app = route_table::probe_router(offline_router());

    let mut served = BTreeSet::new();
    for r in route_table::scan_source_routes() {
        let mut mounted = false;
        for cand in route_table::mounted_candidates(&r.path) {
            if route_table::is_routed(route_table::probe(&app, &r.method, &cand).await) {
                served.insert((r.method.clone(), cand));
                mounted = true;
            }
        }
        assert!(mounted, "registered but not mounted: {r:?}");
    }

    if std::env::var("ANSEO_UPDATE_ROUTE_TABLE").as_deref() == Ok("1") {
        std::fs::write(
            route_table::fixture_path(),
            route_table::render_route_table(&served),
        )
        .expect("write route table");
    }

    let committed = route_table::load_route_table();
    let missing: Vec<_> = served.difference(&committed).collect();
    let extra: Vec<_> = committed.difference(&served).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "route table drift (regenerate with ANSEO_UPDATE_ROUTE_TABLE=1 and review):\n\
         served but not listed: {missing:?}\nlisted but not served: {extra:?}"
    );
    for (m, p) in &committed {
        let st = route_table::probe(&app, m, p).await;
        assert!(route_table::is_routed(st), "{m} {p} is not routed ({st})");
    }
}

#[tokio::test]
async fn env_gated_test_seed_route_is_not_mounted_by_default() {
    std::env::remove_var("ANSEO_TEST_MODE");
    let app = route_table::probe_router(offline_router());
    let st = route_table::probe(&app, "POST", "/test/seed").await;
    assert_eq!(st, route_table::UNMATCHED);
}

#[tokio::test]
async fn missing_key_gets_401() {
    configure_operator_key();
    let app = route_table::probe_router(offline_router());
    let routes = org_admin_routes(&route_table::load_route_table());
    let bad: Vec<_> = probe_all(&app, &routes)
        .await
        .into_iter()
        .filter(|p| !p.missing_key_is_401())
        .map(|p| p.describe())
        .collect();
    assert!(
        bad.is_empty(),
        "expected 401 without a key:\n{}",
        bad.join("\n")
    );
}

#[tokio::test]
async fn project_key_gets_403_on_every_guarded_family() {
    configure_operator_key();
    let app = route_table::probe_router(offline_router());
    let routes = org_admin_routes(&route_table::load_route_table());
    let bad: Vec<_> = probe_all(&app, &routes)
        .await
        .into_iter()
        .filter(|p| !p.project_key_is_403())
        .map(|p| p.describe())
        .collect();
    assert!(
        bad.is_empty(),
        "expected 403 with a project key:\n{}",
        bad.join("\n")
    );
}

/// Every org-administration route in the table (which the source scan keeps
/// complete) is behind the operator credential, and the families named by the
/// change are all present.
#[tokio::test]
async fn route_list_families_all_guarded() {
    configure_operator_key();
    let app = route_table::probe_router(offline_router());
    let routes = org_admin_routes(&route_table::load_route_table());
    for family in [
        "/v1/orgs/:org_id/brands/:brand_id/portal-grants",
        "/v1/orgs/:org_id/portal-scope",
        "/v1/admin/orgs/:org_id/impersonate",
        "/v1/admin/orgs/:org_id/dsar",
        "/v1/admin/orgs/:org_id/offboard",
        "/v1/orgs/:org_id/sso",
        "/v1/orgs/:org_id/notifications",
        "/v1/orgs/:org_id/import/bundle",
        "/v1/orgs/:org_id/billing",
        "/v1/orgs/:org_id/cost",
        "/v1/orgs/:org_id/branding",
        "/v1/orgs",
    ] {
        assert!(
            routes.iter().any(|(_, p)| p == family),
            "family {family} missing from the guarded set"
        );
    }
    let bad: Vec<_> = probe_all(&app, &routes)
        .await
        .into_iter()
        .filter(|p| !p.guarded())
        .map(|p| p.describe())
        .collect();
    assert!(
        bad.is_empty(),
        "org administration routes not behind the operator credential:\n{}",
        bad.join("\n")
    );
}

/// Negative fixture: the same check run on a router where one family is
/// mounted behind the project-key gate only must report every route of it.
#[tokio::test]
async fn unguarded_family_fixture_fails() {
    configure_operator_key();
    let state = org_admin::offline_state();
    let unguarded = Router::new()
        .nest(
            "/v1",
            anseo_api::routes::notifications::v1_router().route_layer(
                axum::middleware::from_fn_with_state(
                    state.clone(),
                    anseo_api::middleware::auth::require_api_key,
                ),
            ),
        )
        .with_state(state);
    let app = route_table::probe_router(unguarded);
    let routes: Vec<(String, String)> = route_table::load_route_table()
        .into_iter()
        .filter(|(_, p)| p.starts_with("/v1/orgs/:org_id/notifications"))
        .collect();
    assert_eq!(routes.len(), 2, "notification family in the table");
    let probes = probe_all(&app, &routes).await;
    assert!(
        probes.iter().all(|p| !p.guarded()),
        "the guard check must flag an unguarded family: {:?}",
        probes.iter().map(Probe::describe).collect::<Vec<_>>()
    );
}

/// The listed exceptions stay reachable without any key and still reject an
/// unsigned request (400 or 503, never 401/403/404).
#[tokio::test]
async fn stripe_webhook_stays_public() {
    configure_operator_key();
    assert_eq!(
        PUBLIC_EXCEPTIONS
            .iter()
            .map(|(m, p, _)| format!("{m} {p}"))
            .collect::<Vec<_>>(),
        vec![
            "POST /v1/orgs/:org_id/billing/stripe-webhook".to_string(),
            "POST /v1/webhooks/stripe".to_string(),
        ],
        "the public exception list is reviewed; extend it deliberately"
    );
    let table = route_table::load_route_table();
    for (m, p, _) in PUBLIC_EXCEPTIONS {
        assert!(
            table.contains(&(m.to_string(), p.to_string())),
            "{m} {p}: public exception missing from the route table"
        );
    }
    let app = offline_router();
    for (m, p, _) in PUBLIC_EXCEPTIONS {
        let uri = route_table::concrete_path(p);
        let (st, _) = send(&app, m, &uri, None, Some(serde_json::json!({}))).await;
        assert!(
            st == StatusCode::BAD_REQUEST || st == StatusCode::SERVICE_UNAVAILABLE,
            "{m} {p}: expected 400/503 for an unsigned request, got {st}"
        );
    }
}

// ---------------------------------------------------------------------------
// Live DB: the operator key keeps working, one test per route family
// ---------------------------------------------------------------------------

/// One test per route family with the operator key. Families moved behind the
/// operator credential answer with exactly the handler outcome they had before
/// the change; families that were already operator-only are unchanged
/// controls.
mod operator_key_keeps_access_per_family {
    use super::*;

    const OP: Option<&str> = Some(OPERATOR_KEY);

    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    #[ignore]
    async fn impersonation(pool: sqlx::PgPool) {
        let f = fixture(pool).await;
        let uri = format!("/v1/admin/orgs/{}/impersonate", f.org_other);
        let (st, body) = send(&f.app, "GET", &uri, OP, None).await;
        assert_eq!(st, StatusCode::OK, "impersonate list: {body}");
        assert!(body.contains("scheduled support"));
    }

    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    #[ignore]
    async fn portal_grants(pool: sqlx::PgPool) {
        let f = fixture(pool).await;
        let org = f.org_other;
        // A portal grant names a brand (project) of the org in the path, so
        // seed one there first.
        let new_brand = Uuid::new_v4();
        sqlx::query("INSERT INTO projects (id, name, org_id) VALUES ($1, $2, $3)")
            .bind(new_brand)
            .bind("portal-grant-brand")
            .bind(org)
            .execute(&f.pool)
            .await
            .expect("seed brand in org");
        let (st, body) = send(
            &f.app,
            "POST",
            &format!("/v1/orgs/{org}/brands/{new_brand}/portal-grants"),
            OP,
            Some(serde_json::json!({ "operator_id": f.operator })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "portal grant: {body}");
        let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT project_id, org_id FROM brand_grants WHERE operator_id = $1 AND is_portal",
        )
        .bind(f.operator)
        .fetch_all(&f.pool)
        .await
        .expect("grants");
        assert_eq!(rows, vec![(new_brand, org)]);
        let (st, body) = send(
            &f.app,
            "DELETE",
            &format!(
                "/v1/orgs/{org}/brands/{new_brand}/portal-grants/{}",
                f.operator
            ),
            OP,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::NO_CONTENT, "portal revoke: {body}");
        // The portal-scope self-check still needs an operator identity, which
        // the operator credential does not carry: the handler answers 401
        // with its own JSON body (the gate itself answers with an empty body).
        let (st, body) = send(
            &f.app,
            "GET",
            &format!("/v1/orgs/{org}/portal-scope"),
            OP,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
        assert!(body.contains("operator identity required"), "{body}");
    }

    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    #[ignore]
    async fn dsar(pool: sqlx::PgPool) {
        let f = fixture(pool).await;
        let uri = format!("/v1/admin/orgs/{}/dsar", f.org_other);
        let (st, body) = send(&f.app, "GET", &uri, OP, None).await;
        assert_eq!(st, StatusCode::OK, "dsar list: {body}");
        assert!(body.contains("subject@example.com"));
    }

    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    #[ignore]
    async fn offboarding(pool: sqlx::PgPool) {
        let f = fixture(pool).await;
        let uri = format!("/v1/admin/orgs/{}/offboard", f.org_other);
        let (st, body) = send(&f.app, "GET", &uri, OP, None).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "offboard read: {body}");
        assert!(body.contains("no offboarding record"), "{body}");
    }

    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    #[ignore]
    async fn sso_connectors(pool: sqlx::PgPool) {
        let f = fixture(pool).await;
        let uri = format!("/v1/orgs/{}/sso", f.org_other);
        let (st, body) = send(&f.app, "GET", &uri, OP, None).await;
        assert_eq!(st, StatusCode::OK, "sso list: {body}");
        assert_eq!(body, r#"{"connectors":[]}"#);
    }

    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    #[ignore]
    async fn notifications(pool: sqlx::PgPool) {
        let f = fixture(pool).await;
        let uri = format!("/v1/orgs/{}/notifications", f.org_other);
        let (st, body) = send(&f.app, "GET", &uri, OP, None).await;
        assert_eq!(st, StatusCode::OK, "notifications list: {body}");
        assert_eq!(body, r#"{"notifications":[],"unread_count":0}"#);
    }

    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    #[ignore]
    async fn bundle_import(pool: sqlx::PgPool) {
        let f = fixture(pool).await;
        let uri = format!("/v1/orgs/{}/import/bundle", f.org_other);
        let (st, body) = send(&f.app, "POST", &uri, OP, None).await;
        // An empty upload reaches the handler, which rejects it.
        assert_eq!(
            st,
            StatusCode::UNPROCESSABLE_ENTITY,
            "bundle import: {body}"
        );
    }

    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    #[ignore]
    async fn orgs(pool: sqlx::PgPool) {
        let f = fixture(pool).await;
        let (st, body) = send(
            &f.app,
            "GET",
            &format!("/v1/orgs/{}", f.org_other),
            OP,
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "org read: {body}");
        let (st, body) = send(&f.app, "GET", "/v1/orgs", OP, None).await;
        assert_eq!(st, StatusCode::OK, "org list: {body}");
    }

    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    #[ignore]
    async fn billing_unchanged(pool: sqlx::PgPool) {
        let f = fixture(pool).await;
        let uri = format!("/v1/orgs/{}/billing/usage", f.org_other);
        let (st, body) = send(&f.app, "GET", &uri, OP, None).await;
        assert_eq!(st, StatusCode::OK, "billing usage: {body}");
    }

    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    #[ignore]
    async fn cost_unchanged(pool: sqlx::PgPool) {
        let f = fixture(pool).await;
        let uri = format!("/v1/orgs/{}/cost", f.org_other);
        let (st, body) = send(&f.app, "GET", &uri, OP, None).await;
        assert_eq!(st, StatusCode::OK, "cost: {body}");
    }

    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    #[ignore]
    async fn branding_unchanged(pool: sqlx::PgPool) {
        let f = fixture(pool).await;
        let uri = format!("/v1/orgs/{}/branding", f.org_other);
        let (st, body) = send(&f.app, "GET", &uri, OP, None).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "branding: {body}");
    }

    /// The org audit routes are registered with a literal path segment that
    /// never matches a real org id (tracked separately); this only proves the
    /// operator credential still passes the gate.
    #[sqlx::test(migrations = "../../crates/storage/migrations")]
    #[ignore]
    async fn org_audit_unchanged(pool: sqlx::PgPool) {
        let f = fixture(pool).await;
        let (st, body) = send(&f.app, "GET", "/v1/orgs/{org_id}/audit-log", OP, None).await;
        assert!(
            st != StatusCode::UNAUTHORIZED && st != StatusCode::FORBIDDEN && !body.is_empty(),
            "audit log: {st} {body}"
        );
    }
}
