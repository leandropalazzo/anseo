//! Public benchmark API surface — AC1–AC5 end-to-end coverage.
//! Story 59.5.
//!
//! All tests are non-ignored. Live-DB tests (those requiring DATABASE_URL) skip
//! gracefully when unset so the default offline `cargo test` stays green.
//!
//! Run the live tests with:
//!   DATABASE_URL=postgres://anseo:anseo@127.0.0.1:5432/anseo_test \
//!     ANSEO_DISABLE_KEYRING=1 \
//!     cargo test -p anseo-api --test public_benchmark_rls -- --nocapture

use std::sync::{Arc, OnceLock};

use anseo_api::AppState;
use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;
use sqlx::Row as _;
use std::str::FromStr;
use tower::ServiceExt;
use uuid::Uuid;

// ── Mutexes ───────────────────────────────────────────────────────────────────
// Serialises mutations to process-global env vars and role teardown (DROP OWNED
// BY acquires exclusive locks on shared system catalogs and deadlocks when two
// sessions execute it concurrently) across concurrent tests.

static BENCH_ENV_MUTEX: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
fn bench_env_mutex() -> &'static tokio::sync::Mutex<()> {
    BENCH_ENV_MUTEX.get_or_init(|| tokio::sync::Mutex::new(()))
}

static BENCH_ROLE_MUTEX: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
fn bench_role_mutex() -> &'static tokio::sync::Mutex<()> {
    BENCH_ROLE_MUTEX.get_or_init(|| tokio::sync::Mutex::new(()))
}

// ── Offline helpers ───────────────────────────────────────────────────────────

fn offline_state() -> AppState {
    // Short acquire timeout so public handlers that reach the pool fail in
    // ~100 ms rather than waiting for a full TCP timeout. Routes that reject
    // at the auth-middleware layer never touch the pool and return instantly.
    let pool = PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(100))
        .connect_lazy("postgres://anseo:anseo@127.0.0.1:1/__benchmark_rls_test__")
        .expect("connect_lazy never IOs synchronously");
    let storage = Arc::new(anseo_storage::Storage::from_pool(pool));
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    anseo_core::forbid_keyring();
    AppState::new(
        storage,
        anseo_core::ProjectId::new(),
        events,
        Arc::new("default".to_string()),
    )
}

async fn http_status(app: &axum::Router, path: &str) -> StatusCode {
    let req = Request::builder()
        .method(Method::GET)
        .uri(path)
        .body(Body::empty())
        .unwrap();
    app.clone().oneshot(req).await.unwrap().status()
}

async fn http_method_status(app: &axum::Router, method: Method, path: &str) -> StatusCode {
    let req = Request::builder()
        .method(method)
        .uri(path)
        .body(Body::empty())
        .unwrap();
    app.clone().oneshot(req).await.unwrap().status()
}

// ── Live-DB helpers ───────────────────────────────────────────────────────────

fn live_state(pool: &PgPool) -> AppState {
    let storage = Arc::new(anseo_storage::Storage::from_pool(pool.clone()));
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    anseo_core::forbid_keyring();
    AppState::new(
        storage,
        anseo_core::ProjectId::new(),
        events,
        Arc::new("default".to_string()),
    )
}

async fn connect_live(url: &str) -> PgPool {
    let pool = PgPool::connect(url).await.expect("admin connect");
    anseo_storage::Storage::from_pool(pool.clone())
        .migrate()
        .await
        .expect("migrate");
    pool
}

async fn http_get(app: &axum::Router, path: &str) -> (StatusCode, Vec<u8>) {
    let req = Request::builder()
        .method(Method::GET)
        .uri(path)
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    (status, bytes.to_vec())
}

async fn create_org(pool: &PgPool) -> Uuid {
    let slug = format!("bmark-{}", Uuid::new_v4().simple());
    sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ($1, $2) RETURNING id")
        .bind(&slug)
        .bind("Benchmark RLS test org")
        .fetch_one(pool)
        .await
        .expect("create org")
}

