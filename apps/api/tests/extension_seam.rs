//! Story 57.1 ACs 1-6: extension seam and guard tests.

#[path = "support/org_admin.rs"]
mod org_admin;
#[path = "support/route_table.rs"]
mod route_table;

use org_admin::restricted;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use anseo_api::{router_with, ApiExtension, AppState, LegacyProSurface};
use anseo_core::hallucination::{
    ClaimEvaluation, ClaimEvaluationInput, ClaimVerdict, EvaluationError, HallucinationEvaluator,
};
use axum::{
    http::StatusCode,
    routing::{get, post},
    Router,
};

struct TestExtension;
impl ApiExtension for TestExtension {
    fn tenant_routes(&self) -> Router<AppState> {
        Router::new().route("/ext/tenant-probe", get(|| async { StatusCode::OK }))
    }
    fn operator_admin_routes(&self) -> Router<AppState> {
        Router::new().route("/ext/operator-probe", get(|| async { StatusCode::OK }))
    }
    fn public_routes(&self) -> Router<AppState> {
        Router::new().route("/ext/public-probe", get(|| async { StatusCode::OK }))
    }
}

struct AlwaysAccurateEvaluator;
impl HallucinationEvaluator for AlwaysAccurateEvaluator {
    fn evaluate(
        &self,
        _claim: &str,
        _ground_truth: &[String],
    ) -> Result<ClaimVerdict, EvaluationError> {
        Ok(ClaimVerdict::Accurate)
    }
}

struct ExcludedPathExtension;
impl ApiExtension for ExcludedPathExtension {
    fn operator_admin_routes(&self) -> Router<AppState> {
        Router::new()
            .route("/orgs/:org_id/billing", get(|| async { StatusCode::OK }))
            .route(
                "/orgs/:org_id/billing/usage",
                get(|| async { StatusCode::OK }),
            )
    }
    fn public_routes(&self) -> Router<AppState> {
        Router::new().route(
            "/orgs/:org_id/billing/stripe-webhook",
            post(|| async { StatusCode::OK }),
        )
    }
}

static OPERATOR_ENV_MUTEX: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
fn operator_env_lock() -> &'static tokio::sync::Mutex<()> {
    OPERATOR_ENV_MUTEX.get_or_init(|| tokio::sync::Mutex::new(()))
}

fn ext_router(extensions: &[Arc<dyn ApiExtension>], legacy: LegacyProSurface) -> axum::Router {
    router_with(org_admin::offline_state(), extensions, legacy)
}

async fn send(app: &axum::Router, method: &str, uri: &str, key: Option<&str>) -> StatusCode {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(k) = key {
        b = b.header("x-anseo-api-key", k);
    }
    app.clone()
        .oneshot(b.body(Body::empty()).expect("req"))
        .await
        .expect("inf")
        .status()
}

#[tokio::test]
async fn route_table_matches_committed_list_both_directions() {
    // The operator key is process-global; hold the same lock as the test that
    // unsets and changes it.
    let _env = operator_env_lock().lock().await;
    org_admin::configure_operator_key();
    anseo_core::forbid_keyring();
    let app = route_table::probe_router(router_with(
        org_admin::offline_state(),
        &[],
        LegacyProSurface::Include,
    ));

    // Direction A: every committed route is routed.
    let committed = route_table::load_route_table();
    let mut not_routed = Vec::new();
    for (m, p) in &committed {
        let st = route_table::probe(&app, m, p).await;
        if !route_table::is_routed(st) {
            not_routed.push(format!("{m} {p} → {st}"));
        }
    }
    assert!(
        not_routed.is_empty(),
        "committed routes not served by router_with:\n{}",
        not_routed.join("\n")
    );

    // Direction B: every source-registered route appears in the committed list.
    let mut not_listed = Vec::new();
    for r in route_table::scan_source_routes() {
        let in_list = route_table::mounted_candidates(&r.path)
            .iter()
            .any(|cand| committed.contains(&(r.method.clone(), cand.clone())));
        if !in_list {
            not_listed.push(format!("{} {} ({})", r.method, r.path, r.file));
        }
    }
    assert!(
        not_listed.is_empty(),
        "source routes absent from route_table.txt:\n{}\nRegenerate with \
         ANSEO_UPDATE_ROUTE_TABLE=1 cargo test -p anseo-api --test org_admin_surface_guard \
         route_table_matches_router_and_source",
        not_listed.join("\n")
    );
}

