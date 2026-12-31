//! Story 61.1 — `POST /v1/projects/:project_id/prompts/bulk`.
//!
//! Requests run against a pool acting as a NOSUPERUSER NOBYPASSRLS role, so
//! row security is what separates the organizations.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use anseo_api::billing_gate::BillingCreditGate;
use anseo_api::middleware::workos_auth::AccessTokenVerifier;
use anseo_api::{router, AppState};
use anseo_authn::{WorkOsConfig, WorkOsTokenVerifier};
use anseo_core::{project_id_for_name, Config, ProjectId, PromptId, ProviderName};
use anseo_providers::mock::MockProvider;
use anseo_providers::ProviderRegistry;
use anseo_storage::models::{ProjectRow, PromptRow};
use anseo_storage::Storage;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
use rsa::pkcs1::EncodeRsaPrivateKey;
use rsa::traits::PublicKeyParts;
use rsa::RsaPrivateKey;
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::{Executor, PgPool};
use tower::ServiceExt;
use uuid::Uuid;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

const APP_ROLE: &str = "rls_bulk_app";
const ISSUER: &str = "https://auth.example.test";
const CLIENT_ID: &str = "client_test";

// ---- hosted sign-in harness (as in `workos_auth.rs`) -------------------------

fn rsa_key() -> &'static RsaPrivateKey {
    static KEY: OnceLock<RsaPrivateKey> = OnceLock::new();
    KEY.get_or_init(|| RsaPrivateKey::new(&mut rand::thread_rng(), 2048).expect("rsa key"))
}

fn token(sub: &str, org: &str, role: &str) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let claims = json!({
        "sub": sub, "sid": "session_1", "iss": ISSUER, "client_id": CLIENT_ID,
        "iat": now, "exp": now + 600, "org_id": org, "role": role,
    });
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some("k1".into());
    let der = rsa_key().to_pkcs1_der().unwrap();
    encode(&header, &claims, &EncodingKey::from_rsa_der(der.as_bytes())).unwrap()
}

#[cfg(feature = "workos")]
fn port(verifier: WorkOsTokenVerifier) -> Arc<dyn AccessTokenVerifier> {
    Arc::new(verifier)
}

#[cfg(not(feature = "workos"))]
fn port(verifier: WorkOsTokenVerifier) -> Arc<dyn AccessTokenVerifier> {
    use anseo_api::middleware::workos_auth::{AccessClaims, TokenRejected};

    struct TestVerifier(WorkOsTokenVerifier);

    #[async_trait::async_trait]
    impl AccessTokenVerifier for TestVerifier {
        async fn verify(&self, token: &str) -> Result<AccessClaims, TokenRejected> {
            let claims = self
                .0
                .verify(token)
                .await
                .map_err(|e| TokenRejected(e.to_string()))?;
            Ok(AccessClaims {
                sub: claims.sub,
                org_id: claims.org_id,
                role: claims.role,
            })
        }
    }

    Arc::new(TestVerifier(verifier))
}

async fn verifier() -> (MockServer, Arc<dyn AccessTokenVerifier>) {
    let server = MockServer::start().await;
    let public = rsa_key().to_public_key();
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "keys": [{
            "kty": "RSA", "kid": "k1",
            "n": URL_SAFE_NO_PAD.encode(public.n().to_bytes_be()),
            "e": URL_SAFE_NO_PAD.encode(public.e().to_bytes_be()),
        }]})))
        .mount(&server)
        .await;
    let verifier = WorkOsTokenVerifier::from_config(WorkOsConfig {
        client_id: CLIENT_ID.into(),
        issuer: Some(ISSUER.into()),
        jwks_url: Some(format!("{}/jwks", server.uri())),
        ..Default::default()
    })
    .await
    .unwrap();
    (server, port(verifier))
}

async fn restricted_pool(admin: &PgPool, connections: u32) -> PgPool {
    admin
        .execute(
            format!(
                "DO $$ BEGIN \
                    CREATE ROLE {APP_ROLE} NOLOGIN NOSUPERUSER NOBYPASSRLS; \
                 EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; \
                 END $$"
            )
            .as_str(),
        )
        .await
        .expect("create role");
    admin
        .execute(
            format!(
                "GRANT USAGE ON SCHEMA public TO {APP_ROLE}; \
                 GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {APP_ROLE}; \
                 GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO {APP_ROLE}"
            )
            .as_str(),
        )
        .await
        .expect("grant");
    PgPoolOptions::new()
        .max_connections(connections)
        .after_connect(|conn, _| {
            Box::pin(async move {
                conn.execute(format!("SET ROLE {APP_ROLE}").as_str())
                    .await?;
                Ok(())
            })
        })
        .connect_with((*admin.connect_options()).clone())
        .await
        .expect("restricted pool")
}

