//! Story 69.1 — governed analytics over HTTP: auth, direct recipes, the
//! Analytics Agent, fair use, zero egress, BYOK plans and secret redaction.
//!
//! The 401 test runs offline; the `#[sqlx::test]` cases need Postgres.

#[path = "support/org_admin.rs"]
mod org_admin;

use std::io::Write;
use std::sync::{Arc, Mutex, OnceLock};

use anseo_api::analytics_agent::AnalyticsAgentConfig;
use anseo_api::{router, AppState};
use axum::body::{to_bytes, Body};
use axum::http::{HeaderMap, Request, StatusCode};
use axum::Router;
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

const BRAND: &str = "analytics-test-brand";
const OPERATOR_KEY: &str = "sk-canary-operator-1c9d44";
const BYOK_KEY: &str = "sk-canary-byok-8e02b7";
const MASTER_KEY_ENV: &str = "ANSEO_PROVIDER_KEY_MASTER_KEY";
const MASTER_KEY_B64: &str = "QkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkI=";

static VAULT_ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct FixedOrg(Uuid);

#[async_trait::async_trait]
impl anseo_core::access::CallerResolver for FixedOrg {
    async fn resolve(
        &self,
        _scope: &anseo_core::access::AuthScope,
        _parts: &axum::http::request::Parts,
    ) -> Result<Option<anseo_core::access::CallerContext>, anseo_core::access::ResolveError> {
        Ok(Some(anseo_core::access::CallerContext {
            org_id: self.0,
            operator_id: None,
        }))
    }
}

#[derive(Clone)]
struct SharedLogWriter(Arc<Mutex<Vec<u8>>>);

impl Write for SharedLogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

static GLOBAL_LOGS: OnceLock<Arc<Mutex<Vec<u8>>>> = OnceLock::new();

struct Logs {
    buf: Arc<Mutex<Vec<u8>>>,
    start: usize,
}

impl Logs {
    /// Capture everything logged across all Tokio worker threads from this point on.
    fn capture() -> (Self, ()) {
        let buf = GLOBAL_LOGS
            .get_or_init(|| {
                let buf = Arc::new(Mutex::new(Vec::new()));
                let writer = SharedLogWriter(buf.clone());
                let _ = tracing::subscriber::set_global_default(
                    tracing_subscriber::fmt()
                        .with_max_level(tracing::Level::TRACE)
                        .with_ansi(false)
                        .with_writer(move || writer.clone())
                        .finish(),
                );
                buf
            })
            .clone();
        let start = buf.lock().unwrap().len();
        (Self { buf, start }, ())
    }

    fn text(&self) -> String {
        let guard = self.buf.lock().unwrap();
        String::from_utf8_lossy(&guard[self.start..]).into_owned()
    }
}

fn assert_no_secret(label: &str, haystack: &str) {
    for secret in [OPERATOR_KEY, BYOK_KEY] {
        assert!(!haystack.contains(secret), "{label} leaked a key");
    }
}

fn config(server: &MockServer) -> AnalyticsAgentConfig {
    let url = format!("{}/v1", server.uri());
    AnalyticsAgentConfig::from_lookup(|name| match name {
        "ANSEO_ANALYTICS_LLM_BASE_URL" => Some(url.clone()),
        "ANSEO_ANALYTICS_LLM_API_KEY" => Some(OPERATOR_KEY.into()),
        "ANSEO_ANALYTICS_LLM_MODEL" => Some("open-weight".into()),
        _ => None,
    })
    .with_test_loopback_endpoints()
}

/// Organization, brand (matching the `x-anseo-project` header) and API key.
async fn seed(pool: &PgPool) -> Uuid {
    let org: Uuid =
        sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ($1, $1) RETURNING id")
            .bind(format!("ana-{}", Uuid::new_v4().simple()))
            .fetch_one(pool)
            .await
            .expect("org");
    let project = Uuid::from_u128(anseo_core::project_id_for_name(BRAND).into_ulid().0);
    // The real write path stamps both ownership columns.
    anseo_storage::Storage::from_pool(pool.clone())
        .projects()
        .insert(&anseo_storage::models::ProjectRow {
            id: anseo_core::project_id_for_name(BRAND),
            name: BRAND.into(),
            organization_id: Some(org),
            tenant_id: None,
            created_at: chrono::Utc::now(),
        })
        .await
        .expect("project");
    let key = org_admin::PROJECT_KEY;
    anseo_storage::Storage::from_pool(pool.clone())
        .api_keys()
        .insert(
            anseo_core::ProjectId::from_ulid(ulid::Ulid::from_bytes(*project.as_bytes())),
            BRAND,
            &anseo_core::api_key::sha256_hex(key),
            &key[6..14],
        )
        .await
        .expect("api key");
    org
}

