//! Everything the model is allowed to see, within hard size limits.
//!
//! Schema side: recipe ids, parameters, metric definitions and output shapes.
//! Output side: KPI values and a few aggregated breakdown entries. Never SQL,
//! rows, series, tables, identifiers or credentials.

use anseo_analytics::semantic::{Catalog, ParamType, Recipe, RunOutcome};
use serde_json::{json, Map, Value};

/// Recipe schema content per request.
pub const SCHEMA_BUDGET: usize = 16 * 1024;
/// Aggregated KPI and recipe output per request.
pub const OUTPUT_BUDGET: usize = 4 * 1024;
/// Share of the output budget of one of the four allowed executions.
pub const PER_RUN_BUDGET: usize = OUTPUT_BUDGET / 4;

fn parameter_hint(p: &anseo_analytics::semantic::catalog::ParamDef) -> String {
    let mut hint = match p.kind {
        ParamType::Id => "brand id; leave null for the current brand".to_string(),
        ParamType::Integer => format!(
            "integer {}..{}",
            p.min.unwrap_or_default(),
            p.max.unwrap_or_default()
        ),
        ParamType::Date => "YYYY-MM-DD UTC, last day inclusive; null means today".to_string(),
        ParamType::ProviderList => "list of providers".to_string(),
        ParamType::Domain => "owned domain".to_string(),
    };
    if p.required {
        hint.push_str(", required");
    }
    if let Some(d) = p.default {
        hint.push_str(&format!(", default {d}"));
    }
    hint
}

fn recipe_projection(recipe: &Recipe) -> Value {
    let parameters: Map<String, Value> = recipe
        .parameters
        .iter()
        .map(|p| (p.name.clone(), Value::String(parameter_hint(p))))
        .collect();
    json!({
        "recipe_id": recipe.recipe_id,
        "version": recipe.version,
        "title": recipe.title,
        "description": recipe.description,
        "parameters": parameters,
        "metrics": recipe.metrics,
        "output": recipe.output_shape,
    })
}

/// The LLM-facing catalog: recipes plus the definitions of their metrics.
pub fn catalog_projection(catalog: &Catalog) -> String {
    let metrics: Map<String, Value> = catalog
        .recipes
        .iter()
        .flat_map(|r| &r.metrics)
        .filter_map(|id| catalog.metric(id))
        .map(|m| {
            (
                m.metric_id.clone(),
                json!({"definition": m.definition, "unit": m.unit}),
            )
        })
        .collect();
    json!({
        "recipes": catalog.recipes.iter().map(recipe_projection).collect::<Vec<_>>(),
        "metrics": metrics,
    })
    .to_string()
}

fn nullable(kind: &str) -> Value {
    json!({ "type": [kind, "null"] })
}

fn function(name: &str, description: &str, properties: Value) -> Value {
    let required: Vec<&String> = properties
        .as_object()
        .map(|o| o.keys().collect())
        .unwrap_or_default();
    json!({
        "type": "function",
        "function": {
            "name": name,
            "description": description,
            "strict": true,
            "parameters": {
                "type": "object",
                "properties": properties,
                "required": required,
                "additionalProperties": false,
            }
        }
    })
}

