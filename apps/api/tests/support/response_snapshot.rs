//! Response snapshot for Story 57.2 AC1 ("status code and body identical to
//! before the story for a fixed seeded database").
//!
//! For every `(METHOD, path)` in `tests/fixtures/route_table.txt` the snapshot
//! sends one request with an empty body in two passes, on a fresh router each:
//!
//! * **project pass**: a valid project API key + `X-Anseo-Project` header;
//! * **operator pass**: the operator key (`ANSEO_OPERATOR_API_KEY`).
//!
//! It records the status, the content type and a normalised body: JSON string
//! values that are UUIDs, ULIDs or RFC 3339 timestamps are replaced with
//! placeholders (fresh `sqlx::test` databases mint new ids), as is the number
//! of the latest migration, and streaming
//! bodies (SSE) are recorded as `<stream>`. The committed fixture
//! `tests/fixtures/response_snapshot.txt` was captured on anseo main f2d3954
//! (merge of main fe14730 before the seam) with exactly this code.

#![allow(dead_code)]

use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{Method, Request};
use axum::Router;
use tower::ServiceExt;

/// Fixed, well-formed (`anseo_<32 base62>`) project key seeded by the snapshot.
pub const SNAPSHOT_PROJECT_KEY: &str = "anseo_SnapshotKey57x2AAAAAAAAAAAAAAAAA";
/// Operator key exported for the snapshot's operator pass.
pub const SNAPSHOT_OPERATOR_KEY: &str = "snapshot-operator-key-57-2";
/// Brand name of the seeded project (its id is derived deterministically).
pub const SNAPSHOT_BRAND: &str = "snapshot-brand-57-2";

pub fn snapshot_fixture_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/response_snapshot.txt")
}

fn is_uuid(s: &str) -> bool {
    s.len() == 36 && uuid::Uuid::parse_str(s).is_ok()
}

fn is_ulid(s: &str) -> bool {
    s.len() == 26 && ulid::Ulid::from_string(s).is_ok()
}

fn is_timestamp(s: &str) -> bool {
    chrono::DateTime::parse_from_rfc3339(s).is_ok()
}

fn replace_id_query_params(s: &str) -> String {
    if !s.contains('=') {
        return s.to_string();
    }
    let mut out = String::new();
    let mut rest = s;
    loop {
        match rest.find('=') {
            None => {
                out.push_str(rest);
                break;
            }
            Some(eq_pos) => {
                out.push_str(&rest[..eq_pos + 1]);
                rest = &rest[eq_pos + 1..];
                let val_end = rest
                    .find(|c: char| !c.is_ascii_alphanumeric() && c != '-')
                    .unwrap_or(rest.len());
                let val = &rest[..val_end];
                if is_ulid(val) || is_uuid(val) {
                    out.push_str("<id>");
                } else {
                    out.push_str(val);
                }
                rest = &rest[val_end..];
            }
        }
    }
    out
}

fn normalise_str(s: &str) -> String {
    if is_uuid(s) {
        "<uuid>".into()
    } else if is_ulid(s) {
        "<ulid>".into()
    } else if is_timestamp(s) {
        "<ts>".into()
    } else {
        // Ids embedded in messages ("project 0193… not found") or query params.
        s.split(' ')
            .map(|w| {
                let t = w.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-');
                if is_uuid(t) || is_ulid(t) {
                    w.replace(t, "<id>")
                } else {
                    replace_id_query_params(w)
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }
}

fn normalise_json(v: serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    match v {
        Value::String(s) => Value::String(normalise_str(&s)),
        Value::Array(a) => Value::Array(a.into_iter().map(normalise_json).collect()),
        Value::Object(o) => Value::Object(
            o.into_iter()
                .map(|(k, v)| match v {
                    // The latest migration: moves whenever one is added.
                    Value::Number(_) if k == "schema_version" => (k, "<migration>".into()),
                    v => (normalise_str(&k), normalise_json(v)),
                })
                .collect(),
        ),
        other => other,
    }
}

pub fn normalise_body(content_type: &str, bytes: &Bytes) -> String {
    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(bytes) {
        return serde_json::to_string(&normalise_json(v)).expect("json");
    }
    let text = String::from_utf8_lossy(bytes);
    if content_type.starts_with("text/html") || text.len() > 400 {
        return format!("<{} bytes {}>", bytes.len(), content_type);
    }
    normalise_str(&text).replace('\n', "\\n")
}

async fn one(app: &Router, method: &str, path: &str, headers: &[(&str, String)]) -> String {
    let mut b = Request::builder()
        .method(Method::from_bytes(method.as_bytes()).expect("method"))
        .uri(super::route_table::concrete_path(path));
    for (k, v) in headers {
        b = b.header(*k, v);
    }
    let resp = app
        .clone()
        .oneshot(b.body(Body::empty()).expect("request"))
        .await
        .expect("infallible");
    let status = resp.status().as_u16();
    let ct = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("-")
        .to_string();
    let body = if ct.starts_with("text/event-stream") {
        "<stream>".to_string()
    } else {
        match tokio::time::timeout(
            Duration::from_secs(5),
            axum::body::to_bytes(resp.into_body(), 1 << 20),
        )
        .await
        {
            Ok(Ok(bytes)) => normalise_body(&ct, &bytes),
            Ok(Err(e)) => format!("<body error {e}>"),
            Err(_) => "<stream>".to_string(),
        }
    };
    format!("{status} {ct} {body}")
}

/// Routes whose response is proxied from a third-party service, so the body
/// and status depend on that service and the network, not on this code. They
/// stay in the route list (the route table test covers their registration)
/// but are recorded with a fixed marker instead of the live response.
const EXTERNAL_UPSTREAM_ROUTES: &[&str] = &["/v1/providers/openrouter/models"];
const EXTERNAL_UPSTREAM_MARKER: &str = "<external upstream response, not snapshotted>";

/// Run both passes over every listed route; one line per (pass, route).
pub async fn snapshot(project_app: &Router, operator_app: &Router, project_header: &str) -> String {
    let mut out = String::new();
    for (m, p) in super::route_table::load_route_table() {
        if EXTERNAL_UPSTREAM_ROUTES.contains(&p.as_str()) {
            out.push_str(&format!("project  {m} {p} => {EXTERNAL_UPSTREAM_MARKER}\n"));
            continue;
        }
        let line = one(
            project_app,
            &m,
            &p,
            &[
                ("x-anseo-api-key", SNAPSHOT_PROJECT_KEY.to_string()),
                ("x-anseo-project", project_header.to_string()),
            ],
        )
        .await;
        out.push_str(&format!("project  {m} {p} => {line}\n"));
    }
    for (m, p) in super::route_table::load_route_table() {
        if EXTERNAL_UPSTREAM_ROUTES.contains(&p.as_str()) {
            out.push_str(&format!("operator {m} {p} => {EXTERNAL_UPSTREAM_MARKER}\n"));
            continue;
        }
        let line = one(
            operator_app,
            &m,
            &p,
            &[("x-anseo-api-key", SNAPSHOT_OPERATOR_KEY.to_string())],
        )
        .await;
        out.push_str(&format!("operator {m} {p} => {line}\n"));
    }
    out
}