#[tokio::test]
async fn extension_routes_inherit_surface_auth() {
    anseo_core::forbid_keyring();
    let ext: Arc<dyn ApiExtension> = Arc::new(TestExtension);
    let app = ext_router(&[ext], LegacyProSurface::Include);

    // Public route: 200 without any credentials.
    let st = send(&app, "GET", "/v1/ext/public-probe", None).await;
    assert_eq!(
        st,
        StatusCode::OK,
        "public extension route must be 200 without credentials"
    );

    // Tenant route: 401 without an API key (require_api_key fires before DB lookup).
    let st = send(&app, "GET", "/v1/ext/tenant-probe", None).await;
    assert_eq!(
        st,
        StatusCode::UNAUTHORIZED,
        "tenant extension route must be 401 without key"
    );

    // Operator route: requires ANSEO_OPERATOR_API_KEY; use Mutex to serialise env writes.
    let _guard = operator_env_lock().lock().await;
    const OP_KEY: &str = "anseo_ExtSeamOperatorKey_000000000000";

    // 503 when operator key is not configured.
    std::env::remove_var("ANSEO_OPERATOR_API_KEY");
    let st = send(&app, "GET", "/v1/ext/operator-probe", None).await;
    assert_eq!(
        st,
        StatusCode::SERVICE_UNAVAILABLE,
        "operator route 503 when key unset"
    );

    // 401 when key is configured but header is absent.
    std::env::set_var("ANSEO_OPERATOR_API_KEY", OP_KEY);
    let st = send(&app, "GET", "/v1/ext/operator-probe", None).await;
    assert_eq!(
        st,
        StatusCode::UNAUTHORIZED,
        "operator route 401 when header missing"
    );

    // 403 when a wrong key is presented.
    let st = send(
        &app,
        "GET",
        "/v1/ext/operator-probe",
        Some("anseo_WrongKey_00000000000000000000000"),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::FORBIDDEN,
        "operator route 403 for wrong key"
    );

    // 200 when the correct operator key is presented.
    let st = send(&app, "GET", "/v1/ext/operator-probe", Some(OP_KEY)).await;
    assert_eq!(st, StatusCode::OK, "operator route 200 for correct key");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
#[ignore]
async fn extension_tenant_route_200_with_project_key(pool: sqlx::PgPool) {
    anseo_core::forbid_keyring();
    const BRAND: &str = "ext-seam-tenant-brand";
    const KEY: &str = "anseo_ExtSeamTenantKey0000000000000000";
    let pid = anseo_core::project_id_for_name(BRAND);
    let storage = anseo_storage::Storage::from_pool(pool.clone());
    storage
        .projects()
        .insert(&anseo_storage::models::ProjectRow {
            id: pid,
            name: BRAND.into(),
            organization_id: None,
            tenant_id: None,
            created_at: chrono::Utc::now(),
        })
        .await
        .unwrap();
    storage
        .api_keys()
        .insert(
            pid,
            "ext-seam",
            &anseo_core::api_key::sha256_hex(KEY),
            &KEY[6..14],
        )
        .await
        .unwrap();

    let (events, _rx) = anseo_scheduler::worker::event_channel();
    let state = AppState::new(
        Arc::new(restricted::app_storage(storage.pool())),
        pid,
        events,
        Arc::new(BRAND.to_string()),
    );
    let ext: Arc<dyn ApiExtension> = Arc::new(TestExtension);
    let app = router_with(state, &[ext], LegacyProSurface::Include);

    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;
    let req = Request::builder()
        .method("GET")
        .uri("/v1/ext/tenant-probe")
        .header("x-anseo-api-key", KEY)
        .header("x-anseo-project", BRAND)
        .body(Body::empty())
        .unwrap();
    let st = app.oneshot(req).await.unwrap().status();
    assert_eq!(
        st,
        StatusCode::OK,
        "tenant extension route 200 with valid project key"
    );
}

#[tokio::test]
async fn legacy_exclude_drops_only_listed_families() {
    // The operator key is process-global; hold the same lock as the test that
    // unsets and changes it.
    let _env = operator_env_lock().lock().await;
    org_admin::configure_operator_key();
    anseo_core::forbid_keyring();

    const EXCLUDED_FILES: &[&str] = &[
        "routes/billing.rs",
        "routes/sso.rs",
        "routes/orgs.rs",
        "routes/org_audit.rs",
        "routes/org_branding.rs",
        "routes/portal_grants.rs",
        "routes/impersonation.rs",
        "routes/signup.rs",
    ];

    // Find routes from excluded families using the Include router.
    let include_app = route_table::probe_router(router_with(
        org_admin::offline_state(),
        &[],
        LegacyProSurface::Include,
    ));
    let mut excluded_routes: BTreeSet<(String, String)> = BTreeSet::new();
    for r in route_table::scan_source_routes() {
        if !EXCLUDED_FILES.contains(&r.file.as_str()) {
            continue;
        }
        for cand in route_table::mounted_candidates(&r.path) {
            if route_table::is_routed(route_table::probe(&include_app, &r.method, &cand).await) {
                excluded_routes.insert((r.method.clone(), cand));
            }
        }
    }
    assert!(
        !excluded_routes.is_empty(),
        "excluded families must have at least one route"
    );

    // Self-serve billing routes are always-mounted and NOT part of the legacy Pro surface.
    for r in &[
        ("POST".to_string(), "/v1/billing/checkout".to_string()),
        (
            "POST".to_string(),
            "/v1/billing/credit-packs/checkout".to_string(),
        ),
        ("POST".to_string(), "/v1/billing/portal".to_string()),
        ("GET".to_string(), "/v1/billing/credits".to_string()),
    ] {
        excluded_routes.remove(r);
    }

    // Build Exclude router and probe.
    let exclude_app = route_table::probe_router(router_with(
        org_admin::offline_state(),
        &[],
        LegacyProSurface::Exclude,
    ));

    // Every excluded-family route must be UNMATCHED on the Exclude router.
    let mut still_served: Vec<String> = Vec::new();
    for (m, p) in &excluded_routes {
        let st = route_table::probe(&exclude_app, m, p).await;
        if route_table::is_routed(st) {
            still_served.push(format!("{m} {p} → {st}"));
        }
    }
    assert!(
        still_served.is_empty(),
        "excluded-family routes still served with LegacyProSurface::Exclude:\n{}",
        still_served.join("\n")
    );

    // Every non-excluded route from route_table.txt must still be served.
    let committed = route_table::load_route_table();
    let included_in_table: Vec<_> = committed
        .iter()
        .filter(|r| !excluded_routes.contains(*r))
        .collect();
    assert!(
        !included_in_table.is_empty(),
        "must have non-excluded routes"
    );
    let mut not_served: Vec<String> = Vec::new();
    for (m, p) in &included_in_table {
        let st = route_table::probe(&exclude_app, m, p).await;
        if !route_table::is_routed(st) {
            not_served.push(format!("{m} {p} → {st}"));
        }
    }
    assert!(
        not_served.is_empty(),
        "non-excluded routes missing from Exclude router:\n{}",
        not_served.join("\n")
    );

    // Building the router with an extension that registers excluded paths does not panic.
    let ext: Arc<dyn ApiExtension> = Arc::new(ExcludedPathExtension);
    let _ = router_with(
        org_admin::offline_state(),
        &[ext],
        LegacyProSurface::Exclude,
    );
}

#[tokio::test]
async fn evaluator_defaults_to_noop_and_is_injectable() {
    anseo_core::forbid_keyring();
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(100))
        .connect_lazy("postgres://anseo:anseo@127.0.0.1:1/__evaluator_test__")
        .expect("connect_lazy");
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    let state = AppState::new(
        Arc::new(anseo_storage::Storage::from_pool(pool)),
        anseo_core::ProjectId::new(),
        events,
        Arc::new("test".to_string()),
    );
    let input = ClaimEvaluationInput {
        entity: "Acme",
        claim_text: "Acme was founded in 1899",
        facts: &[],
    };
    assert!(
        matches!(
            state.hallucination.evaluate_claim(&input),
            Err(EvaluationError::UpgradeRequired)
        ),
        "default evaluator must be NoopEvaluator (UpgradeRequired)"
    );

    let stub = Arc::new(AlwaysAccurateEvaluator);
    let state2 = state.with_hallucination(stub as Arc<dyn HallucinationEvaluator>);
    assert!(
        matches!(
            state2.hallucination.evaluate_claim(&input),
            Ok(ClaimEvaluation {
                verdict: ClaimVerdict::Accurate,
                ..
            })
        ),
        "injected evaluator must return Accurate"
    );
}

