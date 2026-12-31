//! Story 69.1 — the analytics tools pass the REST responses through verbatim:
//! path mapping against an echo server, then parity with the real API router.

use anseo_mcp::error::McpToolError;
use anseo_mcp::http_client::ApiClient;
use anseo_mcp::tools::registry;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::{Json, Router};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// Echo method, path, query and body; `/missing` answers 404.
async fn echo(request: Request) -> (StatusCode, Json<Value>) {
    let method = request.method().to_string();
    let path = request.uri().path().to_string();
    let query = request.uri().query().unwrap_or_default().to_string();
    let bytes = axum::body::to_bytes(request.into_body(), 1 << 16)
        .await
        .expect("body");
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    if path.ends_with("/missing") {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "recipe_not_found"})),
        );
    }
    (
        StatusCode::OK,
        Json(json!({"method": method, "path": path, "query": query, "body": body})),
    )
}

#[allow(clippy::result_large_err)]
fn call(api: &ApiClient, name: &str, args: Value) -> Result<Value, McpToolError> {
    registry()
        .into_iter()
        .find(|t| t.name() == name)
        .expect("registered tool")
        .call(args, api)
}

#[tokio::test(flavor = "multi_thread")]
async fn tools_map_to_the_rest_routes() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let address = listener.local_addr().expect("address");
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(echo))
            .await
            .expect("serve");
    });
    let api = ApiClient::new(format!("http://{address}"), "k".into(), "p".into()).expect("client");

    let out = call(
        &api,
        "search_recipes",
        json!({"query": "citation drop", "limit": 2}),
    )
    .expect("search");
    assert_eq!(out["path"], "/v1/analytics/recipes");
    assert_eq!(out["query"], "query=citation+drop&limit=2");

    let out = call(
        &api,
        "get_recipe",
        json!({"recipe_id": "claim_fact_check_gaps"}),
    )
    .expect("get");
    assert_eq!(out["path"], "/v1/analytics/recipes/claim_fact_check_gaps");

    let out = call(
        &api,
        "run_recipe",
        json!({"recipe_id": "provider_sov_comparison", "parameters": {"window_days": 7}}),
    )
    .expect("run");
    assert_eq!(out["method"], "POST");
    assert_eq!(
        out["path"],
        "/v1/analytics/recipes/provider_sov_comparison/run"
    );
    assert_eq!(out["body"], json!({"parameters": {"window_days": 7}}));

    let out = call(&api, "list_metrics", json!({})).expect("metrics");
    assert_eq!(out["path"], "/v1/analytics/metrics");

    assert!(call(&api, "get_recipe", json!({"recipe_id": "../orgs"})).is_err());
    assert!(call(
        &api,
        "run_recipe",
        json!({"recipe_id": "x", "sql": "select 1"})
    )
    .is_err());
    assert!(matches!(
        call(&api, "get_recipe", json!({"recipe_id": "missing"})),
        Err(McpToolError::Upstream(_))
    ));
}

// ---------------------------------------------------------------------------
// Contract parity with the real REST API (needs Postgres)
// ---------------------------------------------------------------------------

const BRAND: &str = "mcp-parity-brand";

/// Run a tool off the async threads, as the server does.
async fn tool(
    api: &ApiClient,
    name: &'static str,
    args: Value,
) -> Result<Value, Box<McpToolError>> {
    let api = api.clone();
    tokio::task::spawn_blocking(move || call(&api, name, args).map_err(Box::new))
        .await
        .expect("join")
}

/// The same request without MCP in between.
async fn rest(request: reqwest::RequestBuilder, key: &str) -> (u16, Value) {
    let response = request
        .header("X-Anseo-API-Key", key)
        .header("X-Anseo-Project", BRAND)
        .send()
        .await
        .expect("send");
    let status = response.status().as_u16();
    (status, response.json().await.expect("JSON body"))
}

/// `executed_at` is the only field allowed to differ between two runs.
fn without_executed_at(mut value: Value) -> Value {
    if let Some(provenance) = value.get_mut("provenance").and_then(Value::as_object_mut) {
        assert!(provenance.remove("executed_at").is_some());
    }
    value
}

