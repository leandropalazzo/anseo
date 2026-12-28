//! Story 69.1 — governed analytics over HTTP: auth, direct recipes, the
//! Analytics Agent, fair use, zero egress, BYOK plans and secret redaction.
//!
//! The 401 test runs offline; the `#[sqlx::test]` cases need Postgres.

#[path = "support/org_admin.rs"]
mod org_admin;

use std::io::Write;
use std::sync::{Arc, Mutex};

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

#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl Write for Logs {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Logs {
    /// Capture everything logged on this thread while the guard lives.
    fn capture() -> (Self, tracing::subscriber::DefaultGuard) {
        let logs = Self::default();
        let writer = logs.clone();
        let guard = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_max_level(tracing::Level::TRACE)
                .with_ansi(false)
                .with_writer(move || writer.clone())
                .finish(),
        );
        (logs, guard)
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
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
    sqlx::query("INSERT INTO projects (id, name, organization_id, org_id) VALUES ($1, $2, $3, $3)")
        .bind(project)
        .bind(BRAND)
        .bind(org)
        .execute(pool)
        .await
        .expect("project");
    let key = org_admin::PROJECT_KEY;
    anseo_storage::Storage::from_pool(pool.clone())
        .api_keys()
        .insert(
            anseo_core::ProjectId::from_ulid(ulid::Ulid::from_bytes(*project.as_bytes())),
            BRAND,
            &anseo_core::api_key::sha256_hex(key),
            &key[5..13],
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
    assert!(
        status == StatusCode::BAD_GATEWAY || status == StatusCode::SERVICE_UNAVAILABLE,
        "{status} {body}"
    );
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
