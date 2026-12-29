//! Story 60.4 — web search / grounding detection and request-parameter
//! sanitising.
//!
//! Lives in `anseo-core` so the billing gate (which prices a run) and the
//! provider adapters (which perform it) share one definition of "this run
//! searches". Two definitions would let a run be charged without searching,
//! or search without being charged.

use serde_json::{Map, Value};

/// Numeric sampling parameters that may reach a provider unchanged.
const SCALAR_PARAMETERS: &[&str] = &["temperature", "top_p", "seed"];

/// Spellings of the output-token limit. All are sent on as `max_tokens`.
const MAX_TOKENS_KEYS: &[&str] = &["max_tokens", "max_output_tokens", "maxOutputTokens"];

/// Ceiling on output tokens, and the adapters' default when none is requested.
/// The debit does not depend on the value, so it cannot be left to the caller.
pub const MAX_MANAGED_OUTPUT_TOKENS: u64 = 1024;

/// Top-level keys that switch search on when truthy.
pub const SEARCH_PARAMETER_KEYS: &[&str] = &[
    "web_search",
    "grounding",
    "google_search",
    "google_search_retrieval",
];

/// `tools[].type` values that ask for web search or grounding.
const SEARCH_TOOL_TYPES: &[&str] = &[
    "web_search",
    "web_search_20250305",
    "web_search_preview",
    "google_search",
    "google_search_retrieval",
];

/// Whether one `tools` entry asks for web search or grounding. Only the exact
/// `type` value or a Gemini tool key counts: names, descriptions and schemas
/// are free text.
pub fn is_search_tool(tool: &Value) -> bool {
    tool.get("type")
        .and_then(Value::as_str)
        .is_some_and(|kind| SEARCH_TOOL_TYPES.contains(&kind))
        || ["google_search", "google_search_retrieval"]
            .iter()
            .any(|key| tool.get(key).is_some())
}

fn truthy(value: &Value) -> bool {
    !matches!(value, Value::Null | Value::Bool(false))
}

/// Returns `true` when `params` enable web search or grounding via request
/// parameters (rather than via the model name). Checks:
/// - a [`SEARCH_PARAMETER_KEYS`] entry present and not null/false
/// - a `tools` entry accepted by [`is_search_tool`]
///
/// Ignores any `tier` or `cost` hint to prevent client-side bypasses.
pub fn request_enables_web_search_or_grounding(params: &Value) -> bool {
    let Some(obj) = params.as_object() else {
        return false;
    };
    SEARCH_PARAMETER_KEYS
        .iter()
        .any(|key| obj.get(*key).is_some_and(truthy))
        || obj
            .get("tools")
            .and_then(Value::as_array)
            .is_some_and(|tools| tools.iter().any(is_search_tool))
}

/// A positive token count, clamped to [`MAX_MANAGED_OUTPUT_TOKENS`].
fn clamped_token_limit(value: &Value) -> Option<u64> {
    let limit = value.as_f64().filter(|limit| *limit >= 1.0)?;
    Some(limit.min(MAX_MANAGED_OUTPUT_TOKENS as f64) as u64)
}

/// Reduce client-supplied parameters to bounded scalars: sampling numbers, a
/// clamped `max_tokens`, and boolean search switches. Everything else is
/// dropped, including `tools`: arbitrary schemas inflate input tokens, and each
/// adapter attaches its own search tool. Always returns a JSON object.
pub fn sanitize_request_parameters(params: &Value) -> Value {
    let mut out = Map::new();
    let Some(obj) = params.as_object() else {
        return Value::Object(out);
    };
    for key in SCALAR_PARAMETERS {
        if let Some(value) = obj.get(*key).filter(|value| value.is_number()) {
            out.insert((*key).into(), value.clone());
        }
    }
    if let Some(limit) = MAX_TOKENS_KEYS
        .iter()
        .filter_map(|key| obj.get(*key).and_then(clamped_token_limit))
        .min()
    {
        out.insert("max_tokens".into(), limit.into());
    }
    if request_enables_web_search_or_grounding(params) {
        let switch = if obj.get("grounding").is_some_and(truthy) {
            "grounding"
        } else {
            "web_search"
        };
        out.insert(switch.into(), true.into());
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
            })
        );
        assert_eq!(sanitize_request_parameters(&Value::Null), json!({}));
    }

    #[test]
    fn sanitize_strips_arbitrary_tool_schemas() {
        let got = sanitize_request_parameters(&json!({
            "tools": [
                {"type": "function", "function": {"name": "f", "parameters": {"x": "y".repeat(10_000)}}},
                {"name": "g", "input_schema": {"type": "object"}},
            ],
        }));
        assert_eq!(got, json!({}));
    }

    #[test]
    fn sanitize_clamps_every_spelling_of_the_token_limit() {
        for key in ["max_tokens", "max_output_tokens", "maxOutputTokens"] {
            let got = sanitize_request_parameters(&json!({ key: 1_000_000 }));
            assert_eq!(got, json!({"max_tokens": 1024}), "{key}");
        }
        assert_eq!(
            sanitize_request_parameters(&json!({"max_tokens": 100, "maxOutputTokens": 9_000})),
            json!({"max_tokens": 100})
        );
        for bad in [json!(-1), json!(0), json!("1000000"), json!({"n": 1})] {
            assert_eq!(
                sanitize_request_parameters(&json!({"max_tokens": bad, "temperature": [1]})),
                json!({})
            );
        }
    }

    #[test]
    fn function_tool_mentioning_grounding_is_not_search() {
        let params = json!({"tools": [{
            "type": "function",
            "function": {"name": "web_search", "description": "grounding via google_search"},
        }]});
        assert!(!request_enables_web_search_or_grounding(&params));
        assert_eq!(sanitize_request_parameters(&params), json!({}));
    }

    #[test]
    fn search_intent_survives_stripping_as_a_boolean_switch() {
        for params in [
            json!({"tools": [{"type": "web_search_20250305", "max_uses": 100}]}),
            json!({"tools": [{"google_search_retrieval": {}}]}),
            json!({"google_search": {}}),
            json!({"web_search": {"max_uses": 100}}),
        ] {
            assert_eq!(
                sanitize_request_parameters(&params),
                json!({"web_search": true}),
                "{params}"
            );
        }
        assert_eq!(
            sanitize_request_parameters(&json!({"grounding": true})),
            json!({"grounding": true})
        );
    }
}
