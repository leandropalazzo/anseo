//! Story 34.2 — API contract for the brand-accuracy verdict endpoints.
//!
//! Removing or reshaping either endpoint must fail CI. Three independent
//! checks, all against the canonical `crates/wire-schema/openapi.json`:
//!
//! 1. **Documented** — the spec lists both endpoints (plus the operator
//!    variant) with the expected methods, parameters and status codes.
//! 2. **Shape** — the Rust wire types (`VerdictsResponse`, `VerdictItem`)
//!    serialise to JSON that validates against the documented schema, with no
//!    undeclared and no missing properties, and the validator is shown to
//!    reject deliberately broken payloads (so it cannot pass vacuously).
//! 3. **Routed** — each documented path+method is actually served by the real
//!    router (reaches the auth gate, not a 404).
//!
//! Plus an `#[ignore]`d live-DB check that a real response validates too.

#[path = "accuracy_support/mod.rs"]
mod support;

use anseo_api::routes::claims::{VerdictItem, VerdictsResponse};
use axum::http::{Method, StatusCode};
use chrono::{TimeZone, Utc};
use serde_json::{json, Value};
use support::{load_spec, resolve, send, tenant_headers, uuid_of, validate, BRAND};
use uuid::Uuid;

const LIST_PATH: &str = "/v1/brands/{brand_id}/accuracy";
const EVALUATE_PATH: &str = "/v1/brands/{brand_id}/accuracy/evaluate";
const OPERATOR_LIST_PATH: &str = "/v1/operator/brands/{brand_id}/accuracy";

fn operation<'a>(spec: &'a Value, path: &str, method: &str) -> &'a Value {
    spec.pointer(&format!("/paths/{}/{method}", path.replace('/', "~1")))
        .unwrap_or_else(|| {
            panic!(
                "openapi.json must document {} {path}",
                method.to_uppercase()
            )
        })
}

fn response_schema<'a>(op: &'a Value, code: &str) -> &'a Value {
    op.pointer(&format!(
        "/responses/{code}/content/application~1json/schema"
    ))
    .unwrap_or_else(|| panic!("response {code} must declare an application/json schema"))
}

fn sample_response() -> VerdictsResponse {
    VerdictsResponse {
        items: vec![
            // Every optional column populated.
            VerdictItem {
                id: Uuid::parse_str("11111111-1111-4111-8111-111111111111").unwrap(),
                entity: "Acme".into(),
                status: "inaccurate".into(),
                rationale: "claim contradicts the registered founding year".into(),
                matched_fact: Some("founded_year=2019".into()),
                provider: Some("openai".into()),
                severity: "high".into(),
                evaluated_at: Utc.with_ymd_and_hms(2026, 6, 19, 12, 0, 0).unwrap(),
            },
            // Every optional column NULL.
            VerdictItem {
                id: Uuid::parse_str("22222222-2222-4222-8222-222222222222").unwrap(),
                entity: "Acme".into(),
                status: "unverifiable".into(),
                rationale: "no ground-truth fact".into(),
                matched_fact: None,
                provider: None,
                severity: "low".into(),
                evaluated_at: Utc.with_ymd_and_hms(2026, 6, 18, 12, 0, 0).unwrap(),
            },
        ],
    }
}

// ── 1. Documented ───────────────────────────────────────────────────────────

#[test]
fn openapi_documents_the_accuracy_list_endpoint() {
    let spec = load_spec();
    let op = operation(&spec, LIST_PATH, "get");

    let brand_param = op["parameters"]
        .as_array()
        .and_then(|ps| ps.iter().find(|p| p["name"] == "brand_id"))
        .expect("brand_id path parameter");
    assert_eq!(brand_param["in"], "path");
    assert_eq!(brand_param["required"], true);
    assert_eq!(brand_param["schema"]["format"], "uuid");

    assert_eq!(
        response_schema(op, "200")["$ref"],
        "#/components/schemas/AccuracyVerdictList",
        "200 must be the {{items: [...]}} list contract"
    );
    for code in ["401", "403", "500"] {
        assert!(
            op["responses"].get(code).is_some(),
            "list must document {code}"
        );
    }
}

#[test]
fn openapi_documents_the_evaluate_entitlement_gate() {
    let spec = load_spec();
    let op = operation(&spec, EVALUATE_PATH, "post");
    for code in ["401", "402"] {
        assert!(
            op["responses"].get(code).is_some(),
            "evaluate must document {code}"
        );
    }
    assert_eq!(
        response_schema(op, "402")["$ref"],
        "#/components/schemas/UpgradeRequired"
    );
    // GET is not part of the contract.
    assert!(
        spec.pointer(&format!("/paths/{}/get", EVALUATE_PATH.replace('/', "~1")))
            .is_none(),
        "evaluate is POST-only"
    );
}

#[test]
fn openapi_documents_the_operator_list_variant_with_the_same_schema() {
    let spec = load_spec();
    let op = operation(&spec, OPERATOR_LIST_PATH, "get");
    assert_eq!(
        response_schema(op, "200")["$ref"],
        "#/components/schemas/AccuracyVerdictList"
    );
    for code in ["401", "403"] {
        assert!(
            op["responses"].get(code).is_some(),
            "operator list must document {code}"
        );
    }
}

