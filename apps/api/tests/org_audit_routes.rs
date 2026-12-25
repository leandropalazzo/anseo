//! Story 57.17 — org audit-log routes must use axum 0.7 `:org_id` path syntax.
//!
//! `routes/org_audit.rs` registered `/orgs/{org_id}/audit-log...`. The
//! `{param}` syntax belongs to axum 0.8; on the workspace's axum 0.7 it is a
//! literal segment, so a request for a real org id never binds the `Path<Uuid>`
//! extractor and the handler answers 500 ("Wrong number of path arguments").
//!
//! The handler-level tests use `#[sqlx::test]` and are deliberately NOT
//! `#[ignore]`d, so the CI `cargo test --workspace --locked` job (which has a
//! Postgres 16 service and `DATABASE_URL` set) runs them on every PR. Each gets
//! its own freshly migrated database. Locally, export `DATABASE_URL`:
//!
//! ```text
//! DATABASE_URL=postgres://anseo:anseo@localhost:5432/anseo_test \
//! ANSEO_DISABLE_KEYRING=1 \
//!   cargo test -p anseo-api --test org_audit_routes
//! ```

#[path = "support/org_admin.rs"]
mod org_admin;
#[path = "support/route_table.rs"]
mod route_table;

use std::path::{Path, PathBuf};
use tokio::sync::{Mutex, MutexGuard};

use axum::http::StatusCode;
use serde_json::Value;
use uuid::Uuid;

use org_admin::{
    configure_operator_key, fixture, offline_router, send, Fixture, OPERATOR_KEY, PROJECT_KEY,
};

/// The three org audit routes, relative to the `/v1` nest.
const AUDIT_ROUTES: [&str; 3] = [
    "/orgs/:org_id/audit-log",
    "/orgs/:org_id/audit-log/export",
    "/orgs/:org_id/audit-log/retention",
];

/// `ANSEO_OPERATOR_API_KEY` is process-global. Every test holds this lock for
/// its whole duration so the "unset" case can remove the variable without
/// racing the tests that need it configured.
static ENV_LOCK: Mutex<()> = Mutex::const_new(());

async fn env_guard() -> MutexGuard<'static, ()> {
    ENV_LOCK.lock().await
}

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Every `.route("<literal>", ...)` path registered under `apps/api/src`.
fn route_literals() -> Vec<(String, String)> {
    let mut files = Vec::new();
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("read dir") {
            let p = entry.expect("dir entry").path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|e| e == "rs") {
                out.push(p);
            }
        }
    }
    let root = manifest_dir().join("src");
    walk(&root, &mut files);
    files.sort();
    let mut out = Vec::new();
    for file in files {
        let rel = file
            .strip_prefix(&root)
            .expect("under src")
            .to_string_lossy()
            .replace('\\', "/");
        let src = route_table::strip_line_comments(&std::fs::read_to_string(&file).expect("read"));
        let mut from = 0;
        while let Some(off) = src[from..].find(".route(") {
            let start = from + off + ".route(".len();
            from = start;
            let rest = src[start..].trim_start();
            let Some(lit) = rest.strip_prefix('"') else {
                continue;
            };
            let end = lit.find('"').expect("closing quote");
            out.push((rel.clone(), lit[..end].to_string()));
        }
    }
    out
}

/// The axum version resolved in the workspace lockfile.
fn locked_axum_version() -> String {
    let lock =
        std::fs::read_to_string(manifest_dir().join("../../Cargo.lock")).expect("Cargo.lock");
    let mut lines = lock.lines();
    while let Some(l) = lines.next() {
        if l.trim() == "name = \"axum\"" {
            let v = lines.next().expect("version line").trim();
            return v
                .strip_prefix("version = \"")
                .and_then(|v| v.strip_suffix('"'))
                .expect("version value")
                .to_string();
        }
    }
    panic!("axum not found in Cargo.lock");
}

fn with_org(route: &str, org: &str) -> String {
    format!("/v1{}", route.replace(":org_id", org))
}

async fn seed_events(f: &Fixture, org: Uuid) {
    for (actor, action, target) in [
        ("alice", "org.create", None),
        ("bob", "org.role.grant", Some("carol")),
        ("system", "billing.plan.change", None),
    ] {
        sqlx::query(
            "INSERT INTO org_audit_events (org_id, actor_login, action, target) VALUES ($1, $2, $3, $4)",
        )
        .bind(org)
        .bind(actor)
        .bind(action)
        .bind(target)
        .execute(&f.pool)
        .await
        .expect("seed audit event");
    }
}