async fn entitle(pool: &PgPool, org: Uuid, plan: &str) {
    sqlx::query(
        "INSERT INTO org_entitlements (org_id, plan, seat_count) VALUES ($1, $2, 1) \
         ON CONFLICT (org_id) DO UPDATE SET plan = EXCLUDED.plan",
    )
    .bind(org)
    .bind(plan)
    .execute(pool)
    .await
    .expect("entitlement");
}

fn app(pool: PgPool, org: Uuid, config: AnalyticsAgentConfig) -> Router {
    let project = anseo_core::project_id_for_name(BRAND);
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    anseo_core::forbid_keyring();
    router(
        AppState::new(
            Arc::new(anseo_storage::Storage::from_pool(pool)),
            project,
            events,
            Arc::new(BRAND.to_string()),
        )
        .with_caller_resolver(Arc::new(FixedOrg(org)))
        .with_analytics_agent(Arc::new(config)),
    )
}

async fn call(
    app: &Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, HeaderMap, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header("x-anseo-api-key", org_admin::PROJECT_KEY)
        .header("x-anseo-project", BRAND);
    let body = match body {
        Some(value) => {
            request = request.header("content-type", "application/json");
            Body::from(value.to_string())
        }
        None => Body::empty(),
    };
    let response = app
        .clone()
        .oneshot(request.body(body).expect("request"))
        .await
        .expect("infallible");
    let (status, headers) = (response.status(), response.headers().clone());
    let bytes = to_bytes(response.into_body(), 1 << 20).await.expect("body");
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, headers, json)
}

async fn ask(app: &Router) -> (StatusCode, HeaderMap, Value) {
    call(
        app,
        "POST",
        "/v1/analytics/ask",
        Some(json!({"question": "how do we compare to competitors?"})),
    )
    .await
}

fn reply(message: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({"choices": [{"message": message}]}))
}

async fn answering_server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(reply(json!({"role": "assistant", "content": "ok"})))
        .mount(&server)
        .await;
    server
}

async fn request_count(server: &MockServer) -> usize {
    server.received_requests().await.expect("recording").len()
}

