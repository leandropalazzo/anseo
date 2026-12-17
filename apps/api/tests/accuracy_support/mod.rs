//! Shared helpers for the brand-accuracy API tests (`accuracy_routes.rs`,
//! `accuracy_contract.rs`): router construction, a live-DB seeder, and a small
//! OpenAPI-3.0 schema validator.
//!
//! Not a test target itself (it lives in a sub-directory, so cargo does not
//! compile it standalone); each test file pulls it in with
//! `#[path = "accuracy_support/mod.rs"] mod support;`.
#![allow(dead_code)]

use std::sync::Arc;

use anseo_api::extractors::PROJECT_HEADER;
use anseo_api::{router, AppState};
use anseo_core::api_key::{generate as gen_key, API_KEY_HEADER};
use anseo_core::ProjectId;
use anseo_storage::models::ProjectRow;
use anseo_storage::repositories::{api_keys::ApiKeyRepo, projects::ProjectRepo};
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::Utc;
use serde_json::Value;
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

/// A syntactically valid brand id used by the offline route tests.
pub const BRAND: &str = "7d0e6a52-4f3c-4c7e-9a41-0c1d2e3f4a5b";

pub fn state_with_pool(pool: PgPool, project_id: ProjectId) -> AppState {
    let storage = Arc::new(anseo_storage::Storage::from_pool(pool));
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    AppState {
        storage,
        project_id,
        events,
        config: None,
        provider_registry: None,
        configured_project: Arc::new("default".to_string()),
        setup_install_state: Arc::new(tokio::sync::RwLock::new(std::collections::HashMap::new())),
        serve_info: None,
        loaded_plugins: Arc::new(Vec::new()),
        rate_limit: anseo_api::middleware::rate_limit::RateLimitStore::new(),
    }
}

/// State over a lazy pool that never performs IO: enough for every route test
/// that is rejected (or answered) before touching the database.
pub fn offline_state() -> AppState {
    let lazy = sqlx::PgPool::connect_lazy("postgres://anseo:anseo@127.0.0.1:1/__accuracy_test__")
        .expect("connect_lazy never IOs synchronously");
    state_with_pool(lazy, ProjectId::new())
}

pub fn offline_router() -> axum::Router {
    router(offline_state())
}

pub async fn send(
    app: &axum::Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let response = app
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 256 * 1024)
        .await
        .unwrap();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, json)
}

pub fn uuid_of(project: ProjectId) -> Uuid {
    Uuid::from_bytes(project.into_ulid().to_bytes())
}

// ─────────────────────────────────────────────────────────────────────────────
// Live-DB seeding
// ─────────────────────────────────────────────────────────────────────────────

pub struct Seeded {
    pub app: axum::Router,
    pub pool: PgPool,
    /// Project A: owns the API key and two verdicts.
    pub project_a: ProjectId,
    /// Project B: owns one verdict, but A's key must never see it.
    pub project_b: ProjectId,
    /// Project C: has no verdicts at all (empty-list case) — scoped by its own key.
    pub project_c: ProjectId,
    pub key_a: String,
    pub key_c: String,
    /// Project names, as accepted by the X-Anseo-Project header.
    pub name_a: String,
    pub name_b: String,
    pub name_c: String,
}

/// Seed a project under a unique name. The project id is derived from the
/// name (the X-Anseo-Project header resolves by name, and with many active
/// projects in the database there is no sole-project fallback).
async fn seed_project(pool: &PgPool) -> (ProjectId, String) {
    let name = format!("accuracy-{}", Uuid::new_v4().simple());
    let id = anseo_core::project_id_for_name(&name);
    ProjectRepo::new(pool)
        .insert(&ProjectRow {
            id,
            name: name.clone(),
            organization_id: None,
            tenant_id: None,
            created_at: Utc::now(),
        })
        .await
        .expect("seed project");
    (id, name)
}

async fn seed_key(pool: &PgPool, project: ProjectId) -> String {
    let key = gen_key();
    ApiKeyRepo::new(pool)
        .insert(
            project,
            "accuracy-fixture",
            &key.sha256_hash,
            &key.display_prefix,
        )
        .await
        .expect("seed api key");
    key.plaintext
}

/// Column values for one seeded verdict row.
pub struct VerdictSeed<'a> {
    pub entity: &'a str,
    pub status: &'a str,
    pub matched_fact: Option<&'a str>,
    pub provider: Option<&'a str>,
    pub severity: &'a str,
    pub age_minutes: i32,
    /// Org stamped on the row; `None` = the project's own org (the normal case).
    pub org: Option<Uuid>,
}

