//! Story 70.3 — the MCP tools against a hosted API: a project API key acts as
//! `operator` on its own project and on nothing else.

use std::sync::Arc;

use anseo_api::middleware::workos_auth::{AccessClaims, AccessTokenVerifier, TokenRejected};
use anseo_mcp::error::McpToolError;
use anseo_mcp::http_client::ApiClient;
use anseo_mcp::tools::{registry, Tool};
use axum::http::StatusCode;
use axum::{Json, Router};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

const BRAND: &str = "mcp-hosted-brand";
const SIBLING: &str = "mcp-hosted-sibling";

/// API keys never reach the access-token verifier.
struct NoAccessTokens;

#[async_trait::async_trait]
impl AccessTokenVerifier for NoAccessTokens {
    async fn verify(&self, _token: &str) -> Result<AccessClaims, TokenRejected> {
        Err(TokenRejected("no access tokens in this test".into()))
    }
}

/// Run a tool off the async threads, as the server does.
async fn tool(
    api: &ApiClient,
    name: &'static str,
    args: Value,
) -> Result<Value, Box<McpToolError>> {
    let api = api.clone();
    tokio::task::spawn_blocking(move || {
        registry()
            .into_iter()
            .find(|t| t.name() == name)
            .expect("registered tool")
            .call(args, &api)
            .map_err(Box::new)
    })
    .await
    .expect("join")
}

async fn serve(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("address"));
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve");
    });
    base
}

async fn add_project(pool: &PgPool, org: Uuid, name: &str) -> Uuid {
    let id = Uuid::from_bytes(anseo_core::project_id_for_name(name).into_ulid().to_bytes());
    sqlx::query("INSERT INTO projects (id, name, organization_id, org_id) VALUES ($1, $2, $3, $3)")
        .bind(id)
        .bind(name)
        .bind(org)
        .execute(pool)
        .await
        .expect("project");
    id
}

/// An organization with two brands, a prompt, and a key for the first brand.
async fn seed(pool: &PgPool) -> String {
    let org: Uuid = sqlx::query_scalar(
        "INSERT INTO organizations (slug, name) VALUES ('mcp-hosted', 'mcp-hosted') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .expect("org");
    let project = add_project(pool, org, BRAND).await;
    add_project(pool, org, SIBLING).await;
    sqlx::query(
        "INSERT INTO prompts (id, project_id, name, text, org_id) \
         VALUES ($1, $2, 'best', 'best?', $3)",
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(org)
    .execute(pool)
    .await
    .expect("prompt");
    let key = anseo_core::api_key::generate();
    let id = anseo_storage::repositories::api_keys::ApiKeyRepo::new(pool)
        .insert(
            anseo_core::project_id_for_name(BRAND),
            "mcp-hosted",
            &key.sha256_hash,
            &key.display_prefix,
        )
        .await
        .expect("key");
    sqlx::query("UPDATE api_keys SET org_id = $1 WHERE id = $2")
        .bind(org)
        .bind(id)
        .execute(pool)
        .await
        .expect("key organization");
    key.plaintext
}

async fn hosted_api(pool: PgPool) -> String {
    anseo_core::forbid_keyring();
    std::env::set_var("ANSEO_OPERATOR_API_KEY", "mcp-hosted-operator-credential");
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    let state = anseo_api::AppState::new(
        Arc::new(anseo_storage::Storage::from_pool(pool)),
        anseo_core::project_id_for_name(BRAND),
        events,
        Arc::new(BRAND.to_string()),
    )
    .with_workos(Arc::new(NoAccessTokens));
    serve(anseo_api::router(state)).await
}

/// The REST status is carried in the tool's error.
fn assert_refused(result: Result<Value, Box<McpToolError>>, what: &str) {
    let McpToolError::Upstream(error) = *result.expect_err(what) else {
        panic!("{what}: expected an upstream error");
    };
    assert!(error.message.contains("403"), "{what}: {}", error.message);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_hosted_key_is_allowed_on_its_project_and_refused_elsewhere(pool: PgPool) {
    let key = seed(&pool).await;
    let base = hosted_api(pool).await;
    let api = ApiClient::new(base, key, BRAND.into()).expect("client");

    let recipe = json!({"recipe_id": "provider_sov_comparison", "parameters": {"window_days": 7}});
    let out = tool(&api, "run_recipe", recipe.clone())
        .await
        .expect("own project");
    assert_eq!(out["recipe_id"], "provider_sov_comparison", "{out}");
    tool(&api, "list_suite_prompts", json!({}))
        .await
        .expect("suite prompts");
    let out = tool(
        &api,
        "run_prompt",
        json!({"project": BRAND, "prompt": "best", "providers": ["mock"]}),
    )
    .await
    .expect("run_prompt");
    assert_eq!(out["results"][0]["status"], "ok", "{out}");

    // Credit data reaches across the organization.
    let credit = json!({"recipe_id": "credit_burn_and_margin_forecast"});
    assert_refused(
        tool(&api, "run_recipe", credit).await,
        "organization recipe",
    );
    // A sibling project of the same organization.
    let other = api.with_project(SIBLING);
    assert_refused(tool(&other, "run_recipe", recipe).await, "sibling project");
    // The plugin inventory belongs to the deployment.
    let plugins = anseo_mcp::tools::plugins::ListPlugins.name();
    assert_refused(tool(&api, plugins, json!({})).await, "plugins");
}

/// `202` means recorded, not successful.
#[tokio::test(flavor = "multi_thread")]
async fn run_prompt_does_not_report_a_paused_run_as_successful() {
    async fn paused() -> (StatusCode, Json<Value>) {
        (
            StatusCode::ACCEPTED,
            Json(json!({"run_id": "run-1", "status": "paused_insufficient_credits"})),
        )
    }
    let base = serve(Router::new().fallback(paused)).await;
    let api = ApiClient::new(base, "k".into(), "p".into()).expect("client");

    let out = tool(
        &api,
        "run_prompt",
        json!({"project": "p", "prompt": "best"}),
    )
    .await
    .expect("run_prompt");
    assert_eq!(out["results"][0]["status"], "failed", "{out}");
    assert_eq!(
        out["results"][0]["error"]["type"], "paused_insufficient_credits",
        "{out}"
    );
}
