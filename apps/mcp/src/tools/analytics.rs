//! Story 69.1 — governed Citation Intelligence analytics tools.
//!
//! Each tool is a verbatim passthrough of the matching `/v1/analytics/*` REST
//! response, so REST and MCP results are identical. No LLM is involved and no
//! Run Credits are used.

use super::{parse_schema, Tool};
use crate::error::McpToolError;
use crate::http_client::ApiClient;
use anseo_wire_schema::mcp::{McpError, McpErrorKind};
use serde_json::{json, Map, Value};
use ulid::Ulid;

const SEARCH_SCHEMA: &str =
    include_str!("../../../../crates/wire-schema/schemas/mcp/search_recipes.input.json");
const GET_SCHEMA: &str =
    include_str!("../../../../crates/wire-schema/schemas/mcp/get_recipe.input.json");
const RUN_SCHEMA: &str =
    include_str!("../../../../crates/wire-schema/schemas/mcp/run_recipe.input.json");
const METRICS_SCHEMA: &str =
    include_str!("../../../../crates/wire-schema/schemas/mcp/list_metrics.input.json");

fn tool_error(kind: McpErrorKind, message: String, details: Option<Value>) -> McpToolError {
    McpToolError::Upstream(McpError {
        kind,
        message,
        details,
        request_id: Ulid::new().to_string(),
        upstream: None,
    })
}

fn invalid(message: &str) -> McpToolError {
    tool_error(McpErrorKind::ValidationFailed, message.to_string(), None)
}

/// Reject unknown arguments.
#[allow(clippy::result_large_err)]
fn arguments(args: Value, allowed: &[&str]) -> Result<Map<String, Value>, McpToolError> {
    let map = match args {
        Value::Null => Map::new(),
        Value::Object(map) => map,
        _ => return Err(invalid("arguments must be an object")),
    };
    if let Some(key) = map.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(invalid(&format!("unknown argument `{key}`")));
    }
    Ok(map)
}

#[allow(clippy::result_large_err)]
fn text<'a>(map: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>, McpToolError> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(invalid(&format!("`{key}` must be a string"))),
    }
}

/// The id is placed in the request path, so only catalog-shaped ids pass.
#[allow(clippy::result_large_err)]
fn recipe_id(map: &Map<String, Value>) -> Result<&str, McpToolError> {
    text(map, "recipe_id")?
        .filter(|id| {
            !id.is_empty()
                && id.len() <= 80
                && id
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        })
        .ok_or_else(|| invalid("`recipe_id` is required"))
}

#[allow(clippy::result_large_err)]
fn send(request: reqwest::RequestBuilder) -> Result<Value, McpToolError> {
    let (status, body) = tokio::task::block_in_place(|| {
        tokio::runtime::Handle::current().block_on(async {
            let response = request.send().await?;
            let status = response.status();
            Ok::<_, reqwest::Error>((status, response.json::<Value>().await))
        })
    })
    .map_err(|e| tool_error(McpErrorKind::UpstreamUnreachable, e.to_string(), None))?;
    if status.is_success() {
        return body.map_err(|e| {
            tool_error(
                McpErrorKind::InternalError,
                format!("failed to parse response: {e}"),
                None,
            )
        });
    }
    let kind = match status.as_u16() {
        400 => McpErrorKind::ValidationFailed,
        401 | 403 => McpErrorKind::AuthInvalid,
        404 => McpErrorKind::NotFound,
        _ => McpErrorKind::InternalError,
    };
    let body = body.ok();
    let code = body
        .as_ref()
        .and_then(|b| b["error"].as_str())
        .unwrap_or("request_failed")
        .to_string();
    Err(tool_error(
        kind,
        format!("{code} (HTTP {})", status.as_u16()),
        body,
    ))
}

pub struct SearchRecipes;

impl Tool for SearchRecipes {
    fn name(&self) -> &'static str {
        "search_recipes"
    }

    fn description(&self) -> &'static str {
        "Rank governed Citation Intelligence analytics recipes for a question or topic."
    }

    fn input_schema(&self) -> Value {
        parse_schema(SEARCH_SCHEMA)
    }

    #[allow(clippy::result_large_err)]
    fn call(&self, args: Value, api: &ApiClient) -> Result<Value, McpToolError> {
        let map = arguments(args, &["query", "topic", "limit"])?;
        let mut query: Vec<(&str, String)> = Vec::new();
        for key in ["query", "topic"] {
            if let Some(value) = text(&map, key)? {
                query.push((key, value.to_string()));
            }
        }
        match map.get("limit") {
            None | Some(Value::Null) => {}
            Some(value) => {
                let limit = value
                    .as_u64()
                    .ok_or_else(|| invalid("`limit` must be a positive integer"))?;
                query.push(("limit", limit.to_string()));
            }
        }
        send(api.get("/v1/analytics/recipes").query(&query))
    }
}

pub struct GetRecipe;

impl Tool for GetRecipe {
    fn name(&self) -> &'static str {
        "get_recipe"
    }

    fn description(&self) -> &'static str {
        "Show one governed recipe: parameter schema, defaults, output shape and lineage."
    }

    fn input_schema(&self) -> Value {
        parse_schema(GET_SCHEMA)
    }

    #[allow(clippy::result_large_err)]
    fn call(&self, args: Value, api: &ApiClient) -> Result<Value, McpToolError> {
        let map = arguments(args, &["recipe_id"])?;
        let id = recipe_id(&map)?;
        send(api.get(&format!("/v1/analytics/recipes/{id}")))
    }
}

pub struct RunRecipe;

impl Tool for RunRecipe {
    fn name(&self) -> &'static str {
        "run_recipe"
    }

    fn description(&self) -> &'static str {
        "Run a governed recipe with typed parameters and return its WidgetSpec. Uses no Run Credits."
    }

    fn input_schema(&self) -> Value {
        parse_schema(RUN_SCHEMA)
    }

    #[allow(clippy::result_large_err)]
    fn call(&self, args: Value, api: &ApiClient) -> Result<Value, McpToolError> {
        let map = arguments(args, &["recipe_id", "parameters"])?;
        let id = recipe_id(&map)?;
        let parameters = match map.get("parameters") {
            None | Some(Value::Null) => json!({}),
            Some(value @ Value::Object(_)) => value.clone(),
            Some(_) => return Err(invalid("`parameters` must be an object")),
        };
        send(
            api.post(&format!("/v1/analytics/recipes/{id}/run"))
                .json(&json!({ "parameters": parameters })),
        )
    }
}

pub struct ListMetrics;

impl Tool for ListMetrics {
    fn name(&self) -> &'static str {
        "list_metrics"
    }

    fn description(&self) -> &'static str {
        "List governed Citation Intelligence metric definitions."
    }

    fn input_schema(&self) -> Value {
        parse_schema(METRICS_SCHEMA)
    }

    #[allow(clippy::result_large_err)]
    fn call(&self, args: Value, api: &ApiClient) -> Result<Value, McpToolError> {
        let map = arguments(args, &["query"])?;
        let mut request = api.get("/v1/analytics/metrics");
        if let Some(query) = text(&map, "query")? {
            request = request.query(&[("query", query)]);
        }
        send(request)
    }
}