/// Create a fresh organization and return its id.
pub async fn create_org(pool: &PgPool) -> Uuid {
    let slug = format!("acc-{}", Uuid::new_v4().simple());
    sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ($1, $2) RETURNING id")
        .bind(&slug)
        .bind("Accuracy test org")
        .fetch_one(pool)
        .await
        .expect("seed organization")
}

/// Seed a project and move it into `org`.
pub async fn seed_project_in_org(pool: &PgPool, org: Uuid) -> ProjectId {
    let (id, _) = seed_project(pool).await;
    sqlx::query("UPDATE projects SET org_id = $1 WHERE id = $2")
        .bind(org)
        .bind(uuid_of(id))
        .execute(pool)
        .await
        .expect("move project into org");
    id
}

/// Insert one verdict row. The tests connect as the cluster owner / a superuser
/// (the CI service and the local dev cluster both do), which bypasses the
/// `accuracy_verdicts` FORCE-RLS policy; the row-level policy itself is
/// governed by the `app.org` GUC and is out of scope for these tests.
pub async fn insert_verdict(pool: &PgPool, project: ProjectId, v: &VerdictSeed<'_>) {
    sqlx::query(
        r#"
        INSERT INTO accuracy_verdicts
            (claim_id, entity, status, rationale, matched_fact, provider, severity,
             project_id, org_id, evaluated_at)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8,
                COALESCE($10, (SELECT org_id FROM projects WHERE id = $8)),
                now() - make_interval(mins => $9::int))
        "#,
    )
    .bind(Uuid::new_v4())
    .bind(v.entity)
    .bind(v.status)
    .bind(format!("rationale for {}", v.entity))
    .bind(v.matched_fact)
    .bind(v.provider)
    .bind(v.severity)
    .bind(uuid_of(project))
    .bind(v.age_minutes)
    .bind(v.org)
    .execute(pool)
    .await
    .expect("seed verdict");
}

/// Requires `DATABASE_URL`. Panics (the caller is an `#[ignore]` test) when it
/// is missing so a mis-configured live run cannot pass vacuously.
pub async fn seed_live() -> Seeded {
    let url =
        std::env::var("DATABASE_URL").expect("DATABASE_URL must be exported for live-DB tests");
    let pool = PgPool::connect(&url).await.expect("connect");
    let storage = anseo_storage::Storage::from_pool(pool.clone());
    storage.migrate().await.expect("migrate");

    let (project_a, name_a) = seed_project(&pool).await;
    let (project_b, name_b) = seed_project(&pool).await;
    let other_org = create_org(&pool).await;
    sqlx::query("UPDATE projects SET org_id = $1 WHERE id = $2")
        .bind(other_org)
        .bind(uuid_of(project_b))
        .execute(&pool)
        .await
        .expect("move project B into another org");
    let (project_c, name_c) = seed_project(&pool).await;
    let key_a = seed_key(&pool, project_a).await;
    let key_c = seed_key(&pool, project_c).await;

    // A: an older "unverifiable" row and a newer "inaccurate" row with every
    // optional column populated; plus a row with all optionals NULL.
    insert_verdict(
        &pool,
        project_a,
        &VerdictSeed {
            entity: "Acme",
            status: "unverifiable",
            matched_fact: None,
            provider: None,
            severity: "low",
            age_minutes: 60,
            org: None,
        },
    )
    .await;
    insert_verdict(
        &pool,
        project_a,
        &VerdictSeed {
            entity: "Acme",
            status: "inaccurate",
            matched_fact: Some("founded_year=2019"),
            provider: Some("openai"),
            severity: "high",
            age_minutes: 5,
            org: None,
        },
    )
    .await;
    // B: must never leak into A's list.
    insert_verdict(
        &pool,
        project_b,
        &VerdictSeed {
            entity: "Globex",
            status: "accurate",
            matched_fact: None,
            provider: Some("anthropic"),
            severity: "low",
            age_minutes: 1,
            org: None,
        },
    )
    .await;

    Seeded {
        app: router(state_with_pool(pool.clone(), project_a)),
        pool,
        project_a,
        project_b,
        project_c,
        key_a,
        key_c,
        name_a,
        name_b,
        name_c,
    }
}