#[tokio::test]
async fn unauthenticated_requests_are_401() {
    let app = org_admin::offline_router();
    for (verb, uri) in [
        ("POST", "/v1/analytics/ask"),
        ("POST", "/api/v1/analytics/ask"),
        ("GET", "/v1/analytics/recipes"),
        ("GET", "/api/v1/analytics/metrics"),
        ("GET", "/v1/analytics/byok"),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(verb)
                    .uri(uri)
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("infallible");
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{verb} {uri}");
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn direct_recipes_work_without_an_llm_or_credits(pool: PgPool) {
    let org = seed(&pool).await;
    let app = app(pool.clone(), org, AnalyticsAgentConfig::default());

    for prefix in ["/v1", "/api/v1"] {
        let (status, _, body) = call(
            &app,
            "GET",
            &format!("{prefix}/analytics/recipes?query=citation%20drop"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["recipes"][0]["recipe_id"], "citation_drop_diagnostics");
    }
    let run = "/v1/analytics/recipes/citation_drop_diagnostics/run";
    let (status, _, body) = call(&app, "POST", run, Some(json!({"parameters": {}}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["missing_parameters"], json!(["window_days"]));

    let (status, _, body) = call(
        &app,
        "POST",
        run,
        Some(json!({"parameters": {"window_days": 7, "brand_id": Uuid::new_v4()}})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    let (status, _, body) = call(
        &app,
        "POST",
        run,
        Some(json!({"parameters": {"window_days": 7}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "empty");

    let (status, _, body) = ask(&app).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["error"], "analytics_llm_unavailable");

    let ledger: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM credit_ledger")
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(ledger, 0);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn ask_runs_a_recipe_and_charges_nothing(pool: PgPool) {
    let org = seed(&pool).await;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(reply(
            json!({"role": "assistant", "content": null, "tool_calls": [{
            "id": "call_1", "type": "function", "function": {
                "name": "run_recipe",
                "arguments": "{\"recipe_id\":\"provider_sov_comparison\",\"parameters\":{}}"
            }}]}),
        ))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(reply(
            json!({"role": "assistant", "content": "No runs yet."}),
        ))
        .mount(&server)
        .await;
    let app = app(pool.clone(), org, config(&server));

    let (status, _, body) = ask(&app).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["answer"], "No runs yet.");
    assert_eq!(body["widget"]["recipe_id"], "provider_sov_comparison");
    assert!(body["lineage"].is_object());
    assert_eq!(body["credits_charged"], 0);
    assert_eq!(body["fair_use"]["remaining"], 59);
    let brand = body["widget"]["parameters"]["brand_id"]
        .as_str()
        .expect("brand id")
        .to_string();
    for request in server.received_requests().await.expect("recording") {
        let sent = String::from_utf8_lossy(&request.body).into_owned();
        assert_no_secret("LLM request body", &sent);
        assert!(!sent.contains(&brand), "identifiers are not sent");
    }
    assert_no_secret("response", &body.to_string());

    let ledger: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM credit_ledger")
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(ledger, 0);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn concurrent_questions_cannot_exceed_the_cap(pool: PgPool) {
    let org = seed(&pool).await;
    let server = answering_server().await;
    let mut limited = config(&server);
    limited.hourly_limit = 2;
    let app = app(pool.clone(), org, limited);

    let results = tokio::join!(ask(&app), ask(&app), ask(&app), ask(&app), ask(&app));
    let results = [results.0, results.1, results.2, results.3, results.4];
    let admitted = results.iter().filter(|r| r.0 == StatusCode::OK).count();
    assert_eq!(admitted, 2);
    assert_eq!(
        request_count(&server).await,
        2,
        "rejected calls reach no LLM"
    );
    for (status, headers, body) in &results {
        if *status != StatusCode::OK {
            assert_eq!(*status, StatusCode::TOO_MANY_REQUESTS);
            assert!(headers.contains_key("retry-after"));
            assert_eq!(body["error"], "analytics_fair_use_limit_exceeded");
            assert_eq!(body["credits_charged"], 0);
        }
    }

    // Another organization keeps its own allowance.
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO organizations (slug, name) VALUES ('other-org', 'other-org') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .expect("org");
    let state = anseo_storage::Storage::from_pool(pool.clone())
        .analytics_agent()
        .admit(other, 2, 500)
        .await
        .expect("admit");
    assert!(state.admitted);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_dedicated_tenant_never_reaches_another_endpoint(pool: PgPool) {
    let org = seed(&pool).await;
    let shared = answering_server().await;
    let dedicated = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&dedicated)
        .await;
    let url = format!("{}/v1", dedicated.uri());
    let raw =
        json!({ org.to_string(): {"base_url": url, "api_key": BYOK_KEY, "model": "private"} })
            .to_string();
    let mut settings = config(&shared);
    settings.zero_egress = AnalyticsAgentConfig::from_lookup(|name| {
        (name == "ANSEO_ANALYTICS_ZERO_EGRESS_TENANTS").then(|| raw.clone())
    })
    .zero_egress;
    let app = app(pool, org, settings);

    let (status, _, body) = ask(&app).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{status} {body}");
    assert_eq!(request_count(&shared).await, 0);
    assert!(request_count(&dedicated).await >= 1);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn byok_is_agency_and_enterprise_only_and_never_reveals_the_key(pool: PgPool) {
    let _env = VAULT_ENV.lock().await;
    std::env::set_var(MASTER_KEY_ENV, MASTER_KEY_B64);
    let (logs, _guard) = Logs::capture();
    let org = seed(&pool).await;
    let managed = answering_server().await;
    let customer = answering_server().await;
    let app = app(pool.clone(), org, config(&managed));
    let save =
        json!({"base_url": format!("{}/v1", customer.uri()), "api_key": BYOK_KEY, "model": "own"});
    let mut responses = String::new();

    // Missing entitlement row (no plan) must also be denied with 403.
    for plan in [None, Some("free"), Some("starter"), Some("pro")] {
        if let Some(plan) = plan {
            entitle(&pool, org, plan).await;
        }
        for (verb, body) in [
            ("POST", Some(save.clone())),
            ("GET", None),
            ("DELETE", None),
        ] {
            let (status, _, body) = call(&app, verb, "/v1/analytics/byok", body).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{plan:?} {verb}");
            assert_eq!(body["error"], "byok_requires_agency_or_enterprise");
            responses.push_str(&body.to_string());
        }
    }

    entitle(&pool, org, "agency").await;
    let unsafe_endpoint =
        json!({"base_url": "https://169.254.169.254/v1", "api_key": BYOK_KEY, "model": "own"});
    let (status, _, body) = call(&app, "POST", "/v1/analytics/byok", Some(unsafe_endpoint)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    responses.push_str(&body.to_string());

    let (status, _, body) = call(&app, "POST", "/v1/analytics/byok", Some(save)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["configured"], true);
    responses.push_str(&body.to_string());
    let stored: Vec<u8> = sqlx::query_scalar(
        "SELECT ciphertext FROM org_provider_keys WHERE org_id = $1 AND provider = 'analytics_llm'",
    )
    .bind(org)
    .fetch_one(&pool)
    .await
    .expect("ciphertext");
    assert!(!String::from_utf8_lossy(&stored).contains(BYOK_KEY));

    let (status, _, body) = ask(&app).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    responses.push_str(&body.to_string());
    assert_eq!(request_count(&customer).await, 1);
    assert_eq!(request_count(&managed).await, 0);

    // Downgraded: refused, with no silent fallback to the managed endpoint.
    entitle(&pool, org, "pro").await;
    let (status, _, body) = ask(&app).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"], "byok_requires_agency_or_enterprise");
    responses.push_str(&body.to_string());
    assert_eq!(request_count(&customer).await, 1);
    assert_eq!(request_count(&managed).await, 0);

    let (status, _, body) =
        call(&app, "POST", "/v1/analytics/byok/use-managed-default", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    responses.push_str(&body.to_string());
    let (status, _, body) = ask(&app).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    responses.push_str(&body.to_string());
    assert_eq!(request_count(&managed).await, 1);

    for server in [&managed, &customer] {
        for request in server.received_requests().await.expect("recording") {
            assert_no_secret("LLM request body", &String::from_utf8_lossy(&request.body));
        }
    }
    assert_no_secret("API responses", &responses);
    assert_no_secret("logs", &logs.text());
}

// ---------------------------------------------------------------------------
// Organization roles
// ---------------------------------------------------------------------------

struct FixedCaller(anseo_core::access::CallerContext);

#[async_trait::async_trait]
impl anseo_core::access::CallerResolver for FixedCaller {
    async fn resolve(
        &self,
        _scope: &anseo_core::access::AuthScope,
        _parts: &axum::http::request::Parts,
    ) -> Result<Option<anseo_core::access::CallerContext>, anseo_core::access::ResolveError> {
        Ok(Some(self.0))
    }
}

fn brand_uuid() -> Uuid {
    Uuid::from_u128(anseo_core::project_id_for_name(BRAND).into_ulid().0)
}

/// A member of `org` with `role`, behind the storage-backed access policy.
async fn member_app(
    pool: &PgPool,
    org: Uuid,
    role: &str,
    brand_grant: bool,
    config: AnalyticsAgentConfig,
) -> Router {
    let operator: Uuid =
        sqlx::query_scalar("INSERT INTO operators (login) VALUES ($1) RETURNING id")
            .bind(format!("{role}-{}", Uuid::new_v4().simple()))
            .fetch_one(pool)
            .await
            .expect("operator");
    sqlx::query(
        "INSERT INTO operator_org_roles (operator_id, org_id, role) VALUES ($1, $2, $3::org_role)",
    )
    .bind(operator)
    .bind(org)
    .bind(role)
    .execute(pool)
    .await
    .expect("role");
    if brand_grant {
        sqlx::query(
            "INSERT INTO brand_grants (operator_id, project_id, org_id) VALUES ($1, $2, $3)",
        )
        .bind(operator)
        .bind(brand_uuid())
        .bind(org)
        .execute(pool)
        .await
        .expect("grant");
    }
    let storage = Arc::new(anseo_storage::Storage::from_pool(pool.clone()));
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    anseo_core::forbid_keyring();
    router(
        AppState::new(
            storage.clone(),
            anseo_core::project_id_for_name(BRAND),
            events,
            Arc::new(BRAND.to_string()),
        )
        .with_policy(Arc::new(anseo_authz::policy::StoragePolicy::new(storage)))
        .with_caller_resolver(Arc::new(FixedCaller(anseo_core::access::CallerContext {
            org_id: org,
            operator_id: Some(operator),
        })))
        .with_analytics_agent(Arc::new(config)),
    )
}

/// A model that runs `recipe` once, then answers.
async fn recipe_server(recipe: &str) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(reply(
            json!({"role": "assistant", "content": null, "tool_calls": [{
            "id": "call_1", "type": "function", "function": {
                "name": "run_recipe",
                "arguments": json!({"recipe_id": recipe, "parameters": {}}).to_string()
            }}]}),
        ))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(reply(json!({"role": "assistant", "content": "done"})))
        .mount(&server)
        .await;
    server
}

const CREDIT_RECIPE: &str = "credit_burn_and_margin_forecast";
const BRAND_RECIPE: &str = "provider_sov_comparison";

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn viewer_and_billing_can_call_the_governed_analytics_routes(pool: PgPool) {
    let org = seed(&pool).await;
    for (role, brand_grant) in [("viewer", true), ("viewer", false), ("billing", false)] {
        let app = member_app(
            &pool,
            org,
            role,
            brand_grant,
            AnalyticsAgentConfig::default(),
        )
        .await;
        let who = format!("{role} grant={brand_grant}");

        for prefix in ["/v1", "/api/v1"] {
            for path in [
                "/analytics/recipes".to_string(),
                format!("/analytics/recipes/{BRAND_RECIPE}"),
                "/analytics/metrics".to_string(),
            ] {
                let (status, _, body) = call(&app, "GET", &format!("{prefix}{path}"), None).await;
                assert_eq!(status, StatusCode::OK, "{who} {prefix}{path}: {body}");
            }
        }

        // Brand data still follows the brand-grant policy.
        let run = format!("/v1/analytics/recipes/{BRAND_RECIPE}/run");
        let (status, _, body) = call(&app, "POST", &run, Some(json!({"parameters": {}}))).await;
        let server = recipe_server(BRAND_RECIPE).await;
        let asking = member_app(&pool, org, role, brand_grant, config(&server)).await;
        let (ask_status, _, answer) = ask(&asking).await;
        assert_eq!(ask_status, StatusCode::OK, "{who}: {answer}");
        if brand_grant {
            assert_eq!(status, StatusCode::OK, "{who}: {body}");
            assert_eq!(answer["widget"]["recipe_id"], BRAND_RECIPE, "{who}");
        } else {
            assert_eq!(status, StatusCode::FORBIDDEN, "{who}: {body}");
            assert_eq!(body["error"], "brand_forbidden");
            assert_eq!(answer["widget"], Value::Null, "{who}: {answer}");
            let (status, _, body) = call(
                &app,
                "POST",
                &run,
                Some(json!({"parameters": {"brand_id": brand_uuid()}})),
            )
            .await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{who}: {body}");
        }
    }
}

// ---------------------------------------------------------------------------
// Cross-organization identifiers over HTTP
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn another_organizations_brand_and_domain_are_404(pool: PgPool) {
    let org = seed(&pool).await;
    sqlx::query("UPDATE projects SET site_url = 'https://mine.example' WHERE id = $1")
        .bind(brand_uuid())
        .execute(&pool)
        .await
        .expect("site");
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO organizations (slug, name) VALUES ('rival-org', 'rival-org') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .expect("org");
    let rival_brand = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO projects (id, name, organization_id, org_id, site_url) \
         VALUES ($1, 'rival-brand', $2, $2, 'https://rival.example')",
    )
    .bind(rival_brand)
    .bind(other)
    .execute(&pool)
    .await
    .expect("rival project");
    let app = app(pool.clone(), org, AnalyticsAgentConfig::default());

    let (status, _, body) = call(
        &app,
        "POST",
        &format!("/v1/analytics/recipes/{BRAND_RECIPE}/run"),
        Some(json!({"parameters": {"brand_id": rival_brand}})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "brand_not_found");

    let run = "/v1/analytics/recipes/readiness_vs_citation_correlation/run";
    let domain = |d: &str| Some(json!({"parameters": {"domain": d}}));
    let (status, _, body) = call(&app, "POST", run, domain("mine.example")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _, body) = call(&app, "POST", run, domain("rival.example")).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "domain_not_found");

    let payload = "' OR '1'='1'; DROP TABLE projects; --";
    let (status, _, body) = call(&app, "POST", run, domain(payload)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(!body.to_string().contains("DROP TABLE"));
    let projects: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM projects")
        .fetch_one(&pool)
        .await
        .expect("count");
    assert_eq!(projects, 2);
}

/// The apex / www parity recipe refuses a result over the row limit instead of
/// returning a cut one; the `domain` parameter narrows it.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_parity_result_over_the_row_limit_is_refused_not_cut(pool: PgPool) {
    let org = seed(&pool).await;
    for target in ["https://first.example", "https://second.example"] {
        sqlx::query(
            "INSERT INTO audit_runs (id, project_id, target, overall_score, pages_crawled, \
             report, created_at, org_id) VALUES ($1, $2, $3, 50, 1, '{}'::jsonb, now(), $4)",
        )
        .bind(Uuid::new_v4())
        .bind(brand_uuid())
        .bind(target)
        .bind(org)
        .execute(&pool)
        .await
        .expect("audit");
    }
    let mut config = AnalyticsAgentConfig::default();
    config.engine.row_cap = 1;
    let app = app(pool.clone(), org, config);
    let run = "/v1/analytics/recipes/apex_www_parity_evidence/run";

    let (status, _, body) = call(&app, "POST", run, Some(json!({"parameters": {}}))).await;
    assert_row_limit_refusal(status, &body);
    assert!(body.get("table").is_none(), "{body}");

    let (status, _, body) = call(
        &app,
        "POST",
        run,
        Some(json!({"parameters": {"domain": "second.example"}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["provenance"]["truncated"], false, "{body}");
    let rows = body["table"]["rows"].as_array().expect("rows");
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0][0], "second.example", "{body}");
}

/// The refusal is the caller's to fix: 422, the code, and a message that
/// names the date range and only parameters the parity recipe has.
fn assert_row_limit_refusal(status: StatusCode, body: &Value) {
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"], "recipe_row_limit", "{body}");
    let message = body["message"].as_str().expect("message");
    for named in ["date range", "`window_days`", "`domain`"] {
        assert!(message.contains(named), "{named} is missing: {message}");
    }
    assert!(!message.contains("providers"), "{message}");
    let mut fields: Vec<&str> = body
        .as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect();
    fields.sort_unstable();
    assert_eq!(fields, ["error", "message"], "{body}");
}

/// The agent answers a question whose recipe result is over the row limit
/// with the same refusal as the run route, not with an outage.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_question_whose_result_is_over_the_row_limit_is_refused_as_422(pool: PgPool) {
    let org = seed(&pool).await;
    for target in ["https://first.example", "https://second.example"] {
        sqlx::query(
            "INSERT INTO audit_runs (id, project_id, target, overall_score, pages_crawled, \
             report, created_at, org_id) VALUES ($1, $2, $3, 50, 1, '{}'::jsonb, now(), $4)",
        )
        .bind(Uuid::new_v4())
        .bind(brand_uuid())
        .bind(target)
        .bind(org)
        .execute(&pool)
        .await
        .expect("audit");
    }
    let server = recipe_server("apex_www_parity_evidence").await;
    let mut config = config(&server);
    config.engine.row_cap = 1;
    let app = app(pool.clone(), org, config);

    let (status, _, body) = ask(&app).await;
    assert_row_limit_refusal(status, &body);
    // The question ends at the refusal: the model is not asked again.
    assert_eq!(request_count(&server).await, 1);
}

// ---------------------------------------------------------------------------
// BYOK: failure paths, isolation, Enterprise and zero egress
// ---------------------------------------------------------------------------

const DEDICATED_KEY: &str = "sk-canary-dedicated-55ab19";

fn byok_body(customer: &MockServer) -> Value {
    json!({"base_url": format!("{}/v1", customer.uri()), "api_key": BYOK_KEY, "model": "own"})
}

async fn configure_byok(app: &Router, customer: &MockServer) -> Value {
    let (status, _, body) =
        call(app, "POST", "/v1/analytics/byok", Some(byok_body(customer))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn byok_base_url_with_a_nul_character_is_rejected(pool: PgPool) {
    let _env = VAULT_ENV.lock().await;
    std::env::set_var(MASTER_KEY_ENV, MASTER_KEY_B64);
    let org = seed(&pool).await;
    let managed = answering_server().await;
    let customer = answering_server().await;
    let app = app(pool.clone(), org, config(&managed));
    entitle(&pool, org, "agency").await;
    let body = json!({
        "base_url": format!("{}/v1\u{0}", customer.uri()),
        "api_key": BYOK_KEY,
        "model": "own"
    });
    let (status, _, body) = call(&app, "POST", "/v1/analytics/byok", Some(body)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "invalid_endpoint", "{body}");
    assert!(
        body["message"].as_str().is_some_and(|m| !m.is_empty()),
        "{body}"
    );
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn byok_failures_never_leak_a_key(pool: PgPool) {
    let _env = VAULT_ENV.lock().await;
    std::env::set_var(MASTER_KEY_ENV, MASTER_KEY_B64);
    let (logs, _guard) = Logs::capture();
    let org = seed(&pool).await;
    entitle(&pool, org, "agency").await;
    let managed = answering_server().await;
    let customer = MockServer::start().await;
    let healthy = app(pool.clone(), org, config(&managed));
    let mut responses = configure_byok(&healthy, &customer).await.to_string();

    // Upstream 500 whose body echoes both keys.
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(500).set_body_string(format!("boom {BYOK_KEY} {OPERATOR_KEY}")),
        )
        .mount(&customer)
        .await;
    let (status, headers, body) = ask(&healthy).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert_eq!(body["error"], "analytics_llm_error");
    responses.push_str(&format!("{headers:?}{body}"));
    assert_eq!(
        request_count(&customer).await,
        2,
        "one retry, same endpoint"
    );

    // Upstream timeout.
    customer.reset().await;
    Mock::given(method("POST"))
        .respond_with(
            reply(json!({"role": "assistant", "content": "late"}))
                .set_delay(std::time::Duration::from_secs(5)),
        )
        .mount(&customer)
        .await;
    let mut impatient = config(&managed);
    impatient.timeout = std::time::Duration::from_millis(300);
    let (status, headers, body) = ask(&app(pool.clone(), org, impatient)).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["error"], "analytics_llm_unavailable");
    responses.push_str(&format!("{headers:?}{body}"));

    // The stored key can no longer be decrypted.
    customer.reset().await;
    let corrupted = sqlx::query(
        "UPDATE org_provider_keys \
         SET ciphertext = set_byte(ciphertext, 0, (get_byte(ciphertext, 0) + 1) % 256) \
         WHERE org_id = $1 AND provider = 'analytics_llm'",
    )
    .bind(org)
    .execute(&pool)
    .await
    .expect("corrupt");
    assert_eq!(corrupted.rows_affected(), 1);
    let (status, headers, body) = ask(&healthy).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["error"], "analytics_llm_unavailable");
    responses.push_str(&format!("{headers:?}{body}"));
    assert_eq!(request_count(&customer).await, 0);

    assert_eq!(request_count(&managed).await, 0, "no fallback on failure");
    assert_no_secret("API responses", &responses);
    let logs = logs.text();
    for event in [
        "analytics_agent.ask_failed",
        "analytics_agent.byok_decrypt_failed",
    ] {
        assert!(logs.contains(event), "log capture is active: {event}");
    }
    assert_no_secret("logs", &logs);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn another_organization_cannot_read_delete_or_use_a_byok_configuration(pool: PgPool) {
    let _env = VAULT_ENV.lock().await;
    std::env::set_var(MASTER_KEY_ENV, MASTER_KEY_B64);
    let org_a = seed(&pool).await;
    let org_b: Uuid = sqlx::query_scalar(
        "INSERT INTO organizations (slug, name) VALUES ('org-b', 'org-b') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .expect("org");
    entitle(&pool, org_a, "agency").await;
    entitle(&pool, org_b, "agency").await;
    let managed = answering_server().await;
    let customer = answering_server().await;
    let app_a = app(pool.clone(), org_a, config(&managed));
    let app_b = app(pool.clone(), org_b, config(&managed));
    configure_byok(&app_a, &customer).await;

    let (status, _, body) = call(&app_b, "GET", "/v1/analytics/byok", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"configured": false}));
    let (status, _, body) = call(&app_b, "DELETE", "/v1/analytics/byok", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, _, body) = call(
        &app_b,
        "POST",
        "/v1/analytics/byok/use-managed-default",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, _, body) = ask(&app_b).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(request_count(&customer).await, 0, "B must not use A's key");
    assert_eq!(request_count(&managed).await, 1);

    let (_, _, body) = call(&app_a, "GET", "/v1/analytics/byok", None).await;
    assert_eq!(body["configured"], true);
    assert_eq!(body["use_managed_default"], false);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn enterprise_byok_is_saved_read_back_and_used(pool: PgPool) {
    let _env = VAULT_ENV.lock().await;
    std::env::set_var(MASTER_KEY_ENV, MASTER_KEY_B64);
    let org = seed(&pool).await;
    entitle(&pool, org, "enterprise").await;
    let managed = answering_server().await;
    let customer = answering_server().await;
    let app = app(pool.clone(), org, config(&managed));

    let saved = configure_byok(&app, &customer).await;
    let (status, _, read) = call(&app, "GET", "/v1/analytics/byok", None).await;
    assert_eq!(status, StatusCode::OK, "{read}");
    assert_eq!(read["configured"], true);
    assert_eq!(read["model"], "own");
    assert_eq!(read["base_url"], format!("{}/v1", customer.uri()));
    assert_no_secret("metadata", &format!("{saved}{read}"));

    let (status, _, body) = ask(&app).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_no_secret("response", &body.to_string());
    let sent = customer.received_requests().await.expect("recording");
    assert_eq!(sent.len(), 1);
    assert_eq!(
        sent[0].headers.get("authorization").map(|v| v.as_bytes()),
        Some(format!("Bearer {BYOK_KEY}").as_bytes())
    );
    assert_eq!(request_count(&managed).await, 0);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_dedicated_tenant_with_byok_only_uses_its_dedicated_endpoint(pool: PgPool) {
    let _env = VAULT_ENV.lock().await;
    std::env::set_var(MASTER_KEY_ENV, MASTER_KEY_B64);
    let org = seed(&pool).await;
    entitle(&pool, org, "enterprise").await;
    let managed = answering_server().await;
    let customer = answering_server().await;
    let dedicated = answering_server().await;
    configure_byok(&app(pool.clone(), org, config(&managed)), &customer).await;

    let raw = json!({ org.to_string(): {
        "base_url": format!("{}/v1", dedicated.uri()),
        "api_key": DEDICATED_KEY,
        "model": "private"
    }})
    .to_string();
    let mut settings = config(&managed);
    settings.zero_egress = AnalyticsAgentConfig::from_lookup(|name| {
        (name == "ANSEO_ANALYTICS_ZERO_EGRESS_TENANTS").then(|| raw.clone())
    })
    .zero_egress;
    let app = app(pool, org, settings);

    let (status, _, body) = ask(&app).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(request_count(&dedicated).await, 1);

    // And when the dedicated endpoint fails, nothing else is tried.
    dedicated.reset().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&dedicated)
        .await;
    let (status, _, failed) = ask(&app).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{failed}");
    assert!(!format!("{body}{failed}").contains(DEDICATED_KEY));
    assert_eq!(request_count(&customer).await, 0);
    assert_eq!(request_count(&managed).await, 0);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn credit_data_needs_billing_read_on_every_analytics_route(pool: PgPool) {
    let org = seed(&pool).await;
    for (role, allowed) in [
        ("owner", true),
        ("admin", true),
        ("billing", true),
        ("operator", false),
        ("viewer", false),
    ] {
        // A brand grant must not matter: the data is organization-wide.
        let server = recipe_server(CREDIT_RECIPE).await;
        let app = member_app(&pool, org, role, true, config(&server)).await;
        let expected = if allowed {
            StatusCode::OK
        } else {
            StatusCode::FORBIDDEN
        };

        let (status, _, body) = call(
            &app,
            "GET",
            &format!("/v1/analytics/recipes/{CREDIT_RECIPE}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{role}: {body}");
        assert_eq!(body["required_capability"], "billing:read");

        for prefix in ["/v1", "/api/v1"] {
            let (status, _, body) = call(
                &app,
                "POST",
                &format!("{prefix}/analytics/recipes/{CREDIT_RECIPE}/run"),
                Some(json!({"parameters": {}})),
            )
            .await;
            assert_eq!(status, expected, "{role} {prefix}: {body}");
            if allowed {
                assert_eq!(body["recipe_id"], CREDIT_RECIPE);
            } else {
                assert_eq!(body["error"], "auth_forbidden", "{role}");
            }
        }

        let (status, _, body) = ask(&app).await;
        assert_eq!(status, expected, "{role}: {body}");
        if allowed {
            assert_eq!(body["widget"]["recipe_id"], CREDIT_RECIPE, "{role}");
        } else {
            assert_eq!(body["error"], "auth_forbidden", "{role}");
            assert!(body.get("widget").is_none(), "{role}: {body}");
            assert_eq!(request_count(&server).await, 1, "{role}: nothing was run");
        }
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn analytics_error_bodies_include_error_schema_fields(pool: PgPool) {
    let org = seed(&pool).await;
    let app = app(pool.clone(), org, AnalyticsAgentConfig::default());
    let run = "/v1/analytics/recipes/citation_drop_diagnostics/run";
    let (status, _, body) = call(&app, "POST", run, Some(json!({"parameters": {}}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "invalid_parameters", "{body}");
    assert!(
        body["message"].as_str().is_some_and(|m| !m.is_empty()),
        "{body}"
    );

    let (status, _, query) = call(&app, "GET", "/v1/analytics/recipes?limit=nope", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
    assert!(query["error"].as_str().is_some(), "{query}");
    assert!(
        query["message"].as_str().is_some_and(|m| !m.is_empty()),
        "{query}"
    );
}
