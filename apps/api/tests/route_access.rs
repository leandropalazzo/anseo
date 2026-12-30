//! Story 70.3 — every mounted route is explicitly classified.
//!
//! The committed route table is proven against the router and the source by
//! `org_admin_surface_guard.rs`, so a new route has to be listed there, and
//! this test then fails until it has a rule in `middleware::route_access`.

#[path = "support/route_table.rs"]
mod route_table;

use std::sync::Arc;

use anseo_api::middleware::route_access::{route_rule, Access, ProjectSource, RouteRule};
use anseo_api::middleware::workos_auth::{role_permits, route_capability};
use anseo_api::{router, AppState, AuthProvider};
use anseo_core::ProjectId;
use anseo_storage::Storage;
use axum::http::Method;

fn offline_app(provider: AuthProvider) -> axum::Router {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(100))
        .connect_lazy("postgres://anseo:anseo@127.0.0.1:1/__route_access__")
        .expect("connect_lazy does no IO");
    let (events, _) = tokio::sync::broadcast::channel(8);
    let state = AppState::new(
        Arc::new(Storage::from_pool(pool)),
        ProjectId::new(),
        events,
        Arc::new("x".into()),
    )
    .with_auth_provider(provider);
    route_table::probe_router(router(state))
}

fn rule_of(method: &str, path: &str) -> Option<RouteRule> {
    route_rule(&Method::from_bytes(method.as_bytes()).unwrap(), path)
}

/// Every listed route, plus each `/api/v1` alias the router really serves.
async fn mounted_routes(provider: AuthProvider) -> Vec<(String, String)> {
    let app = offline_app(provider);
    let table = route_table::load_route_table();
    let mut routes: Vec<(String, String)> = table.iter().cloned().collect();
    for (method, path) in &table {
        if !path.starts_with("/v1/") {
            continue;
        }
        let alias = format!("/api{path}");
        let status = route_table::probe(&app, method, &alias).await;
        if route_table::is_routed(status) {
            routes.push((method.clone(), alias));
        }
    }
    routes
}

#[tokio::test]
async fn every_mounted_route_has_an_explicit_rule() {
    for provider in [AuthProvider::Legacy, AuthProvider::Workos] {
        let routes = mounted_routes(provider).await;
        assert!(
            routes.iter().any(|(_, p)| p.starts_with("/api/v1/")),
            "the /api/v1 aliases must be probed"
        );
        let unclassified: Vec<_> = routes
            .iter()
            .filter(|(m, p)| rule_of(m, p).is_none())
            .collect();
        assert!(
            unclassified.is_empty(),
            "classify these in middleware::route_access: {unclassified:?}"
        );
    }
}

#[tokio::test]
async fn aliases_and_legacy_mounts_share_their_v1_rule() {
    for (method, path) in mounted_routes(AuthProvider::Legacy).await {
        let v1 = if let Some(rest) = path.strip_prefix("/api/v1/") {
            format!("/v1/{rest}")
        } else if let Some(rest) = path.strip_prefix("/api/") {
            format!("/v1/{rest}")
        } else if path == "/healthz" {
            "/v1/healthz".to_string()
        } else {
            continue;
        };
        assert_eq!(
            rule_of(&method, &path),
            rule_of(&method, &v1),
            "{method} {path} and {v1}"
        );
    }
}

#[tokio::test]
async fn rules_are_consistent_with_their_paths() {
    for (method, path) in mounted_routes(AuthProvider::Legacy).await {
        let rule = rule_of(&method, &path).expect("classified");
        let line = format!("{method} {path}");

        let admin = ["/v1/orgs", "/v1/admin/", "/v1/operator/"]
            .iter()
            .any(|p| path.starts_with(p));
        if admin && !path.ends_with("/stripe-webhook") {
            assert_eq!(rule.access, Access::Operator, "{line}");
        }
        if let ProjectSource::Path(name) = rule.project {
            assert!(path.contains(&format!(":{name}")), "{line}");
        }
        if path.contains("/runs/:id") {
            assert_eq!(rule.project, ProjectSource::Run, "{line}");
        }
        // A capability a rule names is one the matrix knows.
        match rule.access {
            Access::Tenant(Some(cap)) | Access::UsersOnly(cap) | Access::KeysOnly(cap) => {
                assert!(role_permits("owner", cap), "{line}: {cap}")
            }
            _ => {}
        }
        // Signed-in users reach exactly the `Tenant` and `UsersOnly` routes.
        let user_route = matches!(rule.access, Access::Tenant(_) | Access::UsersOnly(_));
        let method = Method::from_bytes(method.as_bytes()).unwrap();
        assert_eq!(
            route_capability(&method, &path).is_some(),
            user_route,
            "{line}"
        );
    }
}

#[test]
fn unlisted_routes_are_closed() {
    for path in [
        "/v1/something-new",
        "/api/v1/something-new",
        "/api/prompts",
        "/v1/prompts/:id/unknown",
    ] {
        for method in [Method::GET, Method::POST, Method::DELETE] {
            assert!(route_rule(&method, path).is_none(), "{method} {path}");
            assert!(route_capability(&method, path).is_none(), "{method} {path}");
        }
    }
}

#[test]
fn head_follows_get() {
    assert_eq!(
        route_rule(&Method::HEAD, "/v1/prompts"),
        route_rule(&Method::GET, "/v1/prompts")
    );
}

/// Exactly the platform-state routes move to the operator key when hosted.
#[tokio::test]
async fn platform_state_routes_need_the_operator_key_when_hosted() {
    let mut routes: Vec<String> = mounted_routes(AuthProvider::Workos)
        .await
        .into_iter()
        .filter(|(m, p)| rule_of(m, p).is_some_and(|r| r.access == Access::OperatorWhenHosted))
        .map(|(m, p)| format!("{m} {p}"))
        .collect();
    routes.sort();
    assert_eq!(
        routes,
        [
            "DELETE /v1/plugins/:id",
            "GET /v1/analytics/funnels",
            "GET /v1/analytics/site-overview",
            "GET /v1/marketplace/plugins",
            "GET /v1/plugins",
            "POST /v1/plugins/:id/upgrade",
            "POST /v1/plugins/install",
        ]
    );
}

#[test]
fn project_archive_is_for_signed_in_users_only() {
    let rule = route_rule(&Method::POST, "/v1/projects/:id/archive").expect("classified");
    assert_eq!(
        rule.access,
        Access::UsersOnly(anseo_core::access::caps::PROJECT_ARCHIVE)
    );
    assert_eq!(rule.project, ProjectSource::Path("id"));
}

/// Story 61.1 — bulk import is a prompt write on the project in the path,
/// open to project API keys, closed to viewers.
#[test]
fn bulk_prompt_import_needs_prompt_create_on_the_path_project() {
    let rule =
        route_rule(&Method::POST, "/v1/projects/:project_id/prompts/bulk").expect("classified");
    let create = anseo_core::access::caps::PROMPT_CREATE;
    assert_eq!(rule.access, Access::Tenant(Some(create)));
    assert_eq!(rule.project, ProjectSource::Path("project_id"));
    assert!(role_permits("operator", create));
    assert!(!role_permits("viewer", create));
}