pub fn key_header(key: &str) -> [(&str, &str); 1] {
    [(API_KEY_HEADER, key)]
}

/// Tenant request headers: API key + explicit project selector (the shared
/// test database holds many active projects, so the sole-project fallback
/// cannot apply).
pub fn tenant_headers<'a>(key: &'a str, project_name: &'a str) -> [(&'a str, &'a str); 2] {
    [(API_KEY_HEADER, key), (PROJECT_HEADER, project_name)]
}

// ─────────────────────────────────────────────────────────────────────────────
// OpenAPI schema validation (the subset of OpenAPI 3.0 the accuracy schemas use)
// ─────────────────────────────────────────────────────────────────────────────

pub fn load_spec() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../crates/wire-schema/openapi.json"
    );
    let raw = std::fs::read_to_string(path).expect("read crates/wire-schema/openapi.json");
    serde_json::from_str(&raw).expect("openapi.json is valid JSON")
}

/// Follow a local `#/...` `$ref`.
pub fn resolve<'a>(spec: &'a Value, schema: &'a Value) -> &'a Value {
    match schema.get("$ref").and_then(Value::as_str) {
        Some(r) => {
            let pointer = r.strip_prefix('#').expect("only local refs are supported");
            spec.pointer(pointer)
                .unwrap_or_else(|| panic!("dangling $ref {r}"))
        }
        None => schema,
    }
}

/// Validate `value` against `schema`. Returns human-readable violations
/// (empty = valid). Stricter than stock OpenAPI on purpose: an object that
/// carries a property the schema does not declare is a violation, so a
/// reshaped response fails even when the old fields are all still present.
pub fn validate(spec: &Value, schema: &Value, value: &Value, at: &str) -> Vec<String> {
    let schema = resolve(spec, schema);
    let mut errs = Vec::new();

    if value.is_null() {
        if schema.get("nullable").and_then(Value::as_bool) == Some(true) {
            return errs;
        }
        errs.push(format!("{at}: null is not allowed here"));
        return errs;
    }

    let ty = schema.get("type").and_then(Value::as_str);
    match ty {
        Some("string") => match value.as_str() {
            None => errs.push(format!("{at}: expected string, got {value}")),
            Some(s) => {
                if let Some(allowed) = schema.get("enum").and_then(Value::as_array) {
                    if !allowed.iter().any(|a| a.as_str() == Some(s)) {
                        errs.push(format!("{at}: {s:?} is not one of {allowed:?}"));
                    }
                }
                match schema.get("format").and_then(Value::as_str) {
                    Some("uuid") if Uuid::parse_str(s).is_err() => {
                        errs.push(format!("{at}: {s:?} is not a uuid"));
                    }
                    Some("date-time") if chrono::DateTime::parse_from_rfc3339(s).is_err() => {
                        errs.push(format!("{at}: {s:?} is not an RFC 3339 date-time"));
                    }
                    _ => {}
                }
            }
        },
        Some("integer") => {
            if !(value.is_i64() || value.is_u64()) {
                errs.push(format!("{at}: expected integer, got {value}"));
            }
        }
        Some("boolean") => {
            if !value.is_boolean() {
                errs.push(format!("{at}: expected boolean, got {value}"));
            }
        }
        Some("array") => match value.as_array() {
            None => errs.push(format!("{at}: expected array, got {value}")),
            Some(items) => {
                if let Some(item_schema) = schema.get("items") {
                    for (i, item) in items.iter().enumerate() {
                        errs.extend(validate(spec, item_schema, item, &format!("{at}[{i}]")));
                    }
                }
            }
        },
        Some("object") => match value.as_object() {
            None => errs.push(format!("{at}: expected object, got {value}")),
            Some(obj) => {
                let props = schema.get("properties").and_then(Value::as_object);
                if let Some(required) = schema.get("required").and_then(Value::as_array) {
                    for r in required.iter().filter_map(Value::as_str) {
                        if !obj.contains_key(r) {
                            errs.push(format!("{at}: missing required property `{r}`"));
                        }
                    }
                }
                for (k, v) in obj {
                    match props.and_then(|p| p.get(k)) {
                        Some(prop_schema) => {
                            errs.extend(validate(spec, prop_schema, v, &format!("{at}.{k}")));
                        }
                        None => errs.push(format!("{at}: undeclared property `{k}`")),
                    }
                }
            }
        },
        other => errs.push(format!("{at}: unsupported schema type {other:?}")),
    }
    errs
}
