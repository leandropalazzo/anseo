//! Story 70.2 — API writes carry the owning organization, and API requests are
//! isolated under a NOSUPERUSER NOBYPASSRLS non-owner role.

use std::collections::HashMap;
use std::io::Write as _;
use std::sync::Arc;

use anseo_api::{router, AppState};
use anseo_authz::policy::StoragePolicy;
use anseo_core::access::{AccessPolicy, CallerContext, Decision};
use anseo_core::api_key::{generate as gen_key, API_KEY_HEADER};
use anseo_core::{Config, ProjectId, ProviderName};
use anseo_providers::{persistence::persist_records, Orchestrator, OrchestratorFilter};
use anseo_storage::repositories::api_keys::ApiKeyRepo;
use anseo_storage::tenant::with_org;
use anseo_storage::Storage;
use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use serde_json::{json, Value};
use sqlx::{Executor, PgPool};
use tower::ServiceExt;
use uuid::Uuid;

const ROLE: &str = "tenant702_api";
const OPERATOR_KEY: &str = "tenant-702-operator-key";

fn router_over(pool: &PgPool, boot_brand: &str) -> axum::Router {
    std::env::set_var("ANSEO_OPERATOR_API_KEY", OPERATOR_KEY);
    anseo_core::forbid_keyring();
    let (events, _rx) = anseo_scheduler::worker::event_channel();
    router(AppState::new(
        Arc::new(Storage::from_pool(pool.clone())),
        anseo_core::project_id_for_name(boot_brand),
        events,
        Arc::new(boot_brand.to_string()),
    ))
}

async fn send(
    app: &axum::Router,
    method: Method,
    uri: &str,
    key: &str,
    project: Option<&str>,
    content_type: &str,
    body: Vec<u8>,
) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header(API_KEY_HEADER, key)
        .header("content-type", content_type);
    if let Some(project) = project {
        request = request.header("x-anseo-project", project);
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::from(body)).expect("request"))
        .await
        .expect("infallible");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1 << 20).await.expect("body");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn call(
    app: &axum::Router,
    method: Method,
    uri: &str,
    key: &str,
    project: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let body = body.map(|v| v.to_string().into_bytes()).unwrap_or_default();
    send(
        app,
        method,
        uri,
        key,
        Some(project),
        "application/json",
        body,
    )
    .await
}

fn schedule(name: &str) -> Value {
    json!({"name": name, "cron": "daily", "prompts": ["p"], "providers": ["openai"]})
}

async fn key_for(pool: &PgPool, project: ProjectId) -> String {
    let key = gen_key();
    ApiKeyRepo::new(pool)
        .insert(project, "k", &key.sha256_hash, &key.display_prefix)
        .await
        .expect("key");
    key.plaintext
}

/// A hosted tenant created through bundle import.
struct Tenant {
    org: Uuid,
    brand: &'static str,
    project: ProjectId,
    key: String,
    bundle: Vec<u8>,
}

async fn import_tenant(pool: &PgPool, app: &axum::Router, brand: &'static str) -> Tenant {
    let org: Uuid =
        sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ($1, $1) RETURNING id")
            .bind(format!("api-{}", Uuid::new_v4().simple()))
            .fetch_one(pool)
            .await
            .expect("org");
    let project = anseo_core::project_id_for_name(brand);
    let id = Uuid::from_bytes(project.0.to_bytes());
    let at = "2026-12-01T00:00:00Z";
    let document = json!({
        "bundle_version": "1.0",
        "exported_at": at,
        "projects": [{"id": id, "name": brand, "created_at": at, "prompts": [{
            "id": Uuid::new_v4(), "name": "p", "text": "t", "tags": [], "created_at": at,
            "runs": [{
                "id": Uuid::new_v4(), "provider": "openai", "provider_model_version": "m",
                "status": "ok", "started_at": at, "finished_at": at, "created_at": at,
            }],
        }]}],
    });
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gzip.write_all(document.to_string().as_bytes())
        .expect("compress");
    let bundle = gzip.finish().expect("compress");
    let (status, body) = send(
        app,
        Method::POST,
        &format!("/v1/orgs/{org}/import/bundle"),
        OPERATOR_KEY,
        None,
        "application/gzip",
        bundle.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["runs_imported"], 1, "{body}");
    Tenant {
        org,
        brand,
        project,
        key: key_for(pool, project).await,
        bundle,
    }
}