struct Hosted {
    _idp: MockServer,
    pool: PgPool,
    api: Router,
}

async fn hosted_with(admin: &PgPool, connections: u32) -> Hosted {
    let (idp, verifier) = verifier().await;
    let pool = restricted_pool(admin, connections).await;
    let (events, _) = tokio::sync::broadcast::channel(8);
    let state = AppState::new(
        Arc::new(Storage::from_pool(pool.clone())),
        ProjectId::new(),
        events,
        Arc::new("unused".to_string()),
    )
    .with_workos(verifier);
    Hosted {
        _idp: idp,
        pool,
        api: router(state),
    }
}

async fn hosted(admin: &PgPool) -> Hosted {
    hosted_with(admin, 1).await
}

// ---- fixtures -----------------------------------------------------------------

struct Tenant {
    org: Uuid,
    workos_org: String,
    brand: String,
    project: ProjectId,
}

impl Tenant {
    fn project_uuid(&self) -> Uuid {
        uuid_of(self.project)
    }

    fn bulk_uri(&self) -> String {
        bulk_uri(self.project)
    }
}

fn uuid_of(project: ProjectId) -> Uuid {
    Uuid::from_bytes(project.into_ulid().to_bytes())
}

fn bulk_uri(project: ProjectId) -> String {
    format!("/v1/projects/{project}/prompts/bulk")
}

async fn add_project(admin: &PgPool, org: Uuid, name: &str) -> ProjectId {
    let project = project_id_for_name(name);
    Storage::from_pool(admin.clone())
        .projects()
        .insert(&ProjectRow {
            id: project,
            name: name.into(),
            organization_id: None,
            tenant_id: None,
            created_at: chrono::Utc::now(),
        })
        .await
        .unwrap();
    sqlx::query("UPDATE projects SET org_id = $1 WHERE id = $2")
        .bind(org)
        .bind(project)
        .execute(admin)
        .await
        .unwrap();
    project
}

async fn set_plan(admin: &PgPool, org: Uuid, plan: &str) {
    sqlx::query(
        "INSERT INTO org_entitlements (org_id, plan, seat_count) VALUES ($1, $2, 1) \
         ON CONFLICT (org_id) DO UPDATE SET plan = EXCLUDED.plan",
    )
    .bind(org)
    .bind(plan)
    .execute(admin)
    .await
    .unwrap();
}

/// An organization on `plan` with one project holding the prompt `q`.
async fn tenant(admin: &PgPool, tag: &str, plan: &str) -> Tenant {
    let workos_org = format!("org_01{tag}");
    let org: Uuid = sqlx::query_scalar(
        "INSERT INTO organizations (slug, name, workos_org_id) VALUES ($1, $1, $2) RETURNING id",
    )
    .bind(format!("org-{tag}"))
    .bind(&workos_org)
    .fetch_one(admin)
    .await
    .unwrap();
    set_plan(admin, org, plan).await;
    let brand = format!("brand-{tag}");
    let project = add_project(admin, org, &brand).await;
    let prompt = PromptId::new();
    Storage::from_pool(admin.clone())
        .prompts()
        .insert(&PromptRow {
            id: prompt,
            project_id: project,
            name: format!("prompt-{tag}"),
            text: "q".into(),
            tags: vec![],
            organization_id: None,
            tenant_id: None,
            created_at: chrono::Utc::now(),
        })
        .await
        .unwrap();
    sqlx::query("UPDATE prompts SET org_id = $1 WHERE project_id = $2")
        .bind(org)
        .bind(project)
        .execute(admin)
        .await
        .unwrap();
    Tenant {
        org,
        workos_org,
        brand,
        project,
    }
}

/// A member of the tenant, granted its project unless `grant` is false.
async fn member(admin: &PgPool, sub: &str, role: &str, t: &Tenant, grant: bool) -> String {
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO operators (login, workos_user_id) VALUES ($1, $1) RETURNING id",
    )
    .bind(sub)
    .fetch_one(admin)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO operator_org_roles (operator_id, org_id, role) VALUES ($1, $2, $3::org_role)",
    )
    .bind(id)
    .bind(t.org)
    .bind(role)
    .execute(admin)
    .await
    .unwrap();
    if grant {
        sqlx::query(
            "INSERT INTO brand_grants (operator_id, project_id, org_id) VALUES ($1, $2, $3)",
        )
        .bind(id)
        .bind(t.project)
        .bind(t.org)
        .execute(admin)
        .await
        .unwrap();
    }
    token(sub, &t.workos_org, role)
}

