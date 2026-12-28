//! Story 60.4 — web search / grounding detection and request-parameter
//! sanitising.
//!
//! Lives in `anseo-core` so the billing gate (which prices a run) and the
//! provider adapters (which perform it) share one definition of "this run
//! searches". Two definitions would let a run be charged without searching,
//! or search without being charged.

use serde_json::{Map, Value};

/// Client parameters that may reach a provider. Everything else is dropped:
/// billing hints (`tier`, `cost`), and keys that change what is bought at a
/// price the billing gate cannot see (`models`, `plugins`, `n`,
/// `web_search_options`, `search_parameters`, …).
const FORWARDABLE_PARAMETERS: &[&str] = &[
    "temperature",
    "top_p",
    "top_k",
    "max_tokens",
    "seed",
    "stop",
    "presence_penalty",
    "frequency_penalty",
    "web_search",
    "grounding",
    "google_search",
    "tools",
];

/// Top-level keys that switch search on when truthy.
pub const SEARCH_PARAMETER_KEYS: &[&str] = &["web_search", "grounding", "google_search"];

/// Whether one `tools` entry asks for web search or grounding.
pub fn is_search_tool(tool: &Value) -> bool {
    let serialised = tool.to_string().to_lowercase();
    ["web_search", "google_search", "googlesearch", "grounding"]
        .iter()
        .any(|needle| serialised.contains(needle))
}

/// A caller-defined function tool. Hosted tools (code execution, image
/// generation, …) are priced separately by vendors and are not forwarded.
fn is_function_tool(tool: &Value) -> bool {
    match tool.get("type").and_then(Value::as_str) {
        Some(kind) => matches!(kind, "function" | "custom"),
        None => ["name", "function_declarations", "functionDeclarations"]
            .iter()
            .any(|key| tool.get(key).is_some()),
    }
}

/// Returns `true` when `params` enable web search or grounding via request
/// parameters (rather than via the model name). Checks:
/// - `web_search`, `grounding` or `google_search` present and not null/false
/// - a `tools` entry accepted by [`is_search_tool`]
///
/// Ignores any `tier` or `cost` hint to prevent client-side bypasses.
pub fn request_enables_web_search_or_grounding(params: &Value) -> bool {
    let Some(obj) = params.as_object() else {
        return false;
    };
    let truthy = |v: &Value| !matches!(v, Value::Null | Value::Bool(false));
    SEARCH_PARAMETER_KEYS
        .iter()
        .any(|key| obj.get(*key).is_some_and(truthy))
        || obj
            .get("tools")
            .and_then(Value::as_array)
            .is_some_and(|tools| tools.iter().any(is_search_tool))
}

/// Reduce client-supplied parameters to the forwardable set. Always returns a
/// JSON object.
pub fn sanitize_request_parameters(params: &Value) -> Value {
    let mut out = Map::new();
    if let Some(obj) = params.as_object() {
        for (key, value) in obj {
            if !FORWARDABLE_PARAMETERS.contains(&key.as_str()) {
                continue;
            }
            if key == "tools" {
                let tools: Vec<Value> = value
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|tool| is_search_tool(tool) || is_function_tool(tool))
                    .cloned()
                    .collect();
                if !tools.is_empty() {
                    out.insert(key.clone(), Value::Array(tools));
                }
                continue;
            }
            out.insert(key.clone(), value.clone());
        }
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sanitize_drops_billing_overrides_and_unpriced_keys() {
        let got = sanitize_request_parameters(&json!({
            "web_search": true,
            "temperature": 0.2,
            "tier": "tier1_standard",
            "cost": 0,
            "model": "gpt-6.3-astra",
            "models": ["openai/gpt-6.3-astra"],
            "plugins": [{"id": "web"}],
            "web_search_options": {},
            "n": 50,
            "tools": [{"type": "image_generation"}, {"type": "web_search"}],
        }));
        assert_eq!(
            got,
            json!({
                "web_search": true,
                "temperature": 0.2,
                "tools": [{"type": "web_search"}],
            })
        );
        assert_eq!(sanitize_request_parameters(&Value::Null), json!({}));
    }

    #[test]
    fn camel_case_google_search_tool_counts_as_search() {
        assert!(request_enables_web_search_or_grounding(
            &json!({"tools": [{"googleSearch": {}}]})
        ));
    }
}