#[test]
fn no_appstate_struct_literals() {
    // apps/api/Cargo.toml must not have a 'pro' feature.
    let manifest =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"))
            .expect("read Cargo.toml");
    assert!(
        !manifest.contains("pro = ["),
        "apps/api/Cargo.toml must not contain a 'pro' feature; found it"
    );

    // No AppState {{ ... }} struct-literal construction outside the two allowed files.
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("workspace root")
        .to_path_buf();
    let allowed = ["apps/api/src/lib.rs", "apps/mcp/src/transport/http.rs"];
    let mut violations: Vec<String> = Vec::new();
    for dir in ["apps", "crates"] {
        scan_appstate_literals(&workspace.join(dir), &workspace, &allowed, &mut violations);
    }
    assert!(
        violations.is_empty(),
        "AppState struct literals outside allowed files (use AppState::new instead):\n{}",
        violations.join("\n")
    );
}

fn scan_appstate_literals(dir: &Path, workspace: &Path, allowed: &[&str], out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if name == "target" || name.starts_with('.') {
                continue;
            }
            scan_appstate_literals(&path, workspace, allowed, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            let rel = path
                .strip_prefix(workspace)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if allowed.iter().any(|a| rel == *a) {
                continue;
            }
            let Ok(src) = std::fs::read_to_string(&path) else {
                continue;
            };
            for (i, line) in src.lines().enumerate() {
                let trimmed = line.trim();
                if trimmed.starts_with("//")
                    || trimmed.starts_with("//!")
                    || trimmed.starts_with("///")
                {
                    continue;
                }
                if !line.contains("AppState {") {
                    continue;
                }
                // Skip: struct definition, impl block, function return type, or the
                // pattern appearing only as a Rust string literal in source code
                // (e.g. `line.contains("AppState {")`).
                if line.contains("struct AppState {")
                    || line.contains("impl AppState {")
                    || line.contains("-> AppState {")
                    || line.contains(r#""AppState {"#)
                {
                    continue;
                }
                out.push(format!("{rel}:{}: {}", i + 1, trimmed));
            }
        }
    }
}