/// An organization-bound brand with one successful run.
async fn seed(pool: &PgPool) -> String {
    let org: Uuid = sqlx::query_scalar(
        "INSERT INTO organizations (slug, name) VALUES ('mcp-parity', 'mcp-parity') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .expect("org");
    let project_id = anseo_core::project_id_for_name(BRAND);
    let project = Uuid::from_bytes(project_id.into_ulid().to_bytes());
    let (prompt, run) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query("INSERT INTO projects (id, name, organization_id, org_id) VALUES ($1, $2, $3, $3)")
        .bind(project)
        .bind(BRAND)
        .bind(org)
        .execute(pool)
        .await
        .expect("project");
    sqlx::query(
        "INSERT INTO prompts (id, project_id, name, text, org_id) \
         VALUES ($1, $2, 'best', 'best?', $3)",
    )
    .bind(prompt)
    .bind(project)
    .bind(org)
    .execute(pool)
    .await
    .expect("prompt");
    sqlx::query(
        "INSERT INTO prompt_runs (id, prompt_id, provider, provider_model_version, started_at, \
         finished_at, status, org_id) VALUES ($1, $2, 'openai', 'v1', now() - interval '1 day', \
         now() - interval '1 day', 'ok', $3)",
    )
    .bind(run)
    .bind(prompt)
    .bind(org)
    .execute(pool)
    .await
    .expect("run");
    for (rank, entity) in [BRAND, "Globex"].into_iter().enumerate() {
        sqlx::query(
            "INSERT INTO mentions (id, prompt_run_id, entity, char_offset, rank, matched_text, org_id) \
             VALUES ($1, $2, $3, 0, $4, $3, (SELECT org_id FROM prompt_runs WHERE id = $2))",
        )
        .bind(Uuid::new_v4())
        .bind(run)
        .bind(entity)
        .bind(rank as i32 + 1)
        .execute(pool)
        .await
        .expect("mention");
    }
    let key = anseo_core::api_key::generate();
    anseo_storage::repositories::api_keys::ApiKeyRepo::new(pool)
        .insert(project_id, "mcp-parity", &key.sha256_hash, "anseotst")
        .await
        .expect("key");
    key.plaintext
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn the_four_tools_return_exactly_what_the_real_api_returns(pool: PgPool) {
    let key = seed(&pool).await;
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    anseo_core::forbid_keyring();
    let app = anseo_api::router(anseo_api::AppState::new(
        std::sync::Arc::new(anseo_storage::Storage::from_pool(pool)),
        anseo_core::project_id_for_name(BRAND),
        events,
        std::sync::Arc::new(BRAND.to_string()),
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("address"));
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve");
    });
    let api = ApiClient::new(base.clone(), key.clone(), BRAND.into()).expect("client");
    let http = reqwest::Client::new();
    let url = |path: &str| format!("{base}/v1/analytics{path}");

    let mcp = tool(
        &api,
        "search_recipes",
        json!({"query": "citation drop", "limit": 2}),
    )
    .await
    .expect("search");
    let (status, direct) = rest(
        http.get(url("/recipes"))
            .query(&[("query", "citation drop"), ("limit", "2")]),
        &key,
    )
    .await;
    assert_eq!(status, 200, "{direct}");
    assert_eq!(mcp, direct);
    assert_eq!(mcp["recipes"][0]["recipe_id"], "citation_drop_diagnostics");

    let mcp = tool(
        &api,
        "get_recipe",
        json!({"recipe_id": "provider_sov_comparison"}),
    )
    .await
    .expect("get");
    let (status, direct) = rest(http.get(url("/recipes/provider_sov_comparison")), &key).await;
    assert_eq!(status, 200, "{direct}");
    assert_eq!(mcp, direct);

    let mcp = tool(
        &api,
        "run_recipe",
        json!({"recipe_id": "provider_sov_comparison", "parameters": {"window_days": 7}}),
    )
    .await
    .expect("run");
    let (status, direct) = rest(
        http.post(url("/recipes/provider_sov_comparison/run"))
            .json(&json!({"parameters": {"window_days": 7}})),
        &key,
    )
    .await;
    assert_eq!(status, 200, "{direct}");
    assert_eq!(mcp["status"], "ok", "{mcp}");
    assert_eq!(without_executed_at(mcp), without_executed_at(direct));

    for (args, query) in [
        (json!({}), None),
        (json!({"query": "citation"}), Some("citation")),
    ] {
        let mcp = tool(&api, "list_metrics", args).await.expect("metrics");
        let mut request = http.get(url("/metrics"));
        if let Some(query) = query {
            request = request.query(&[("query", query)]);
        }
        let (status, direct) = rest(request, &key).await;
        assert_eq!(status, 200, "{direct}");
        assert_eq!(mcp, direct);
    }

    // Errors carry the REST body through unchanged.
    let error = tool(
        &api,
        "run_recipe",
        json!({"recipe_id": "citation_drop_diagnostics", "parameters": {}}),
    )
    .await
    .expect_err("missing parameter");
    let (status, direct) = rest(
        http.post(url("/recipes/citation_drop_diagnostics/run"))
            .json(&json!({"parameters": {}})),
        &key,
    )
    .await;
    assert_eq!(status, 400, "{direct}");
    let McpToolError::Upstream(error) = *error else {
        panic!("expected an upstream error: {error:?}");
    };
    assert_eq!(error.details, Some(direct));
}

// ---------------------------------------------------------------------------
// Organization roles (needs Postgres)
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

/// The MCP server is a proxy, so `run_recipe` is governed by the role behind
/// its credential, as enforced by the API it calls.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn run_recipe_needs_billing_read_for_credit_data(pool: PgPool) {
    let key = seed(&pool).await;
    let org: Uuid = sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'mcp-parity'")
        .fetch_one(&pool)
        .await
        .expect("org");
    anseo_core::forbid_keyring();
    for (role, allowed) in [
        ("owner", true),
        ("admin", true),
        ("billing", true),
        ("operator", false),
        ("viewer", false),
    ] {
        let operator: Uuid =
            sqlx::query_scalar("INSERT INTO operators (login) VALUES ($1) RETURNING id")
                .bind(format!("mcp-{role}"))
                .fetch_one(&pool)
                .await
                .expect("operator");
        sqlx::query(
            "INSERT INTO operator_org_roles (operator_id, org_id, role) \
             VALUES ($1, $2, $3::org_role)",
        )
        .bind(operator)
        .bind(org)
        .bind(role)
        .execute(&pool)
        .await
        .expect("role");

        let storage = std::sync::Arc::new(anseo_storage::Storage::from_pool(pool.clone()));
        let (events, _rx) = anseo_scheduler::worker::event_channel();
        let state = anseo_api::AppState::new(
            storage.clone(),
            anseo_core::project_id_for_name(BRAND),
            events,
            std::sync::Arc::new(BRAND.to_string()),
        )
        .with_policy(std::sync::Arc::new(
            anseo_authz::policy::StoragePolicy::new(storage),
        ))
        .with_caller_resolver(std::sync::Arc::new(FixedCaller(
            anseo_core::access::CallerContext {
                org_id: org,
                operator_id: Some(operator),
            },
        )));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("address"));
        tokio::spawn(async move {
            axum::serve(listener, anseo_api::router(state))
                .await
                .expect("serve");
        });
        let api = ApiClient::new(base, key.clone(), BRAND.into()).expect("client");

        let result = tool(
            &api,
            "run_recipe",
            json!({"recipe_id": "credit_burn_and_margin_forecast"}),
        )
        .await;
        if allowed {
            let widget = result.unwrap_or_else(|e| panic!("{role}: {e:?}"));
            assert_eq!(widget["recipe_id"], "credit_burn_and_margin_forecast");
        } else {
            let McpToolError::Upstream(error) = *result.expect_err(role) else {
                panic!("{role}: expected an upstream error");
            };
            assert!(
                error.message.contains("auth_forbidden (HTTP 403)"),
                "{role}"
            );
        }
    }
}