fn json(body: &str) -> Value {
    serde_json::from_str(body).unwrap_or_else(|e| panic!("body is not JSON ({e}): {body}"))
}

fn actions(body: &Value) -> Vec<String> {
    body["items"]
        .as_array()
        .unwrap_or_else(|| panic!("missing items array: {body}"))
        .iter()
        .map(|i| i["action"].as_str().expect("action string").to_string())
        .collect()
}

// ---------------------------------------------------------------------------
// AC1 — routes match
// ---------------------------------------------------------------------------

/// AC1: the router builds (no panic) and the three registrations in
/// `routes/org_audit.rs` use axum 0.7 `:org_id` syntax.
#[tokio::test]
async fn routes_match_real_org_id() {
    let _g = env_guard().await;
    configure_operator_key();
    // Router construction must not panic.
    let _app = offline_router();

    let registered: Vec<String> = route_literals()
        .into_iter()
        .filter(|(f, _)| f == "routes/org_audit.rs")
        .map(|(_, p)| p)
        .collect();
    assert_eq!(
        registered,
        AUDIT_ROUTES
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>(),
        "org_audit.rs must register the three audit routes with :org_id"
    );
}

/// AC1: while the workspace depends on axum 0.7, no `.route(` literal in
/// `apps/api/src` may use axum 0.8 `{param}` path syntax.
#[test]
fn no_brace_path_syntax_on_axum_07() {
    let version = locked_axum_version();
    let major_minor: Vec<&str> = version.split('.').take(2).collect();
    let is_07 = major_minor == ["0", "7"];
    let offenders: Vec<String> = route_literals()
        .into_iter()
        .filter(|(_, p)| p.contains('{'))
        .map(|(f, p)| format!("{f}: {p}"))
        .collect();
    if is_07 {
        assert!(
            offenders.is_empty(),
            "axum {version} treats {{param}} as a literal segment; use :param instead:\n{}",
            offenders.join("\n")
        );
    }
}

/// AC1: a request with a real org UUID and the operator key reaches the
/// handler and returns 200, not 500.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn real_org_id_reaches_handler_200(pool: sqlx::PgPool) {
    let _g = env_guard().await;
    let f = fixture(pool).await;
    seed_events(&f, f.org_other).await;
    for route in AUDIT_ROUTES {
        let uri = with_org(route, &f.org_other.to_string());
        let (st, body) = send(&f.app, "GET", &uri, Some(OPERATOR_KEY), None).await;
        assert_eq!(st, StatusCode::OK, "GET {uri}: {body}");
    }
}

// ---------------------------------------------------------------------------
// AC2 — integration
// ---------------------------------------------------------------------------

/// AC2: list, export (JSON and CSV) and retention return 200 with the
/// documented body for a seeded org.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn list_export_retention_return_200(pool: sqlx::PgPool) {
    let _g = env_guard().await;
    let f = fixture(pool).await;
    seed_events(&f, f.org_other).await;
    let org = f.org_other.to_string();

    let uri = with_org(AUDIT_ROUTES[0], &org);
    let (st, body) = send(&f.app, "GET", &uri, Some(OPERATOR_KEY), None).await;
    assert_eq!(st, StatusCode::OK, "list: {body}");
    let listed = actions(&json(&body));
    for expected in ["org.create", "org.role.grant", "billing.plan.change"] {
        assert!(
            listed.iter().any(|a| a == expected),
            "list missing {expected}: {body}"
        );
    }
    let items = json(&body)["items"].as_array().cloned().expect("items");
    let grant = items
        .iter()
        .find(|i| i["action"] == "org.role.grant")
        .expect("grant event");
    assert_eq!(grant["actor_login"], "bob");
    assert_eq!(grant["target"], "carol");
    assert!(
        grant["id"].is_i64() && grant["ts"].is_string(),
        "item shape: {grant}"
    );

    // Action filter is honoured.
    let (st, body) = send(
        &f.app,
        "GET",
        &format!("{uri}?action=org.create"),
        Some(OPERATOR_KEY),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "filtered list: {body}");
    assert_eq!(actions(&json(&body)), vec!["org.create".to_string()]);

    let uri = with_org(AUDIT_ROUTES[1], &org);
    let (st, body) = send(&f.app, "GET", &uri, Some(OPERATOR_KEY), None).await;
    assert_eq!(st, StatusCode::OK, "export json: {body}");
    let exported = actions(&json(&body));
    for expected in ["org.create", "org.role.grant", "billing.plan.change"] {
        assert!(
            exported.iter().any(|a| a == expected),
            "export missing {expected}: {body}"
        );
    }

    let (st, body) = send(
        &f.app,
        "GET",
        &format!("{uri}?format=csv"),
        Some(OPERATOR_KEY),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "export csv: {body}");
    let mut lines = body.lines();
    assert_eq!(lines.next(), Some("id,ts,actor_login,action,target"));
    assert!(
        body.contains(",bob,org.role.grant,carol"),
        "csv rows: {body}"
    );

    let uri = with_org(AUDIT_ROUTES[2], &org);
    let (st, body) = send(&f.app, "GET", &uri, Some(OPERATOR_KEY), None).await;
    assert_eq!(st, StatusCode::OK, "retention: {body}");
    let v = json(&body);
    assert!(
        v["retention_days"].as_u64().is_some_and(|d| d > 0),
        "retention body: {body}"
    );
    assert!(v["note"].is_string(), "retention body: {body}");
}

