//! Story 70.2 — API writes carry the owning organization, and API requests are
//! isolated under a NOSUPERUSER NOBYPASSRLS non-owner role.

#[path = "../../../crates/storage/tests/support/restricted.rs"]
mod restricted;

use std::collections::HashMap;
use std::io::{Read as _, Write as _};
use std::sync::Arc;

use anseo_api::routes::ingest::decide_contribution;
use anseo_api::{router, AppState};
use anseo_authz::policy::StoragePolicy;
use anseo_benchmark::{ProjectKek, RawPromptRun, SealedContribution, TERMS_VERSION};
use anseo_core::access::{AccessPolicy, CallerContext, Decision};
use anseo_core::api_key::{generate as gen_key, API_KEY_HEADER};
use anseo_core::{Config, InMemoryStore, ProjectId, PromptRunId, ProviderName};
use anseo_providers::{persistence::persist_records, Orchestrator, OrchestratorFilter};
use anseo_storage::repositories::anonymous_contributions::{
    AnonymousContributionRow, AnonymousContributionToStore,
};
use anseo_storage::repositories::api_keys::ApiKeyRepo;
use anseo_storage::repositories::benchmark_consent::ConsentTier;
use anseo_storage::repositories::contributions::IdentifiedContribution;
use anseo_storage::repositories::entities::EntityProjectMapping;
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
        Arc::new(restricted::app_storage(pool)),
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
    if let Some(login) = restricted::app_login(pool) {
        return sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_with(login)
            .await
            .expect("restricted login");
    }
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

    // A project created through the API carries its organization in both
    // columns.
    let (status, body) = call(
        &app,
        Method::POST,
        "/v1/projects",
        &a.key,
        a.brand,
        Some(json!({"name": "Hooli"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(project_orgs(&pool, "Hooli").await, (a.org, Some(a.org)));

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
    assert_eq!(project_orgs(&pool, "Umbrella").await, (a.org, Some(a.org)));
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

    let (status, body) = call(
        &app,
        Method::POST,
        "/v1/projects",
        &key,
        BRAND,
        Some(json!({"name": "self-host-second"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(
        project_orgs(&pool, "self-host-second").await,
        (default_org, None)
    );
}

async fn project_orgs(pool: &PgPool, name: &str) -> (Uuid, Option<Uuid>) {
    sqlx::query_as("SELECT org_id, organization_id FROM projects WHERE name = $1")
        .bind(name)
        .fetch_one(pool)
        .await
        .expect("project")
}

/// The guard's rejection reaches the client as a conflict.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn bundle_import_answers_conflict_when_the_parent_guard_rejects_a_row(pool: PgPool) {
    let admin = router_over(&pool, "Acme");
    let a = import_tenant(&pool, &admin, "Acme").await;
    let b = import_tenant(&pool, &admin, "Initech").await;

    // A's project is skipped as a duplicate; the new prompt under it is B's.
    let mut json = String::new();
    flate2::read::GzDecoder::new(a.bundle.as_slice())
        .read_to_string(&mut json)
        .expect("decompress");
    let mut document: Value = serde_json::from_str(&json).expect("bundle");
    document["projects"][0]["prompts"][0]["id"] = json!(Uuid::new_v4());
    // Prompt names are unique per project.
    document["projects"][0]["prompts"][0]["name"] = json!("another");
    document["projects"][0]["prompts"][0]["runs"] = json!([]);
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gzip.write_all(document.to_string().as_bytes())
        .expect("compress");

    let (status, body) = send(
        &admin,
        Method::POST,
        &format!("/v1/orgs/{}/import/bundle", b.org),
        OPERATOR_KEY,
        None,
        "application/gzip",
        gzip.finish().expect("compress"),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        body,
        json!({"error": "bundle ids belong to another organization"})
    );
    let prompts = orgs_of(&pool, "prompts").await;
    assert_eq!(prompts.len(), 2, "nothing was attached: {prompts:?}");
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

/// Record brand-visibility consent for `tenant` and, for each domain, one
/// identified contribution, through the repositories in the tenant's scope.
async fn identified(storage: &Storage, tenant: &Tenant, domains: &[&str]) {
    with_org(tenant.org, async {
        let consent = storage
            .benchmark_consent()
            .record_optin_tier(
                tenant.project,
                ConsentTier::BrandVisibility,
                TERMS_VERSION,
                None,
                None,
            )
            .await
            .expect("consent");
        for domain in domains {
            storage
                .entities()
                .upsert(domain, "Acme", "brand")
                .await
                .expect("entity");
            storage
                .contributions()
                .insert(&IdentifiedContribution {
                    project_id: tenant.project,
                    project_hmac: "h".into(),
                    consent_record_id: consent,
                    verification_token: "t".into(),
                    terms_version: TERMS_VERSION.into(),
                    entity_domain: domain.to_string(),
                })
                .await
                .expect("contribution");
        }
    })
    .await
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn operator_readers_see_both_organizations_contributions(pool: PgPool) {
    const SHARED: &str = "shared.example";
    const ONLY_B: &str = "only-b.example";
    let admin = router_over(&pool, "Acme");
    let a = import_tenant(&pool, &admin, "Acme").await;
    let b = import_tenant(&pool, &admin, "Initech").await;
    // Consented but never contributed: the control for the KEK status.
    let c = import_tenant(&pool, &admin, "Globex").await;
    let runtime = restricted(&pool).await;
    let storage = Storage::from_pool(runtime.clone());
    identified(&storage, &a, &[SHARED]).await;
    identified(&storage, &b, &[SHARED, ONLY_B]).await;
    identified(&storage, &c, &[]).await;

    let owners: Vec<Uuid> = sqlx::query_scalar("SELECT org_id FROM contributions ORDER BY org_id")
        .fetch_all(&pool)
        .await
        .expect("owners");
    let mut expected = vec![a.org, b.org, b.org];
    expected.sort();
    assert_eq!(owners, expected);
    let unscoped: i64 = sqlx::query_scalar("SELECT count(*) FROM contributions")
        .fetch_one(&runtime)
        .await
        .expect("unscoped");
    assert_eq!(unscoped, 0, "row security applies to this role");

    let uuid = |t: &Tenant| Uuid::from_bytes(t.project.0.to_bytes()).to_string();
    let entities = storage.entities();
    let mut both = vec![uuid(&a), uuid(&b)];
    both.sort();
    assert_eq!(
        entities.project_for_domain(SHARED).await.expect("shared"),
        EntityProjectMapping::Ambiguous { project_ids: both }
    );
    assert_eq!(
        entities.project_for_domain(ONLY_B).await.expect("only b"),
        EntityProjectMapping::Unique(uuid(&b))
    );

    let app = router_over(&runtime, "Acme");
    let (status, body) = send(
        &app,
        Method::GET,
        "/v1/operator/consent/kek-status",
        OPERATOR_KEY,
        None,
        "application/json",
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // No KEK exists, so only an identified contribution reads as shredded.
    let status_of = |t: &Tenant| {
        body["projects"]
            .as_array()
            .expect("projects")
            .iter()
            .find(|p| p["project_id"] == t.project.to_string())
            .map(|p| p["status"].clone())
    };
    for (tenant, expected) in [(&a, "shredded"), (&b, "shredded"), (&c, "pending")] {
        assert_eq!(status_of(tenant), Some(json!(expected)), "{body}");
    }

    assert_eq!(entities.erase(SHARED).await.expect("erase").entity_rows, 1);
    let links: Vec<(Uuid, Option<String>)> = sqlx::query_as(
        "SELECT org_id, entity_domain FROM contributions ORDER BY entity_domain NULLS FIRST",
    )
    .fetch_all(&pool)
    .await
    .expect("links");
    let mut delinked: Vec<Uuid> = links
        .iter()
        .filter(|(_, domain)| domain.is_none())
        .map(|(org, _)| *org)
        .collect();
    delinked.sort();
    let mut tenants = vec![a.org, b.org];
    tenants.sort();
    assert_eq!(delinked, tenants, "{links:?}");
    assert_eq!(links[2], (b.org, Some(ONLY_B.to_string())));
}

/// Every object key in `value`, at any depth.
fn keys(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (key, inner) in map {
                out.push(key.clone());
                keys(inner, out);
            }
        }
        Value::Array(items) => items.iter().for_each(|item| keys(item, out)),
        _ => {}
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn anonymous_contributions_export_no_organization(pool: PgPool) {
    let admin = router_over(&pool, "Acme");
    let a = import_tenant(&pool, &admin, "Acme").await;
    let storage = Storage::from_pool(restricted(&pool).await);
    let run: Uuid = sqlx::query_scalar("SELECT id FROM prompt_runs")
        .fetch_one(&pool)
        .await
        .expect("run");
    let run = PromptRunId(ulid::Ulid::from_bytes(*run.as_bytes()));

    // The same redact-and-seal step ingest runs, and the same serialization it
    // stores.
    let kek =
        ProjectKek::load_or_create(&InMemoryStore::durable_for_tests(), &a.project.to_string())
            .expect("kek");
    let (_, sealed) = decide_contribution(
        true,
        TERMS_VERSION,
        Some(&kek),
        RawPromptRun {
            project_id: a.project.to_string(),
            prompt_slug: "vector-db".into(),
            provider: "openai".into(),
            model: "m".into(),
            observed_at: chrono::Utc::now(),
            observed_rank: Some(1),
            citation_domains: vec!["example.com".into()],
            brand_name: a.brand.into(),
            raw_response_text: "text".into(),
            api_key_used: "unused".into(),
            ip_address: "192.0.2.1".into(),
        },
    );
    let sealed = sealed.expect("sealed");
    let wire = serde_json::to_value(&sealed).expect("sealed json");
    let row = with_org(a.org, async {
        let consent = storage
            .benchmark_consent()
            .record_optin(a.project, TERMS_VERSION, None, None)
            .await
            .expect("consent");
        storage
            .anonymous_contributions()
            .insert(&AnonymousContributionToStore {
                prompt_run_id: run,
                project_id: a.project,
                project_hmac: sealed.project_hmac.clone(),
                consent_record_id: consent,
                terms_version: TERMS_VERSION.into(),
                sealed_payload: wire.clone(),
            })
            .await
            .expect("store");
        storage
            .anonymous_contributions()
            .by_prompt_run(run)
            .await
            .expect("read")
            .expect("row")
    })
    .await;

    // Exhaustive on purpose: an `org_id` field on the row stops this compiling.
    let AnonymousContributionRow {
        id: _,
        prompt_run_id: _,
        project_id: _,
        project_hmac: _,
        consent_record_id: _,
        terms_version: _,
        sealed_payload,
        created_at: _,
    } = row;
    assert_eq!(sealed_payload, wire);

    let reopened: SealedContribution =
        serde_json::from_value(sealed_payload.clone()).expect("sealed");
    let payload = serde_json::to_value(kek.open(&reopened).expect("open")).expect("payload json");
    for document in [&sealed_payload, &wire, &payload] {
        let mut found = Vec::new();
        keys(document, &mut found);
        assert!(!found.is_empty(), "{document}");
        for forbidden in ["org_id", "organization_id"] {
            assert!(!found.iter().any(|k| k == forbidden), "{document}");
        }
        assert!(
            !document.to_string().contains(&a.org.to_string()),
            "{document}"
        );
    }
}