/// Names of every parameter any recipe accepts.
pub fn parameter_names(catalog: &Catalog) -> Vec<&str> {
    let mut names: Vec<&str> = catalog
        .recipes
        .iter()
        .flat_map(|r| r.parameters.iter().map(|p| p.name.as_str()))
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// Strict tool definitions. Strict mode cannot express per-recipe parameter
/// objects, so `run_recipe` takes the nullable union and the server validates
/// the non-null ones against the chosen recipe.
pub fn tool_definitions(catalog: &Catalog) -> Value {
    let ids: Vec<&str> = catalog
        .recipes
        .iter()
        .map(|r| r.recipe_id.as_str())
        .collect();
    let mut params = Map::new();
    for name in parameter_names(catalog) {
        let kind = catalog
            .recipes
            .iter()
            .flat_map(|r| &r.parameters)
            .find(|p| p.name == name)
            .map(|p| p.kind);
        let schema = match kind {
            Some(ParamType::Integer) => nullable("integer"),
            Some(ParamType::ProviderList) => json!({
                "type": ["array", "null"],
                "items": {"type": "string", "enum": catalog.provider_allowlist()},
            }),
            _ => nullable("string"),
        };
        params.insert(name.to_string(), schema);
    }
    let required: Vec<String> = params.keys().cloned().collect();
    let recipe_id = json!({"type": "string", "enum": ids});
    json!([
        function(
            "search_recipes",
            "Rank governed recipes for a question.",
            json!({"query": {"type": "string"}, "topic": nullable("string"), "limit": nullable("integer")}),
        ),
        function(
            "get_recipe",
            "Look up one governed recipe.",
            json!({"recipe_id": recipe_id}),
        ),
        function(
            "run_recipe",
            "Run a governed recipe. Use null for parameters you do not set.",
            json!({
                "recipe_id": recipe_id,
                "parameters": {
                    "type": "object",
                    "properties": params,
                    "required": required,
                    "additionalProperties": false,
                }
            }),
        ),
        function(
            "list_metrics",
            "List governed metric ids.",
            json!({"query": nullable("string")}),
        ),
    ])
}

/// Project one run into at most `budget` bytes, marking omissions.
pub fn outcome_projection(outcome: &RunOutcome, budget: usize) -> String {
    let widget = &outcome.widget;
    let mut truncated =
        widget.provenance.truncated || widget.table.rows.len() > outcome.llm_breakdown.len();
    let mut out = json!({
        "recipe_id": widget.recipe_id,
        "status": widget.status,
        "kpis": [],
        "breakdown": [],
        "truncated": true,
    });
    // Sized with `truncated: true`; `false` is one byte longer.
    let fits = |v: &Value| v.to_string().len() < budget;
    let kpis = widget.kpi_summary.iter().map(
        |k| json!({"metric_id": k.metric_id, "value": k.value, "delta": k.delta, "unit": k.unit}),
    );
    for (field, items) in [
        ("kpis", kpis.collect::<Vec<_>>()),
        ("breakdown", outcome.llm_breakdown.clone()),
    ] {
        for item in items {
            let mut next = out.clone();
            if let Some(list) = next[field].as_array_mut() {
                list.push(item);
            }
            if fits(&next) {
                out = next;
            } else {
                truncated = true;
            }
        }
    }
    out["truncated"] = Value::Bool(truncated);
    let text = out.to_string();
    if text.len() <= budget {
        text
    } else {
        String::from(r#"{"truncated":true}"#)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anseo_analytics::semantic::catalog;

    #[test]
    fn schema_content_fits_the_budget_and_carries_no_sql() {
        let c = catalog().unwrap();
        let projection = catalog_projection(c);
        let tools = tool_definitions(c).to_string();
        // Leave headroom for search results during a conversation.
        assert!(
            projection.len() + tools.len() <= SCHEMA_BUDGET - 1024,
            "projection {} + tools {}",
            projection.len(),
            tools.len()
        );
        let lower = projection.to_lowercase();
        for banned in ["select ", "group by", "$1", "prompt_runs"] {
            assert!(!lower.contains(banned), "{banned}");
        }
    }

    #[test]
    fn tools_are_strict_with_every_property_required() {
        fn check(schema: &Value) {
            if schema["type"] == "object" {
                assert_eq!(schema["additionalProperties"], false);
                let props = schema["properties"].as_object().unwrap();
                let required = schema["required"].as_array().unwrap();
                assert_eq!(props.len(), required.len());
                for (name, child) in props {
                    assert!(required.iter().any(|r| r == name), "{name}");
                    check(child);
                }
            }
        }
        let tools = tool_definitions(catalog().unwrap());
        let tools = tools.as_array().unwrap();
        assert_eq!(tools.len(), 4);
        for tool in tools {
            assert_eq!(tool["function"]["strict"], true);
            check(&tool["function"]["parameters"]);
        }
    }
}