/// AC2: an unknown (well-formed) org id returns the handler's documented
/// result, never 500: 404 `org_not_found` for list and export, 200 for the
/// retention policy (which is global configuration, not per-org state).
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn unknown_org_not_500(pool: sqlx::PgPool) {
    let _g = env_guard().await;
    let f = fixture(pool).await;
    let unknown = Uuid::new_v4().to_string();

    for route in &AUDIT_ROUTES[..2] {
        let uri = with_org(route, &unknown);
        let (st, body) = send(&f.app, "GET", &uri, Some(OPERATOR_KEY), None).await;
        assert_ne!(st, StatusCode::INTERNAL_SERVER_ERROR, "GET {uri}: {body}");
        assert_eq!(st, StatusCode::NOT_FOUND, "GET {uri}: {body}");
        assert_eq!(json(&body)["error"], "org_not_found", "GET {uri}: {body}");
    }

    let uri = with_org(AUDIT_ROUTES[2], &unknown);
    let (st, body) = send(&f.app, "GET", &uri, Some(OPERATOR_KEY), None).await;
    assert_ne!(st, StatusCode::INTERNAL_SERVER_ERROR, "GET {uri}: {body}");
    assert_eq!(st, StatusCode::OK, "GET {uri}: {body}");
    assert!(
        json(&body)["retention_days"].is_u64(),
        "retention body: {body}"
    );
}

/// AC2: a malformed org id returns 400 on all three routes.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn malformed_org_400(pool: sqlx::PgPool) {
    let _g = env_guard().await;
    let f = fixture(pool).await;
    for route in AUDIT_ROUTES {
        let uri = with_org(route, "not-a-uuid");
        let (st, body) = send(&f.app, "GET", &uri, Some(OPERATOR_KEY), None).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "GET {uri}: {body}");
    }
}

// ---------------------------------------------------------------------------
// AC3 — operator guard
// ---------------------------------------------------------------------------

/// AC3: a valid project key that is not the operator key gets 403, no key
/// gets 401, and an unset `ANSEO_OPERATOR_API_KEY` gets 503, on all three
/// routes. The 57.0 route-table snapshot lists all three with `:org_id`.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn operator_guard_applies(pool: sqlx::PgPool) {
    let _g = env_guard().await;
    let f = fixture(pool).await;
    let org = f.org_other.to_string();

    for route in AUDIT_ROUTES {
        let uri = with_org(route, &org);

        let (st, body) = send(&f.app, "GET", &uri, Some(PROJECT_KEY), None).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "project key GET {uri}: {body}");

        let (st, body) = send(&f.app, "GET", &uri, None, None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "no key GET {uri}: {body}");

        std::env::remove_var("ANSEO_OPERATOR_API_KEY");
        let unconfigured = offline_router();
        let results = [
            send(&unconfigured, "GET", &uri, None, None).await,
            send(&unconfigured, "GET", &uri, Some(OPERATOR_KEY), None).await,
        ];
        configure_operator_key();
        for (st, body) in results {
            assert_eq!(
                st,
                StatusCode::SERVICE_UNAVAILABLE,
                "unset operator key GET {uri}: {body}"
            );
        }
    }

    let table = route_table::load_route_table();
    for route in AUDIT_ROUTES {
        let full = format!("/v1{route}");
        assert!(
            table.contains(&("GET".to_string(), full.clone())),
            "57.0 route table must list GET {full}"
        );
    }
    assert!(
        !table
            .iter()
            .any(|(_, p)| p.contains("/audit-log") && p.contains('{')),
        "57.0 route table still lists the literal {{org_id}} audit path"
    );
}
