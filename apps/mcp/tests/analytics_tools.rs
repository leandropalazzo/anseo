//! Story 69.1 — the analytics tools pass the REST responses through verbatim.

use anseo_mcp::error::McpToolError;
use anseo_mcp::http_client::ApiClient;
use anseo_mcp::tools::registry;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::{Json, Router};
use serde_json::{json, Value};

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