async fn api_key(admin: &PgPool, org: Uuid, project: ProjectId) -> String {
    let key = anseo_core::api_key::generate();
    let id = Storage::from_pool(admin.clone())
        .api_keys()
        .insert(project, "test", &key.sha256_hash, &key.display_prefix)
        .await
        .unwrap();
    sqlx::query("UPDATE api_keys SET org_id = $1 WHERE id = $2")
        .bind(org)
        .bind(id)
        .execute(admin)
        .await
        .unwrap();
    key.plaintext
}

// ---- requests -----------------------------------------------------------------

enum Auth<'a> {
    Bearer(&'a str),
    Key(&'a str),
    Both(&'a str, &'a str),
}

async fn post(api: &Router, uri: &str, auth: Auth<'_>, body: &Value) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json");
    request = match auth {
        Auth::Bearer(t) => request.header("authorization", format!("Bearer {t}")),
        Auth::Key(k) => request.header("x-anseo-api-key", k),
        Auth::Both(t, k) => request
            .header("authorization", format!("Bearer {t}"))
            .header("x-anseo-api-key", k),
    };
    let response = api
        .clone()
        .oneshot(request.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 22)
        .await
        .unwrap();
    let body = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    (status, body)
}

fn luna() -> Value {
    json!({"provider": "openai", "model": "gpt-6-luna"})
}

fn prompt(text: &str, cadence: &str) -> Value {
    json!({"text": text, "cadence": cadence, "engines": [luna()]})
}

fn prompts(count: usize, cadence: &str) -> Vec<Value> {
    (0..count)
        .map(|i| prompt(&format!("question {i}"), cadence))
        .collect()
}

/// Rows of the four tables an import can touch.
async fn written(admin: &PgPool) -> [i64; 4] {
    let mut counts = [0; 4];
    for (count, table) in counts.iter_mut().zip([
        "prompts",
        "schedules",
        "prompt_bulk_imports",
        "scheduled_run_slots",
    ]) {
        *count = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}"))
            .fetch_one(admin)
            .await
            .unwrap();
    }
    counts
}