/// Seed one full chain (project → prompt → prompt_run → citation) under `org_id`
/// for `domain`. Each call adds one distinct `project_id` to the contributor count
/// for that domain within the given org.
async fn seed_contributor(admin: &PgPool, org_id: Uuid, domain: &str) {
    let project_id = Uuid::new_v4();
    let prompt_id = Uuid::new_v4();
    let run_id = Uuid::new_v4();
    let now = chrono::Utc::now();

    sqlx::query("INSERT INTO projects (id, name, org_id, created_at) VALUES ($1, $2, $3, $4)")
        .bind(project_id)
        .bind(format!("bmark-proj-{project_id}"))
        .bind(org_id)
        .bind(now)
        .execute(admin)
        .await
        .expect("seed project");

    sqlx::query(
        "INSERT INTO prompts (id, project_id, name, text, org_id, created_at) \
         VALUES ($1, $2, $3, 'q', $4, $5)",
    )
    .bind(prompt_id)
    .bind(project_id)
    .bind(format!("prompt-{prompt_id}"))
    .bind(org_id)
    .bind(now)
    .execute(admin)
    .await
    .expect("seed prompt");

    sqlx::query(
        "INSERT INTO prompt_runs \
         (id, prompt_id, provider, provider_model_version, started_at, \
          raw_response, request_parameters, status, org_id, created_at) \
         VALUES ($1, $2, 'test', 'v1', $3, '{}', '{}', 'ok', $4, $5)",
    )
    .bind(run_id)
    .bind(prompt_id)
    .bind(now)
    .bind(org_id)
    .bind(now)
    .execute(admin)
    .await
    .expect("seed prompt_run");

    sqlx::query(
        "INSERT INTO citations \
         (id, prompt_run_id, domain, frequency, org_id, created_at) \
         VALUES ($1, $2, $3, 1, $4, $5)",
    )
    .bind(Uuid::new_v4())
    .bind(run_id)
    .bind(domain)
    .bind(org_id)
    .bind(now)
    .execute(admin)
    .await
    .expect("seed citation");
}

/// Delete all test rows seeded under `org_id`. Order respects FK constraints.
async fn cleanup_org(admin: &PgPool, org_id: Uuid) {
    for sql in [
        "DELETE FROM citations WHERE org_id = $1",
        "DELETE FROM prompt_runs WHERE org_id = $1",
        "DELETE FROM prompts WHERE org_id = $1",
        "DELETE FROM projects WHERE org_id = $1",
        "DELETE FROM organizations WHERE id = $1",
    ] {
        sqlx::query(sql)
            .bind(org_id)
            .execute(admin)
            .await
            .expect("cleanup org data");
    }
}

async fn create_rls_role(admin: &PgPool) -> (String, String) {
    let role = format!("bmark_rls_{}", Uuid::new_v4().simple());
    let password = Uuid::new_v4().simple().to_string();
    for stmt in [
        format!(
            "CREATE ROLE {role} LOGIN PASSWORD '{password}' \
             NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE NOINHERIT"
        ),
        format!("GRANT USAGE ON SCHEMA public TO {role}"),
        format!("GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {role}"),
        format!("GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO {role}"),
    ] {
        sqlx::query(&stmt).execute(admin).await.expect("role setup");
    }
    let (superuser, bypass): (bool, bool) =
        sqlx::query_as("SELECT rolsuper, rolbypassrls FROM pg_roles WHERE rolname = $1")
            .bind(&role)
            .fetch_one(admin)
            .await
            .expect("role attributes");
    assert!(
        !superuser && !bypass,
        "test role must be NOSUPERUSER NOBYPASSRLS"
    );
    (role, password)
}