// ── 2. Shape ────────────────────────────────────────────────────────────────

#[test]
fn list_response_serialises_to_the_documented_schema() {
    let spec = load_spec();
    let schema = response_schema(operation(&spec, LIST_PATH, "get"), "200");
    let body = serde_json::to_value(sample_response()).unwrap();
    let errs = validate(&spec, schema, &body, "$");
    assert!(
        errs.is_empty(),
        "response drifted from openapi.json:\n  {}",
        errs.join("\n  ")
    );
}

#[test]
fn an_empty_list_is_valid_per_the_schema() {
    let spec = load_spec();
    let schema = response_schema(operation(&spec, LIST_PATH, "get"), "200");
    let body = serde_json::to_value(VerdictsResponse { items: vec![] }).unwrap();
    assert_eq!(body, json!({ "items": [] }));
    assert!(validate(&spec, schema, &body, "$").is_empty());
}

/// The schema must stay in lock-step with the Rust type: every property the
/// item serialises is documented, and every documented property is serialised.
#[test]
fn documented_item_properties_equal_serialised_item_properties() {
    let spec = load_spec();
    let schema = resolve(&spec, &spec["components"]["schemas"]["AccuracyVerdict"]);
    let documented: std::collections::BTreeSet<&str> = schema["properties"]
        .as_object()
        .expect("AccuracyVerdict.properties")
        .keys()
        .map(String::as_str)
        .collect();
    let item = serde_json::to_value(&sample_response().items[0]).unwrap();
    let serialised: std::collections::BTreeSet<&str> = item
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(documented, serialised);
}

/// Negative controls: the validator rejects the breakages this test exists to
/// catch (removed field, renamed envelope key, wrong type, undeclared field).
#[test]
fn the_validator_rejects_reshaped_payloads() {
    let spec = load_spec();
    let schema = response_schema(operation(&spec, LIST_PATH, "get"), "200");
    let good = serde_json::to_value(sample_response()).unwrap();
    assert!(validate(&spec, schema, &good, "$").is_empty());

    // Envelope renamed: `items` -> `verdicts` (the exact anseo-web mismatch).
    let renamed = json!({ "verdicts": good["items"].clone() });
    assert!(!validate(&spec, schema, &renamed, "$").is_empty());

    // A required field removed from an item.
    let mut removed = good.clone();
    removed["items"][0]
        .as_object_mut()
        .unwrap()
        .remove("severity");
    assert!(!validate(&spec, schema, &removed, "$").is_empty());

    // A field retyped.
    let mut retyped = good.clone();
    retyped["items"][0]["evaluated_at"] = json!(1_750_000_000);
    assert!(!validate(&spec, schema, &retyped, "$").is_empty());

    // An undeclared field added.
    let mut extra = good.clone();
    extra["items"][0]["score"] = json!(0.9);
    assert!(!validate(&spec, schema, &extra, "$").is_empty());

    // A bare array instead of the envelope.
    assert!(!validate(&spec, schema, &good["items"], "$").is_empty());
}

// ── 3. Routed ───────────────────────────────────────────────────────────────

/// Every documented accuracy path+method is served by the real router: it
/// reaches an auth gate (401/503), it is not a 404 and not a 405.
#[tokio::test]
async fn every_documented_accuracy_operation_is_routed() {
    let spec = load_spec();
    let app = support::offline_router();
    let mut checked = 0;
    for (path, method) in [
        (LIST_PATH, Method::GET),
        (EVALUATE_PATH, Method::POST),
        (OPERATOR_LIST_PATH, Method::GET),
    ] {
        // Documented…
        operation(&spec, path, &method.as_str().to_lowercase());
        // …and routed.
        let uri = path.replace("{brand_id}", BRAND);
        let (status, _) = send(&app, method.clone(), &uri, &[]).await;
        assert!(
            matches!(status, StatusCode::UNAUTHORIZED | StatusCode::SERVICE_UNAVAILABLE),
            "{method} {uri} is documented but answered {status} (404 = route removed, 405 = wrong method)"
        );
        checked += 1;
    }
    assert_eq!(checked, 3);
}

// ── Live DB ─────────────────────────────────────────────────────────────────

#[tokio::test]
#[ignore = "requires DATABASE_URL"]
async fn live_list_response_validates_against_the_documented_schema() {
    let spec = load_spec();
    let schema = response_schema(operation(&spec, LIST_PATH, "get"), "200");
    let s = support::seed_live().await;

    let uri = format!("/v1/brands/{}/accuracy", uuid_of(s.project_a));
    let name = s.name_a.clone();
    let (status, body) = send(&s.app, Method::GET, &uri, &tenant_headers(&s.key_a, &name)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["items"].as_array().map(Vec::len), Some(2));
    let errs = validate(&spec, schema, &body, "$");
    assert!(
        errs.is_empty(),
        "live response drifted from openapi.json:\n  {}",
        errs.join("\n  ")
    );

    // The empty list validates as well.
    let uri = format!("/v1/brands/{}/accuracy", uuid_of(s.project_c));
    let name = s.name_c.clone();
    let (status, body) = send(&s.app, Method::GET, &uri, &tenant_headers(&s.key_c, &name)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(validate(&spec, schema, &body, "$").is_empty());
}