fn errors(body: &Value) -> Vec<(Option<u64>, String, String)> {
    body["errors"]
        .as_array()
        .unwrap_or_else(|| panic!("no errors in {body}"))
        .iter()
        .map(|e| {
            (
                e["index"].as_u64(),
                e["field"].as_str().unwrap().to_string(),
                e["code"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

// ---- tests --------------------------------------------------------------------

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn dry_run_estimates_in_qcr_and_writes_nothing(admin: PgPool) {
    let a = tenant(&admin, "aaa", "pro").await;
    let owner = member(&admin, "user_a", "owner", &a, true).await;
    let app = hosted(&admin).await;
    let before = written(&admin).await;

    let engines = json!([
        {"provider": "perplexity", "model": "sonar-large-online-128k"},
        {"provider": "perplexity", "model": "sonar-small-online-128k"},
    ]);
    let batch: Vec<Value> = (0..30)
        .map(|i| json!({"text": format!("question {i}"), "cadence": "2x_week", "engines": engines}))
        .collect();
    let body = json!({"dry_run": true, "idempotency_key": "dry", "prompts": batch});
    let (status, got) = post(&app.api, &a.bulk_uri(), Auth::Bearer(&owner), &body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(got["dry_run"], true);
    assert_eq!(got["prompts_saved"], 0);
    assert_eq!(got["schedules"], json!([]));
    let estimate = &got["estimate"];
    // 30 prompts × 2 engines × 8 runs × 8 qcr.
    assert_eq!(estimate["monthly_qcr"], 3_840);
    assert_eq!(estimate["monthly_credits"], "960");
    assert_eq!(
        estimate["cadence_factors"],
        json!({"daily": 30, "2x_week": 8, "weekly": 4})
    );
    assert_eq!(estimate["engines"][0]["qcr"], 8);
    assert_eq!(estimate["engines"][0]["tier"], "tier2_fast_search");
    assert_eq!(estimate["cadence_subtotals"][0]["monthly_qcr"], 3_840);
    assert_eq!(written(&admin).await, before);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_valid_batch_is_saved_with_its_metadata_and_one_schedule_per_cadence(admin: PgPool) {
    let a = tenant(&admin, "aaa", "pro").await;
    let owner = member(&admin, "user_a", "owner", &a, true).await;
    let app = hosted(&admin).await;
    let body = json!({"prompts": [
        {"name": "crm", "text": "best crm?", "topic_tag": "crm", "persona": "founder",
         "country_code": "IT", "cadence": "daily", "engines": [
            luna(), {"provider": "openai", "model": "gpt-4o", "search": true},
         ]},
        {"text": "best erp?", "cadence": "weekly", "engines": [luna()]},
        {"text": "best hr tool?", "cadence": "weekly", "engines": [
            {"provider": "anthropic", "model": "claude-haiku-5-5"},
        ]},
    ]});
    let (status, got) = post(&app.api, &a.bulk_uri(), Auth::Bearer(&owner), &body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(got["prompts_saved"], 3);
    let names: Vec<&str> = got["schedules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["bulk-daily", "bulk-weekly"]);
    assert_eq!(got["estimate"]["monthly_qcr"], 30 * (4 + 40) + 4 * 4 * 2);

    let row: (String, String, String, String, Value, Uuid) = sqlx::query_as(
        "SELECT topic_tag, persona, country_code::text, cadence, engines, org_id \
         FROM prompts WHERE name = 'crm'",
    )
    .fetch_one(&admin)
    .await
    .unwrap();
    assert_eq!(
        (
            row.0.as_str(),
            row.1.as_str(),
            row.2.as_str(),
            row.3.as_str()
        ),
        ("crm", "founder", "IT", "daily")
    );
    assert_eq!(
        row.4[1],
        json!({"provider": "openai", "model": "gpt-4o", "search": true})
    );
    assert_eq!(row.5, a.org);

    let schedule: (String, Value, Value, String, Uuid) = sqlx::query_as(
        "SELECT cadence, prompts, providers, credential_mode, org_id \
         FROM schedules WHERE name = 'bulk-weekly'",
    )
    .fetch_one(&admin)
    .await
    .unwrap();
    assert_eq!(schedule.0, "weekly");
    assert_eq!(schedule.1.as_array().unwrap().len(), 2);
    assert_eq!(schedule.2.as_array().unwrap().len(), 2);
    assert_eq!((schedule.3.as_str(), schedule.4), ("managed", a.org));

    // A later import joins the existing schedule.
    let more = json!({"prompts": [prompt("best cms?", "weekly")]});
    let (status, again) = post(&app.api, &a.bulk_uri(), Auth::Bearer(&owner), &more).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["schedules"][0]["id"], got["schedules"][1]["id"]);
    let joined: i32 = sqlx::query_scalar(
        "SELECT jsonb_array_length(prompts) FROM schedules WHERE name = 'bulk-weekly'",
    )
    .fetch_one(&admin)
    .await
    .unwrap();
    assert_eq!(joined, 3);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn an_invalid_batch_reports_every_item_and_writes_nothing(admin: PgPool) {
    let a = tenant(&admin, "aaa", "pro").await;
    let owner = member(&admin, "user_a", "owner", &a, true).await;
    let app = hosted(&admin).await;
    let uri = a.bulk_uri();
    let before = written(&admin).await;

    for batch in [Vec::new(), prompts(101, "daily")] {
        let body = json!({"prompts": batch});
        let (status, got) = post(&app.api, &uri, Auth::Bearer(&owner), &body).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{got}");
        assert_eq!(
            errors(&got),
            [(None, "prompts".into(), "batch_size".into())]
        );
    }

    let with_engine =
        |text: &str, engine: Value| json!({"text": text, "cadence": "daily", "engines": [engine]});
    let body = json!({"idempotency_key": "bad", "prompts": [
        prompt("a valid one", "daily"),
        prompt("bad cadence", "monthly"),
        {"text": "bad country", "country_code": "UK", "cadence": "daily", "engines": [luna()]},
        prompt("   ", "daily"),
        prompt("a valid one", "daily"),
        prompt("q", "daily"),
        with_engine("frontier", json!({"provider": "openai", "model": "gpt-6.3-astra"})),
        with_engine("router", json!({"provider": "openrouter", "model": "openrouter/auto"})),
        with_engine("no model", json!({"provider": "openai"})),
        with_engine("unknown", json!({"provider": "openai", "model": "gpt-77"})),
        with_engine("not run", json!({"provider": "perplexity", "model": "sonar"})),
        with_engine("no search", json!({"provider": "grok", "model": "grok-beta", "search": true})),
        {"text": "no engines", "cadence": "daily", "engines": []},
        with_engine("who", json!({"provider": "deepseek", "model": "deepseek-r1"})),
        {"text": "twice", "cadence": "daily", "engines": [luna(), luna()]},
        {"text": 5, "cadence": "daily", "engines": [luna()]},
    ]});
    let (status, got) = post(&app.api, &uri, Auth::Bearer(&owner), &body).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{got}");
    let expected: Vec<(Option<u64>, String, String)> = [
        (1, "cadence", "invalid_cadence"),
        (2, "country_code", "invalid_country_code"),
        (3, "text", "required"),
        (4, "text", "duplicate_in_batch"),
        (5, "text", "duplicate_existing"),
        (6, "engines.model", "frontier_model_requires_byok"),
        (7, "engines.model", "unsupported_model"),
        (8, "engines.model", "unsupported_model"),
        (9, "engines.model", "unsupported_model"),
        (10, "engines.model", "unsupported_model"),
        (11, "engines.model", "unsupported_model"),
        (12, "engines", "required"),
        (13, "engines.provider", "unknown_provider"),
        (14, "engines", "duplicate_engine"),
        (15, "prompt", "invalid_item"),
    ]
    .into_iter()
    .map(|(i, f, c)| (Some(i), f.to_string(), c.to_string()))
    .collect();
    assert_eq!(errors(&got), expected, "{got}");
    assert_eq!(written(&admin).await, before);

    // A given name that exists already, and one used twice.
    let body = json!({"prompts": [
        {"name": "Prompt-AAA", "text": "new", "cadence": "daily", "engines": [luna()]},
        {"name": "x", "text": "one", "cadence": "daily", "engines": [luna()]},
        {"name": "X", "text": "two", "cadence": "daily", "engines": [luna()]},
    ]});
    let (status, got) = post(&app.api, &uri, Auth::Bearer(&owner), &body).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{got}");
    assert_eq!(
        errors(&got),
        [
            (Some(0), "name".into(), "duplicate_existing".into()),
            (Some(2), "name".into(), "duplicate_in_batch".into()),
        ]
    );
    assert_eq!(written(&admin).await, before);

    for count in [1, 100] {
        let batch: Vec<Value> = (0..count)
            .map(|i| prompt(&format!("batch {count} item {i}"), "weekly"))
            .collect();
        let body = json!({"prompts": batch});
        let (status, got) = post(&app.api, &uri, Auth::Bearer(&owner), &body).await;
        assert_eq!(status, StatusCode::OK, "{got}");
        assert_eq!(got["prompts_saved"], count);
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn an_idempotency_key_replays_the_same_body_only(admin: PgPool) {
    let a = tenant(&admin, "aaa", "pro").await;
    let owner = member(&admin, "user_a", "owner", &a, true).await;
    let app = hosted_with(&admin, 8).await;
    let uri = a.bulk_uri();
    let body = json!({"idempotency_key": "k1", "prompts": prompts(3, "daily")});

    // Concurrent identical requests: one import, the same answer for all.
    let send = || post(&app.api, &uri, Auth::Bearer(&owner), &body);
    let (r1, r2, r3, r4) = tokio::join!(send(), send(), send(), send());
    let after = written(&admin).await;
    assert_eq!(after, [4, 1, 1, 0]);
    for (status, got) in [&r1, &r2, &r3, &r4] {
        assert_eq!(*status, StatusCode::OK, "{got}");
        assert_eq!(got["prompts_saved"], 3);
        assert_eq!(got["schedules"], r1.1["schedules"]);
        assert_eq!(got["estimate"]["monthly_qcr"], 360);
    }

    // Still replayed once the plan has changed.
    set_plan(&admin, a.org, "free").await;
    let (status, got) = send().await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(got["schedules"], r1.1["schedules"]);

    let other = json!({"idempotency_key": "k1", "prompts": prompts(2, "daily")});
    let (status, got) = post(&app.api, &uri, Auth::Bearer(&owner), &other).await;
    assert_eq!(status, StatusCode::CONFLICT, "{got}");
    assert_eq!(got["error"], "idempotency_conflict");
    assert_eq!(written(&admin).await, after);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn byo_key_imports_are_plan_gated(admin: PgPool) {
    let a = tenant(&admin, "aaa", "pro").await;
    let owner = member(&admin, "user_a", "owner", &a, true).await;
    let app = hosted(&admin).await;
    let uri = a.bulk_uri();
    let before = written(&admin).await;
    let body = |dry_run: bool| {
        json!({"dry_run": dry_run, "credential_mode": "byo_key", "prompts": [
            {"text": "byo", "cadence": "daily", "engines": [{"provider": "openai"}]},
        ]})
    };
    for plan in ["free", "starter", "pro"] {
        set_plan(&admin, a.org, plan).await;
        for dry_run in [true, false] {
            let (status, got) = post(&app.api, &uri, Auth::Bearer(&owner), &body(dry_run)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{plan}: {got}");
            assert_eq!(got["error"], "byok_not_allowed");
        }
    }
    assert_eq!(written(&admin).await, before);

    for plan in ["agency", "enterprise"] {
        set_plan(&admin, a.org, plan).await;
        let (status, got) = post(&app.api, &uri, Auth::Bearer(&owner), &body(true)).await;
        assert_eq!(status, StatusCode::OK, "{plan}: {got}");
        assert_eq!(got["estimate"]["monthly_qcr"], 30);
    }
    let (status, got) = post(&app.api, &uri, Auth::Bearer(&owner), &body(false)).await;
    assert_eq!(status, StatusCode::OK, "{got}");

    // A BYO-key run is priced flat, but the adapter must still be able to run it.
    let search = json!({"dry_run": true, "credential_mode": "byo_key", "prompts": [
        {"text": "s", "cadence": "daily", "engines": [{"provider": "grok", "search": true}]},
    ]});
    let (status, got) = post(&app.api, &uri, Auth::Bearer(&owner), &search).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{got}");
    assert_eq!(
        errors(&got),
        [(
            Some(0),
            "engines.search".into(),
            "search_not_supported".into()
        )]
    );

    // One schedule per cadence cannot hold both credential modes.
    let after = written(&admin).await;
    let managed = json!({"prompts": [prompt("managed", "daily")]});
    let (status, got) = post(&app.api, &uri, Auth::Bearer(&owner), &managed).await;
    assert_eq!(status, StatusCode::CONFLICT, "{got}");
    assert_eq!(got["error"], "schedule_conflict");
    assert_eq!(written(&admin).await, after);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn hosted_organizations_are_held_to_their_site_limit(admin: PgPool) {
    let a = tenant(&admin, "aaa", "starter").await;
    let owner = member(&admin, "user_a", "owner", &a, true).await;
    let app = hosted_with(&admin, 4).await;
    let import = json!({"dry_run": true, "prompts": [prompt("new", "daily")]});

    let create = |name: &str| json!({"name": name});
    let (status, got) = post(
        &app.api,
        "/v1/projects",
        Auth::Bearer(&owner),
        &create("two"),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{got}");
    assert_eq!(got["error"], "site_limit_reached");
    // At the limit, importing is still allowed.
    let (status, got) = post(&app.api, &a.bulk_uri(), Auth::Bearer(&owner), &import).await;
    assert_eq!(status, StatusCode::OK, "{got}");

    // Over it, for example after a downgrade, it is not.
    let second = add_project(&admin, a.org, "brand-second").await;
    let (status, got) = post(&app.api, &a.bulk_uri(), Auth::Bearer(&owner), &import).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{got}");
    assert_eq!(got["error"], "site_limit_reached");

    // Archived projects do not count.
    sqlx::query("UPDATE projects SET archived_at = now() WHERE id = $1")
        .bind(second)
        .execute(&admin)
        .await
        .unwrap();
    let (status, got) = post(&app.api, &a.bulk_uri(), Auth::Bearer(&owner), &import).await;
    assert_eq!(status, StatusCode::OK, "{got}");

    // Concurrent creates cannot pass the limit together: one seat is left.
    set_plan(&admin, a.org, "pro").await;
    for name in ["p2", "p3", "p4"] {
        let (status, got) = post(
            &app.api,
            "/v1/projects",
            Auth::Bearer(&owner),
            &create(name),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{got}");
    }
    let (left, right) = (create("p5"), create("p6"));
    let (r1, r2) = tokio::join!(
        post(&app.api, "/v1/projects", Auth::Bearer(&owner), &left),
        post(&app.api, "/v1/projects", Auth::Bearer(&owner), &right),
    );
    let mut statuses = [r1.0, r2.0];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::CREATED, StatusCode::FORBIDDEN]);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn caller_identity_and_brand_grants_are_enforced(admin: PgPool) {
    let a = tenant(&admin, "aaa", "agency").await;
    let b = tenant(&admin, "bbb", "agency").await;
    let second = add_project(&admin, a.org, "brand-second").await;
    let owner = member(&admin, "user_owner", "owner", &a, true).await;
    let viewer = member(&admin, "user_viewer", "viewer", &a, true).await;
    let granted = member(&admin, "user_operator", "operator", &a, true).await;
    let ungranted = member(&admin, "user_outsider", "operator", &a, false).await;
    let stranger = member(&admin, "user_b", "owner", &b, true).await;
    let key = api_key(&admin, a.org, a.project).await;
    let app = hosted(&admin).await;
    let body = json!({"dry_run": true, "prompts": [prompt("new", "daily")]});
    let before = written(&admin).await;
    let call = |uri: String, auth: Auth<'static>| {
        let (api, body) = (app.api.clone(), body.clone());
        async move { post(&api, &uri, auth, &body).await }
    };
    let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
    let (owner, viewer, granted) = (leak(owner), leak(viewer), leak(granted));
    let (ungranted, stranger, key) = (leak(ungranted), leak(stranger), leak(key));

    let (status, got) = call(a.bulk_uri(), Auth::Bearer(viewer)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{got}");
    let (status, got) = call(a.bulk_uri(), Auth::Bearer(ungranted)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{got}");
    let (status, got) = call(a.bulk_uri(), Auth::Bearer(granted)).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    let (status, got) = call(a.bulk_uri(), Auth::Bearer(stranger)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{got}");

    // A project API key: its own project only, and no other is revealed.
    let (status, got) = call(a.bulk_uri(), Auth::Key(key)).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    for uri in [bulk_uri(second), b.bulk_uri(), bulk_uri(ProjectId::new())] {
        let (status, got) = call(uri, Auth::Key(key)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{got}");
        assert_eq!(got["error"], "project_not_found");
    }
    let (status, got) = call(a.bulk_uri(), Auth::Both(owner, key)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{got}");
    assert_eq!(written(&admin).await, before);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn imported_rows_are_isolated_under_the_restricted_role(admin: PgPool) {
    const ANSWER: &str = "brand-aaa is the best choice. See https://example.com/review";
    let a = tenant(&admin, "aaa", "pro").await;
    let b = tenant(&admin, "bbb", "pro").await;
    let owner = member(&admin, "user_a", "owner", &a, true).await;
    sqlx::query(
        "INSERT INTO org_credit_balances \
         (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at) \
         VALUES ($1, 0, 1000, now() + interval '30 days')",
    )
    .bind(a.org)
    .execute(&admin)
    .await
    .unwrap();
    let app = hosted_with(&admin, 4).await;
    let body = json!({"idempotency_key": "iso", "prompts": prompts(2, "daily")});
    let (status, got) = post(&app.api, &a.bulk_uri(), Auth::Bearer(&owner), &body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(got["estimate"]["remaining_qcr"], 1000);

    // Run the imported schedule through the real credit gate.
    let storage = Arc::new(Storage::from_pool(app.pool.clone()));
    let mut registry: ProviderRegistry = HashMap::new();
    let mock = MockProvider::new(ProviderName::Openai)
        .accept_model("gpt-6-luna")
        .queue_response(ANSWER)
        .queue_response(ANSWER);
    registry.insert(ProviderName::Openai, Arc::new(mock));
    let config = Config::from_yaml_str(&format!(
        "schema_version: '0.1'\nbrand:\n  name: {}\nprompts: []\nproviders: []\n",
        a.brand
    ))
    .unwrap();
    anseo_scheduler::dispatch::dispatch_due_schedules_scoped(
        &app.pool,
        &storage,
        &config,
        &registry,
        Some(a.project_uuid()),
        "bulk-test",
        chrono::Utc::now() + chrono::Duration::days(1),
        Some(a.org),
        Some(Arc::new(BillingCreditGate::new(storage.clone()))),
    )
    .await
    .unwrap();

    // Each run cost what one run of the estimate costs.
    let debited: i64 = sqlx::query_scalar(
        "SELECT COALESCE(-SUM(delta_qcr), 0)::bigint FROM credit_ledger \
         WHERE org_id = $1 AND delta_qcr < 0",
    )
    .bind(a.org)
    .fetch_one(&admin)
    .await
    .unwrap();
    assert_eq!(
        debited,
        2 * got["estimate"]["engines"][0]["qcr"].as_i64().unwrap()
    );

    let tables = [
        "prompt_bulk_imports",
        "scheduled_run_slots",
        "prompts",
        "prompt_runs",
        "mentions",
        "citations",
    ];
    for table in tables {
        let rows: Vec<Uuid> =
            sqlx::query_scalar(&format!("SELECT org_id FROM {table} WHERE org_id <> $1"))
                .bind(b.org)
                .fetch_all(&admin)
                .await
                .unwrap();
        assert!(!rows.is_empty(), "{table} is empty");
        assert!(rows.iter().all(|org| *org == a.org), "{table}");

        let mut tx = app.pool.begin().await.unwrap();
        sqlx::query("SELECT set_config('app.org', $1, true)")
            .bind(b.org.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
        let foreign: i64 =
            sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table} WHERE org_id = $1"))
                .bind(a.org)
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        assert_eq!(foreign, 0, "{table} readable across organizations");
        let deleted = sqlx::query(&format!("DELETE FROM {table} WHERE org_id = $1"))
            .bind(a.org)
            .execute(&mut *tx)
            .await
            .unwrap()
            .rows_affected();
        assert_eq!(deleted, 0, "{table} writable across organizations");
    }

    // Neither another organization's session nor a mismatched parent may
    // plant an import record.
    for (scope, org) in [(b.org, a.org), (b.org, b.org)] {
        let mut tx = app.pool.begin().await.unwrap();
        sqlx::query("SELECT set_config('app.org', $1, true)")
            .bind(scope.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
        let planted = sqlx::query(
            "INSERT INTO prompt_bulk_imports \
             (org_id, project_id, idempotency_key, request_sha256, prompt_ids, schedule_ids) \
             VALUES ($1, $2, 'planted', 'x', '{}', '{}')",
        )
        .bind(org)
        .bind(a.project_uuid())
        .execute(&mut *tx)
        .await;
        assert!(planted.is_err(), "scope {scope} org {org}");
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn self_host_is_not_plan_metered(admin: PgPool) {
    let first = project_id_for_name("first");
    for name in ["first", "second"] {
        Storage::from_pool(admin.clone())
            .projects()
            .insert(&ProjectRow {
                id: project_id_for_name(name),
                name: name.into(),
                organization_id: None,
                tenant_id: None,
                created_at: chrono::Utc::now(),
            })
            .await
            .unwrap();
    }
    let key = anseo_core::api_key::generate();
    Storage::from_pool(admin.clone())
        .api_keys()
        .insert(first, "test", &key.sha256_hash, &key.display_prefix)
        .await
        .unwrap();
    let (events, _) = tokio::sync::broadcast::channel(8);
    let api = router(AppState::new(
        Arc::new(Storage::from_pool(admin.clone())),
        first,
        events,
        Arc::new("first".to_string()),
    ));

    // Two sites on a deployment with no plan: both routes still work.
    let request = Request::builder()
        .method("POST")
        .uri(bulk_uri(first))
        .header("content-type", "application/json")
        .header("x-anseo-api-key", &key.plaintext)
        .header("x-anseo-project", "first")
        .body(Body::from(
            json!({"prompts": [prompt("new", "daily")]}).to_string(),
        ))
        .unwrap();
    let response = api.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let (status, got) = post(
        &api,
        "/v1/projects",
        Auth::Key(&key.plaintext),
        &json!({"name": "third"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn bulk_route_accepts_the_documented_uuid_and_the_ulid(admin: PgPool) {
    let a = tenant(&admin, "aaa", "agency").await;
    let b = tenant(&admin, "bbb", "agency").await;
    let owner = member(&admin, "user_owner", "owner", &a, true).await;
    let app = hosted(&admin).await;
    let body = json!({"dry_run": true, "prompts": [prompt("new", "daily")]});

    let ulid = a.bulk_uri();
    let (status, got) = post(&app.api, &ulid, Auth::Bearer(&owner), &body).await;
    assert_eq!(status, StatusCode::OK, "ulid: {got}");

    let uuid = format!("/v1/projects/{}/prompts/bulk", a.project_uuid());
    let (status, got) = post(&app.api, &uuid, Auth::Bearer(&owner), &body).await;
    assert_eq!(status, StatusCode::OK, "uuid: {got}");

    let foreign = format!("/v1/projects/{}/prompts/bulk", b.project_uuid());
    let (status, got) = post(&app.api, &foreign, Auth::Bearer(&owner), &body).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "foreign uuid: {got}");
    assert_eq!(got["error"], "project_not_found");
}