async fn drop_role(admin: &PgPool, role: &str) {
    // Serialize DROP OWNED BY across concurrent tests: Postgres acquires
    // exclusive locks on shared system catalogs during DROP OWNED BY, and two
    // concurrent executions deadlock.
    let _guard = bench_role_mutex().lock().await;
    for stmt in [format!("DROP OWNED BY {role}"), format!("DROP ROLE {role}")] {
        sqlx::query(&stmt)
            .execute(admin)
            .await
            .expect("role teardown");
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// AC5a — offline: public routes must not require credentials
// ─────────────────────────────────────────────────────────────────────────────

/// AC5a: public benchmark and root badge routes must not require credentials.
///
/// Uses a lazy (non-connecting) pool, so no DATABASE_URL is needed. The auth
/// middleware rejects requests before the pool is touched, so a 401 response
/// here would correctly indicate the route is behind authentication.
#[tokio::test]
async fn benchmark_and_badge_routes_serve_without_credentials() {
    let app = anseo_api::router(offline_state());
    for path in [
        "/v1/benchmark/density-check",
        "/v1/benchmark/leaderboard",
        "/v1/benchmark/profile/example.com",
        "/badge/example.com/brand",
        "/badge/example.com/brand/embed",
    ] {
        let status = http_status(&app, path).await;
        assert_ne!(
            status,
            StatusCode::UNAUTHORIZED,
            "{path} must not require auth (got {status})"
        );
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// AC2 — offline: authenticated routes return 401 without credentials
// ─────────────────────────────────────────────────────────────────────────────

/// AC2: Authenticated routes return 401 when no credentials are provided.
///
/// Uses an offline router (lazy pool). `require_api_key` returns 401 on a
/// missing header before any DB round-trip. The operator benchmark-gate route
/// uses `require_operator_key`, which needs `ANSEO_OPERATOR_API_KEY` configured
/// to reach the missing-header 401 (rather than the unconfigured-key 503).
#[tokio::test]
async fn ac2_authenticated_routes_return_401_no_credentials() {
    let _guard = bench_env_mutex().lock().await;
    std::env::set_var(
        "ANSEO_OPERATOR_API_KEY",
        "ogeo_BenchmarkRlsOperatorTestKey000",
    );

    let app = anseo_api::router(offline_state());

    // Tenant-API-key-gated routes: require_api_key → missing header → 401.
    for (method, path) in [
        (Method::POST, "/v1/entities"),
        (Method::GET, "/v1/entities/example.com"),
        (Method::POST, "/v1/benchmark/contributions"),
    ] {
        let status = http_method_status(&app, method.clone(), path).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "{method} {path} must return 401 without credentials (got {status})"
        );
    }

    // Operator-key-gated route: ANSEO_OPERATOR_API_KEY is set, but no key in
    // the request → require_operator_key returns 401 (not 503).
    let status = http_method_status(&app, Method::GET, "/v1/operator/config/benchmark-gate").await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "GET /v1/operator/config/benchmark-gate must return 401 without credentials (got {status})"
    );

    std::env::remove_var("ANSEO_OPERATOR_API_KEY");
}

// ─────────────────────────────────────────────────────────────────────────────
// AC1 — live-DB: public routes return 200 & valid JSON without credentials
// ─────────────────────────────────────────────────────────────────────────────

/// AC1: Public read routes return 200 with documented JSON — no credentials required.
///
/// Requires DATABASE_URL. Skips gracefully when unset.
#[tokio::test]
async fn ac1_public_routes_return_200_no_credentials() {
    let url = match std::env::var("DATABASE_URL") {
        Ok(u) => u,
        Err(_) => return,
    };
    let admin = connect_live(&url).await;
    let app = anseo_api::router(live_state(&admin));

    // Leaderboard.
    let (status, body) = http_get(&app, "/v1/benchmark/leaderboard").await;
    assert_eq!(
        status,
        StatusCode::OK,
        "leaderboard must return 200 (got {status})"
    );
    let json: serde_json::Value =
        serde_json::from_slice(&body).expect("leaderboard must return valid JSON");
    assert!(
        json.get("items").is_some(),
        "leaderboard JSON must contain 'items'"
    );
    assert!(
        json.get("floor_suppressed_count").is_some(),
        "leaderboard JSON must contain 'floor_suppressed_count'"
    );
    assert!(
        json.get("statement").is_some(),
        "leaderboard JSON must contain 'statement'"
    );

    // Profile for a fresh domain (guaranteed no citations → suppressed).
    let fresh = format!("ac1-{}.example.test", Uuid::new_v4().simple());
    let (status, body) = http_get(&app, &format!("/v1/benchmark/profile/{fresh}")).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "profile must return 200 (got {status})"
    );
    let json: serde_json::Value =
        serde_json::from_slice(&body).expect("profile must return valid JSON");
    assert!(
        json.get("domain").is_some(),
        "profile JSON must contain 'domain'"
    );
    assert!(
        json.get("suppressed").is_some(),
        "profile JSON must contain 'suppressed'"
    );
    assert_eq!(
        json["suppressed"],
        serde_json::Value::Bool(true),
        "fresh domain with no citations must be suppressed"
    );

    // Density-check.
    let (status, body) = http_get(&app, "/v1/benchmark/density-check").await;
    assert_eq!(
        status,
        StatusCode::OK,
        "density-check must return 200 (got {status})"
    );
    let json: serde_json::Value =
        serde_json::from_slice(&body).expect("density-check must return valid JSON");
    assert!(
        json.get("density_thresholds_met").is_some(),
        "density-check JSON must contain 'density_thresholds_met'"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// AC3 — live-DB: k=4 suppressed, k=5 shown — via the actual HTTP router
// ─────────────────────────────────────────────────────────────────────────────

/// AC3: k=4 domains are suppressed and k=5 domains appear — verified through
/// the actual Axum HTTP router, not at the SQL level.
///
/// Requires DATABASE_URL. Skips gracefully when unset.
#[tokio::test]
async fn ac3_k_floor_boundary_via_http() {
    let url = match std::env::var("DATABASE_URL") {
        Ok(u) => u,
        Err(_) => return,
    };
    let admin = connect_live(&url).await;
    let org = create_org(&admin).await;

    // Unique domains so this test does not collide with concurrent runs.
    let domain_k4 = format!("ac3-k4-{}.example.test", Uuid::new_v4().simple());
    let domain_k5 = format!("ac3-k5-{}.example.test", Uuid::new_v4().simple());

    // 4 distinct contributing projects for domain_k4 → below k≥5, suppressed.
    for _ in 0..4 {
        seed_contributor(&admin, org, &domain_k4).await;
    }
    // 5 distinct contributing projects for domain_k5 → at the floor, shown.
    for _ in 0..5 {
        seed_contributor(&admin, org, &domain_k5).await;
    }

    let app = anseo_api::router(live_state(&admin));

    // ── Leaderboard ──────────────────────────────────────────────────────────
    let (status, body) = http_get(&app, "/v1/benchmark/leaderboard").await;
    assert_eq!(
        status,
        StatusCode::OK,
        "leaderboard must return 200 (got {status})"
    );
    let json: serde_json::Value =
        serde_json::from_slice(&body).expect("leaderboard must be valid JSON");

    // domain_k4 must NOT appear anywhere in the response body.
    let body_str = String::from_utf8_lossy(&body);
    assert!(
        !body_str.contains(&domain_k4),
        "domain_k4 (k=4, below floor) must not appear anywhere in the leaderboard response"
    );

    // domain_k5 must appear in items.
    let items = json["items"]
        .as_array()
        .expect("leaderboard.items must be an array");
    let has_k5 = items
        .iter()
        .any(|e| e["domain"].as_str() == Some(domain_k5.as_str()));
    assert!(
        has_k5,
        "domain_k5 (k=5, at floor) must appear in leaderboard items; items={items:?}"
    );

    // floor_suppressed_count must be >= 1 (domain_k4 is counted there).
    let suppressed_count = json["floor_suppressed_count"].as_i64().unwrap_or(0);
    assert!(
        suppressed_count >= 1,
        "floor_suppressed_count must be >= 1 (domain_k4 must be counted); got {suppressed_count}"
    );

    // ── Profile: k=4 domain → suppressed ─────────────────────────────────────
    let (status, body) = http_get(&app, &format!("/v1/benchmark/profile/{domain_k4}")).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "k4 domain profile must return 200 (got {status})"
    );
    let p4: serde_json::Value =
        serde_json::from_slice(&body).expect("k4 profile must be valid JSON");
    assert_eq!(
        p4["suppressed"],
        serde_json::Value::Bool(true),
        "k4 domain must be suppressed"
    );
    assert_eq!(
        p4["total_citations"],
        serde_json::Value::Null,
        "k4: total_citations must be null (privacy floor)"
    );
    assert_eq!(
        p4["contributor_count"],
        serde_json::Value::Null,
        "k4: contributor_count must be null (privacy floor)"
    );
    assert_eq!(
        p4["current_rank"],
        serde_json::Value::Null,
        "k4: current_rank must be null (privacy floor)"
    );

    // ── Profile: k=5 domain → shown ──────────────────────────────────────────
    let (status, body) = http_get(&app, &format!("/v1/benchmark/profile/{domain_k5}")).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "k5 domain profile must return 200 (got {status})"
    );
    let p5: serde_json::Value =
        serde_json::from_slice(&body).expect("k5 profile must be valid JSON");
    assert_eq!(
        p5["suppressed"],
        serde_json::Value::Bool(false),
        "k5 domain must NOT be suppressed"
    );
    assert_eq!(
        p5["contributor_count"],
        serde_json::json!(5),
        "k5: contributor_count must be 5"
    );
    assert_eq!(
        p5["total_citations"],
        serde_json::json!(5),
        "k5: total_citations must be 5 (1 citation per contributor)"
    );
    let rank = p5["current_rank"]
        .as_i64()
        .expect("k5: current_rank must be a positive integer");
    assert!(rank >= 1, "k5: current_rank must be >= 1 (got {rank})");

    // Cleanup.
    cleanup_org(&admin, org).await;
}

// ─────────────────────────────────────────────────────────────────────────────
// AC4 — live-DB: root /badge/* and /v1/badge/* behave identically
// ─────────────────────────────────────────────────────────────────────────────

/// AC4: Root `/badge/:domain/:variant` and `/v1/badge/:domain/:variant` serve
/// identical responses (status + body) in all cases.
///
/// Requires DATABASE_URL. Skips gracefully when unset.
#[tokio::test]
async fn ac4_badge_root_v1_parity() {
    let url = match std::env::var("DATABASE_URL") {
        Ok(u) => u,
        Err(_) => return,
    };
    let admin = connect_live(&url).await;
    let app = anseo_api::router(live_state(&admin));

    // ── Unverified (not in entities table) ───────────────────────────────────
    let unverified = format!("ac4-unver-{}.example.test", Uuid::new_v4().simple());

    for variant in ["brand", "source"] {
        // Badge image: both return 410 (entity not found → not active).
        let (root_status, root_body) =
            http_get(&app, &format!("/badge/{unverified}/{variant}")).await;
        let (v1_status, v1_body) =
            http_get(&app, &format!("/v1/badge/{unverified}/{variant}")).await;
        assert_eq!(
            root_status,
            StatusCode::GONE,
            "unverified {variant}: root badge must return 410 (got {root_status})"
        );
        assert_eq!(
            v1_status,
            StatusCode::GONE,
            "unverified {variant}: /v1 badge must return 410 (got {v1_status})"
        );
        assert_eq!(
            root_body, v1_body,
            "unverified {variant}: root and /v1 badge must have identical bodies"
        );

        // Embed: returns 200 JSON for both roots regardless of verification status.
        let (root_es, root_eb) =
            http_get(&app, &format!("/badge/{unverified}/{variant}/embed")).await;
        let (v1_es, v1_eb) =
            http_get(&app, &format!("/v1/badge/{unverified}/{variant}/embed")).await;
        assert_eq!(
            root_es,
            StatusCode::OK,
            "unverified {variant}/embed root must return 200 (got {root_es})"
        );
        assert_eq!(
            v1_es,
            StatusCode::OK,
            "unverified {variant}/embed /v1 must return 200 (got {v1_es})"
        );
        assert_eq!(
            root_eb, v1_eb,
            "unverified {variant}/embed: root and /v1 must have identical bodies"
        );
    }

    // ── Verified brand ────────────────────────────────────────────────────────
    let verified = format!("ac4-verified-{}.example.test", Uuid::new_v4().simple());
    let now = chrono::Utc::now();
    // Insert into the entities table, then update claim_status to 'verified'.
    sqlx::query(
        "INSERT INTO entities (domain, display_name, role) \
         VALUES ($1, $2, $3) ON CONFLICT (domain) DO NOTHING",
    )
    .bind(&verified)
    .bind(format!("AC4 Test {}", Uuid::new_v4().simple()))
    .bind("brand")
    .execute(&admin)
    .await
    .expect("seed entity insert");
    sqlx::query(
        "UPDATE entities SET claim_status = 'verified', verified_at = $2 WHERE domain = $1",
    )
    .bind(&verified)
    .bind(now)
    .execute(&admin)
    .await
    .expect("seed entity verify");

    // Verified brand badge: both return 200 with identical SVG.
    let (root_status, root_body) = http_get(&app, &format!("/badge/{verified}/brand")).await;
    let (v1_status, v1_body) = http_get(&app, &format!("/v1/badge/{verified}/brand")).await;
    assert_eq!(
        root_status,
        StatusCode::OK,
        "verified brand: root badge must return 200 (got {root_status})"
    );
    assert_eq!(
        v1_status,
        StatusCode::OK,
        "verified brand: /v1 badge must return 200 (got {v1_status})"
    );
    assert_eq!(
        root_body, v1_body,
        "verified brand: root and /v1 badge must have identical SVG bodies"
    );

    // Embed for verified brand.
    let (root_es, root_eb) = http_get(&app, &format!("/badge/{verified}/brand/embed")).await;
    let (v1_es, v1_eb) = http_get(&app, &format!("/v1/badge/{verified}/brand/embed")).await;
    assert_eq!(
        root_es,
        StatusCode::OK,
        "verified brand/embed root must return 200 (got {root_es})"
    );
    assert_eq!(
        v1_es,
        StatusCode::OK,
        "verified brand/embed /v1 must return 200 (got {v1_es})"
    );
    assert_eq!(
        root_eb, v1_eb,
        "verified brand/embed: root and /v1 must have identical bodies"
    );

    // Cleanup entity.
    sqlx::query("DELETE FROM entities WHERE domain = $1")
        .bind(&verified)
        .execute(&admin)
        .await
        .expect("cleanup entity");

    // ── Unknown variant: both roots return the same status (parity) ───────────
    let (root_uk, _) = http_get(&app, &format!("/badge/{unverified}/unknown")).await;
    let (v1_uk, _) = http_get(&app, &format!("/v1/badge/{unverified}/unknown")).await;
    assert_eq!(
        root_uk, v1_uk,
        "unknown variant: root and /v1 badge must return identical status codes (parity)"
    );
    assert!(
        root_uk == StatusCode::NOT_FOUND || root_uk == StatusCode::BAD_REQUEST,
        "unknown variant must return 404 or 400 (got {root_uk})"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// AC5 HTTP — live-DB: public routes succeed under NOSUPERUSER NOBYPASSRLS
// ─────────────────────────────────────────────────────────────────────────────

/// AC5 (HTTP): Public routes succeed (200/410, never 401/500) when the router's
/// pool connects as a NOSUPERUSER NOBYPASSRLS role.  Tenant-scoped tables
/// (citations, prompt_runs, prompts) are NOT leaked without `app.org` set:
/// data seeded under org_a is invisible in the leaderboard and profile responses,
/// and the profile is returned as suppressed (not as an error).
///
/// Requires DATABASE_URL. Skips gracefully when unset.
#[tokio::test]
async fn ac5_rls_public_routes_via_http() {
    let url = match std::env::var("DATABASE_URL") {
        Ok(u) => u,
        Err(_) => return,
    };
    let admin = connect_live(&url).await;

    // Seed org_a with a k=5 domain so there is data that MUST NOT leak.
    let org_a = create_org(&admin).await;
    let domain_k5 = format!("ac5-k5-{}.example.test", Uuid::new_v4().simple());
    for _ in 0..5 {
        seed_contributor(&admin, org_a, &domain_k5).await;
    }

    // Create a NOSUPERUSER NOBYPASSRLS login role.
    let (role, password) = create_rls_role(&admin).await;
    let opts = PgConnectOptions::from_str(&url)
        .expect("parse DATABASE_URL")
        .username(&role)
        .password(&password);
    let rls_pool = PgPoolOptions::new()
        .max_connections(2)
        .connect_with(opts)
        .await
        .expect("connect as NOSUPERUSER NOBYPASSRLS role");

    // Build the router from the restricted pool (app.org is never set for public
    // routes, so RLS policies see no org context).
    let app = anseo_api::router(live_state(&rls_pool));

    // All public routes must succeed (200 / 410, never 401 or 500).
    let (lb_status, lb_body) = http_get(&app, "/v1/benchmark/leaderboard").await;
    assert_eq!(
        lb_status,
        StatusCode::OK,
        "leaderboard must return 200 under restricted role (got {lb_status})"
    );
    assert_ne!(
        lb_status,
        StatusCode::UNAUTHORIZED,
        "leaderboard must not 401"
    );
    assert_ne!(
        lb_status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "leaderboard must not 500"
    );

    let (profile_status, profile_body) =
        http_get(&app, &format!("/v1/benchmark/profile/{domain_k5}")).await;
    assert_eq!(
        profile_status,
        StatusCode::OK,
        "profile must return 200 under restricted role (got {profile_status})"
    );
    assert_ne!(profile_status, StatusCode::UNAUTHORIZED);
    assert_ne!(profile_status, StatusCode::INTERNAL_SERVER_ERROR);

    let (dc_status, _) = http_get(&app, "/v1/benchmark/density-check").await;
    assert_eq!(
        dc_status,
        StatusCode::OK,
        "density-check must return 200 under restricted role (got {dc_status})"
    );
    assert_ne!(dc_status, StatusCode::UNAUTHORIZED);
    assert_ne!(dc_status, StatusCode::INTERNAL_SERVER_ERROR);

    let badge_domain = format!("ac5-badge-{}.example.test", Uuid::new_v4().simple());
    let (badge_status, _) = http_get(&app, &format!("/badge/{badge_domain}/brand")).await;
    assert!(
        badge_status == StatusCode::GONE || badge_status == StatusCode::OK,
        "badge must return 200 or 410 under restricted role (got {badge_status})"
    );
    assert_ne!(badge_status, StatusCode::UNAUTHORIZED, "badge must not 401");
    assert_ne!(
        badge_status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "badge must not 500"
    );

    // Prove tenant data is NOT leaked: domain_k5 (seeded under org_a) must NOT
    // appear in the leaderboard under the restricted role (no app.org set means
    // RLS filters all tenant-scoped rows).
    let lb_json: serde_json::Value =
        serde_json::from_slice(&lb_body).expect("leaderboard must be valid JSON");
    let items = lb_json["items"]
        .as_array()
        .expect("leaderboard.items must be an array");
    let leaked = items
        .iter()
        .any(|e| e["domain"].as_str() == Some(domain_k5.as_str()));
    assert!(
        !leaked,
        "domain_k5 (seeded under org_a) must NOT appear in leaderboard under \
         restricted role — tenant citations leaked through RLS!"
    );

    // The profile for domain_k5 must be suppressed: without app.org, the RLS
    // filter makes citations invisible → contributor_count = 0 < K_FLOOR.
    let profile_json: serde_json::Value =
        serde_json::from_slice(&profile_body).expect("profile must be valid JSON");
    assert_eq!(
        profile_json["suppressed"],
        serde_json::Value::Bool(true),
        "domain_k5 profile must be suppressed under restricted role — \
         tenant citations leaked through RLS!"
    );

    // Cleanup.
    rls_pool.close().await;
    drop_role(&admin, &role).await;
    cleanup_org(&admin, org_a).await;
}

// ─────────────────────────────────────────────────────────────────────────────
// AC5b+AC5c — live-DB SQL-level: k-floor boundary + cross-org isolation
// ─────────────────────────────────────────────────────────────────────────────

/// AC5b + AC5c: k=4 must be suppressed, k=5 must pass the floor, and tenant
/// data from org_b must be invisible when querying under org_a scope.
///
/// The same SQL the `get_leaderboard` handler uses is run as a
/// NOSUPERUSER NOBYPASSRLS role with `app.org` set transaction-locally —
/// the same mechanism the API middleware uses for authenticated requests.
/// This proves the query is correct under full RLS enforcement.
#[tokio::test]
async fn k_floor_and_tenant_isolation_under_nosuperuser_nobypassrls() {
    let url = match std::env::var("DATABASE_URL") {
        Ok(u) => u,
        Err(_) => return, // no live DB — skip gracefully
    };

    let admin = PgPool::connect(&url).await.expect("admin connect");
    anseo_storage::Storage::from_pool(admin.clone())
        .migrate()
        .await
        .expect("migrate");

    // Two isolated test orgs.
    let org_a = create_org(&admin).await;
    let org_b = create_org(&admin).await;

    // Unique domains so this test does not collide with other concurrent runs.
    let domain_a = format!("k4.{}.example", Uuid::new_v4().simple());
    let domain_b = format!("k5.{}.example", Uuid::new_v4().simple());
    let domain_c = format!("k5orgb.{}.example", Uuid::new_v4().simple());

    // org_a: 4 distinct contributing projects for domain_a → below k≥5, suppressed.
    for _ in 0..4 {
        seed_contributor(&admin, org_a, &domain_a).await;
    }
    // org_a: 5 distinct contributing projects for domain_b → at the floor, shown.
    for _ in 0..5 {
        seed_contributor(&admin, org_a, &domain_b).await;
    }
    // org_b: 5 contributing projects for domain_c → isolated from org_a scope.
    for _ in 0..5 {
        seed_contributor(&admin, org_b, &domain_c).await;
    }

    // Create NOSUPERUSER NOBYPASSRLS login role.
    let (role, password) = create_rls_role(&admin).await;
    let opts = PgConnectOptions::from_str(&url)
        .expect("parse DATABASE_URL")
        .username(&role)
        .password(&password);
    let rls_pool = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .expect("connect as NOSUPERUSER NOBYPASSRLS role");

    let current_user: String = sqlx::query_scalar("SELECT current_user::text")
        .fetch_one(&rls_pool)
        .await
        .unwrap();
    assert_eq!(
        current_user, role,
        "must be connected as the restricted role"
    );

    // ── Run the leaderboard SQL under org_a scope ────────────────────────────
    //
    // `app.org` is set transaction-locally — the same mechanism the API
    // middleware uses for authenticated requests.
    let mut tx = rls_pool.begin().await.unwrap();

    sqlx::query("SELECT set_config('app.org', $1::text, true)")
        .bind(org_a.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();

    let rows = sqlx::query(
        r#"
        SELECT
            c.domain,
            SUM(c.frequency)::bigint  AS citation_count,
            COUNT(DISTINCT p.project_id)::bigint AS contributor_count
        FROM citations c
        JOIN prompt_runs pr ON pr.id = c.prompt_run_id
        JOIN prompts p     ON p.id  = pr.prompt_id
        GROUP BY c.domain
        ORDER BY citation_count DESC
        "#,
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();

    tx.commit().await.unwrap();

    // Extract contributor counts for the test domains.
    let count_for = |d: &str| {
        rows.iter()
            .find(|r| r.get::<String, _>("domain") == d)
            .map(|r| r.get::<i64, _>("contributor_count"))
    };

    // AC5b: boundary verification.
    assert_eq!(
        count_for(&domain_a),
        Some(4),
        "domain_a must show 4 contributors (below floor) in org_a scope"
    );
    assert_eq!(
        count_for(&domain_b),
        Some(5),
        "domain_b must show 5 contributors (at floor) in org_a scope"
    );

    // AC5c: tenant isolation — org_b's domain must be invisible under org_a scope.
    assert!(
        count_for(&domain_c).is_none(),
        "domain_c (org_b) must not appear when app.org = org_a"
    );

    // Apply the same K_FLOOR filter the handler uses and verify k=4 is suppressed.
    const K_FLOOR: i64 = 5;
    let shown: Vec<String> = rows
        .iter()
        .filter(|r| r.get::<i64, _>("contributor_count") >= K_FLOOR)
        .map(|r| r.get::<String, _>("domain"))
        .collect();
    let suppressed: Vec<String> = rows
        .iter()
        .filter(|r| r.get::<i64, _>("contributor_count") < K_FLOOR)
        .map(|r| r.get::<String, _>("domain"))
        .collect();

    assert!(
        shown.contains(&domain_b),
        "domain_b (k=5) must pass the k≥5 floor; shown={shown:?}"
    );
    assert!(
        suppressed.contains(&domain_a),
        "domain_a (k=4) must be suppressed by the k≥5 floor; suppressed={suppressed:?}"
    );

    // Cleanup.
    rls_pool.close().await;
    drop_role(&admin, &role).await;
    cleanup_org(&admin, org_a).await;
    cleanup_org(&admin, org_b).await;
}