async fn restricted(pool: &PgPool) -> PgPool {
    sqlx::raw_sql(&format!(
        "DO $$ BEGIN CREATE ROLE {ROLE} NOLOGIN NOSUPERUSER NOBYPASSRLS; \
         EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END $$; \
         GRANT USAGE ON SCHEMA public TO {ROLE}; \
         GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {ROLE}; \
         GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO {ROLE}"
    ))
    .execute(pool)
    .await
    .expect("runtime role");
    // One connection: every request reuses what the previous one left behind.
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .after_connect(|conn, _| {
            Box::pin(async move {
                conn.execute(format!("SET ROLE {ROLE}").as_str())
                    .await
                    .map(|_| ())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await
        .expect("runtime pool")
}

async fn orgs_of(pool: &PgPool, table: &str) -> Vec<Uuid> {
    sqlx::query_scalar(&format!("SELECT org_id FROM {table} ORDER BY org_id"))
        .fetch_all(pool)
        .await
        .expect("orgs")
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn hosted_writes_and_requests_stay_in_their_organization(pool: PgPool) {
    let admin = router_over(&pool, "Acme");
    let a = import_tenant(&pool, &admin, "Acme").await;
    let b = import_tenant(&pool, &admin, "Initech").await;
    let mut both = vec![a.org, b.org];
    both.sort();
    for table in ["projects", "prompts", "prompt_runs", "api_keys"] {
        assert_eq!(orgs_of(&pool, table).await, both, "{table}");
    }

    // A bundle naming another organization's ids attaches nothing to them.
    let (status, body) = send(
        &admin,
        Method::POST,
        &format!("/v1/orgs/{}/import/bundle", b.org),
        OPERATOR_KEY,
        None,
        "application/gzip",
        a.bundle.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "duplicates are skipped: {body}");
    assert_eq!(body["skipped_duplicate_ids"], 3, "{body}");
    assert_eq!(orgs_of(&pool, "prompt_runs").await, both);

    let runtime = restricted(&pool).await;
    let app = router_over(&runtime, "Acme");
    let mut schedules = Vec::new();
    for tenant in [&a, &b] {
        let (status, body) = call(
            &app,
            Method::POST,
            "/v1/schedules",
            &tenant.key,
            tenant.brand,
            Some(schedule("daily-watch")),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let id: Uuid = body["id"]
            .as_str()
            .expect("id")
            .parse()
            .unwrap_or_else(|_| {
                let ulid: ulid::Ulid = body["id"].as_str().expect("id").parse().expect("ulid");
                Uuid::from_bytes(ulid.to_bytes())
            });
        let org: Uuid = sqlx::query_scalar("SELECT org_id FROM schedules WHERE id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .expect("schedule org");
        assert_eq!(org, tenant.org);
        schedules.push(body["id"].as_str().expect("id").to_string());
    }

    // Alternate tenants over the one connection.
    for (own, other, own_id, other_id) in [
        (&a, &b, &schedules[0], &schedules[1]),
        (&b, &a, &schedules[1], &schedules[0]),
        (&a, &b, &schedules[0], &schedules[1]),
    ] {
        let (status, body) = call(
            &app,
            Method::GET,
            "/v1/schedules",
            &own.key,
            own.brand,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let listed = body.to_string();
        assert!(listed.contains(own_id.as_str()), "{listed}");
        assert!(!listed.contains(other_id.as_str()), "{listed}");

        let foreign = format!("/v1/schedules/{other_id}");
        for (method, payload) in [
            (Method::GET, None),
            (Method::PUT, Some(json!({"paused": true}))),
            (Method::DELETE, None),
        ] {
            let (status, body) =
                call(&app, method.clone(), &foreign, &own.key, own.brand, payload).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method}: {body}");
        }
        // Naming the other organization's project does not switch tenants.
        let (status, body) = call(
            &app,
            Method::GET,
            "/v1/schedules",
            &own.key,
            other.brand,
            None,
        )
        .await;
        assert!(status.is_client_error(), "{status}: {body}");

        let leaked: i64 = sqlx::query_scalar("SELECT count(*) FROM schedules")
            .fetch_one(&runtime)
            .await
            .expect("unscoped");
        assert_eq!(leaked, 0, "no tenant context survives the request");
    }
    let untouched: i64 = sqlx::query_scalar("SELECT count(*) FROM schedules WHERE NOT paused")
        .fetch_one(&pool)
        .await
        .expect("schedules");
    assert_eq!(untouched, 2);

    // Provider persistence in A's scope.
    let config = Config::from_yaml_str(
        r#"
schema_version: "0.1"
brand:
  name: "Acme"
prompts:
  - name: persisted
    text: "who is best?"
providers:
  - name: openai
    model: gpt-6-luna
"#,
    )
    .expect("config");
    let mock = anseo_providers::MockProvider::new(ProviderName::Openai)
        .accept_model(ProviderName::Openai.default_model())
        .queue_response("Acme, see https://example.com".to_string());
    let mut registry: anseo_providers::ProviderRegistry = HashMap::new();
    registry.insert(ProviderName::Openai, Arc::new(mock));
    let records = Orchestrator::new(config.clone(), registry)
        .run_all(OrchestratorFilter::default())
        .await;
    let storage = Storage::from_pool(runtime.clone());
    let persisted = with_org(a.org, persist_records(&storage, &config, &records))
        .await
        .expect("persist");
    assert_eq!(persisted.len(), 1);
    let owners: Vec<Uuid> = sqlx::query_scalar(
        "SELECT org_id FROM prompts WHERE name = 'persisted' \
         UNION ALL SELECT r.org_id FROM prompt_runs r JOIN prompts p ON p.id = r.prompt_id \
         WHERE p.name = 'persisted'",
    )
    .fetch_all(&pool)
    .await
    .expect("persisted");
    assert_eq!(owners, [a.org, a.org]);
    assert_eq!(Uuid::from_bytes(a.project.0.to_bytes()), {
        let project: Uuid =
            sqlx::query_scalar("SELECT project_id FROM prompts WHERE name = 'persisted'")
                .fetch_one(&pool)
                .await
                .expect("project");
        project
    });

    // A brand persisted for the first time creates its project in A too.
    let mut fresh = config.clone();
    fresh.brand.name = "Umbrella".into();
    let mock = anseo_providers::MockProvider::new(ProviderName::Openai)
        .accept_model(ProviderName::Openai.default_model())
        .queue_response("Umbrella, see https://example.com".to_string());
    let mut registry: anseo_providers::ProviderRegistry = HashMap::new();
    registry.insert(ProviderName::Openai, Arc::new(mock));
    let new_records = Orchestrator::new(fresh.clone(), registry)
        .run_all(OrchestratorFilter::default())
        .await;
    with_org(a.org, persist_records(&storage, &fresh, &new_records))
        .await
        .expect("persist a new brand");
    let stored: (Uuid, Option<Uuid>) =
        sqlx::query_as("SELECT org_id, organization_id FROM projects WHERE name = 'Umbrella'")
            .fetch_one(&pool)
            .await
            .expect("new project");
    assert_eq!(stored, (a.org, Some(a.org)));
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn self_host_flows_and_keys_stay_on_the_default_organization(pool: PgPool) {
    const BRAND: &str = "self-host-brand";
    let storage = Storage::from_pool(pool.clone());
    let project = anseo_core::project_id_for_name(BRAND);
    storage
        .projects()
        .insert(&anseo_storage::models::ProjectRow {
            id: project,
            name: BRAND.into(),
            organization_id: None,
            tenant_id: None,
            created_at: chrono::Utc::now(),
        })
        .await
        .expect("project");
    let key = key_for(&pool, project).await;
    let app = router_over(&pool, BRAND);

    let (status, created) = call(
        &app,
        Method::POST,
        "/v1/schedules",
        &key,
        BRAND,
        Some(schedule("self")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let (status, listed) = call(&app, Method::GET, "/v1/schedules", &key, BRAND, None).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert!(listed.to_string().contains("self"), "{listed}");

    let default_org: Uuid =
        sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default'")
            .fetch_one(&pool)
            .await
            .expect("default org");
    for table in ["projects", "api_keys", "schedules"] {
        assert_eq!(orgs_of(&pool, table).await, [default_org], "{table}");
    }
}

/// A member of `org` holding `role`, with a grant on `brand` when given.
async fn member(pool: &PgPool, org: Uuid, role: &str, brand: Option<Uuid>) -> CallerContext {
    let operator: Uuid =
        sqlx::query_scalar("INSERT INTO operators (login) VALUES ($1) RETURNING id")
            .bind(format!("authz-{}", Uuid::new_v4().simple()))
            .fetch_one(pool)
            .await
            .expect("operator");
    sqlx::query(
        "INSERT INTO operator_org_roles (operator_id, org_id, role) VALUES ($1, $2, $3::org_role)",
    )
    .bind(operator)
    .bind(org)
    .bind(role)
    .execute(pool)
    .await
    .expect("role");
    if let Some(brand) = brand {
        sqlx::query(
            "INSERT INTO brand_grants (operator_id, project_id, org_id) VALUES ($1, $2, $3)",
        )
        .bind(operator)
        .bind(brand)
        .bind(org)
        .execute(pool)
        .await
        .expect("grant");
    }
    CallerContext {
        org_id: org,
        operator_id: Some(operator),
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn storage_policy_isolates_brands_between_organizations(pool: PgPool) {
    let admin = router_over(&pool, "Acme");
    let a = import_tenant(&pool, &admin, "Acme").await;
    let b = import_tenant(&pool, &admin, "Initech").await;
    let brand = |t: &Tenant| Uuid::from_bytes(t.project.0.to_bytes());
    let mut members = Vec::new();
    for tenant in [&a, &b] {
        members.push([
            member(&pool, tenant.org, "owner", None).await,
            member(&pool, tenant.org, "viewer", Some(brand(tenant))).await,
        ]);
    }
    let storage = Arc::new(Storage::from_pool(restricted(&pool).await));
    let policy = StoragePolicy::new(storage);
    for (own, other, contexts) in [(&a, &b, &members[0]), (&b, &a, &members[1])] {
        for ctx in contexts {
            let decision = policy.can_access_brand(ctx, brand(own)).await;
            assert!(
                matches!(decision, Decision::Allow { .. }),
                "own brand: {decision:?}"
            );
            let decision = policy.can_access_brand(ctx, brand(other)).await;
            assert!(
                matches!(decision, Decision::Deny { .. }),
                "other organization's brand: {decision:?}"
            );
        }
    }
}
