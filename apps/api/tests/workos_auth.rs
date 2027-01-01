//! Story 66.1 AC2–AC5 — WorkOS identity mapping, roles, tenant isolation on a
//! shared pooled connection, and the retired legacy routes.
//!
//! Requests run against a pool of ONE connection that acts as a NOSUPERUSER
//! NOBYPASSRLS role, so row security is what separates the organizations.

use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anseo_api::billing_gate::BillingCreditGate;
use anseo_api::boot::{build_parts, db_role_readiness, ApiBootConfig};
use anseo_api::middleware::route_access::{route_rule, Access, ProjectSource};
use anseo_api::middleware::workos_auth::{is_known_role, role_permits, AccessTokenVerifier};
use anseo_api::{AppState, AuthProvider};
use anseo_authn::{WorkOsConfig, WorkOsTokenVerifier};
use anseo_authz::matrix::{is_allowed, Capability, Role, ALL_CAPABILITIES};
use anseo_core::access::AllowAll;
use anseo_core::api_key::API_KEY_HEADER;
use anseo_core::{project_id_for_name, ProjectId, PromptId, PromptRunId, ProviderName};
use anseo_providers::mock::MockProvider;
use anseo_providers::{Provider, ProviderRegistry};
use anseo_scheduler::worker::{claim_tick, ClaimOutcome};
use anseo_storage::models::{ProjectRow, PromptRow, PromptRunRow};
use anseo_storage::repositories::entities::EntityProjectMapping;
use anseo_storage::{tenant, Storage};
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

#[path = "support/route_table.rs"]
mod route_table;

const APP_ROLE: &str = "rls_workos_app";
const ISSUER: &str = "https://auth.example.test";
const CLIENT_ID: &str = "client_test";

fn rsa_key() -> &'static RsaPrivateKey {
    static KEY: OnceLock<RsaPrivateKey> = OnceLock::new();
    KEY.get_or_init(|| RsaPrivateKey::new(&mut rand::thread_rng(), 2048).expect("rsa key"))
}

// ── Process-wide state shared by every test of this binary ──────────────────
//
// The tests run in parallel threads of one process, and the server reads the
// environment (operator key, provider master key, plugin registry, the secret
// store's location and passphrase) at request time. So the environment is
// written in exactly one place, `test_env`, exactly once, before the first
// router exists; no test changes it afterwards. The secret store it points at
// is filled inside that same initialiser and is only read from then on.
// `shared_state_is_written_only_by_the_initialiser` keeps it that way.

const OPERATOR_KEY: &str = "operator-key-workos-auth-tests";

/// Fixture tag of the one project that has a benchmark KEK in the secret
/// store. Only `no_write_route_changes_another_organization_or_sibling_project`
/// may use it: every other test relies on its projects having no key there.
const SEALED_TAG: &str = "sealed";

struct TestEnv {
    /// Home of the secret store and of the plugin directory, for the whole run.
    _config_home: tempfile::TempDir,
    /// The key stored for the `SEALED_TAG` project.
    sealed_kek: anseo_benchmark::ProjectKek,
}

fn test_env() -> &'static TestEnv {
    static ENV: OnceLock<TestEnv> = OnceLock::new();
    ENV.get_or_init(|| {
        // A throwaway secret file, never the developer's own store or keychain.
        let config_home = tempfile::tempdir().unwrap();
        std::env::set_var("XDG_CONFIG_HOME", config_home.path());
        std::env::set_var("ANSEO_KEYRING_PASSPHRASE", "isolation-test");
        std::env::set_var("ANSEO_DISABLE_KEYRING", "1");
        // Provider keys are sealed with this.
        std::env::set_var(
            "ANSEO_PROVIDER_KEY_MASTER_KEY",
            "QkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkI=",
        );
        // The operator-credential surfaces read their key from the environment.
        std::env::set_var("ANSEO_OPERATOR_API_KEY", OPERATOR_KEY);

        // The stub plugin registry outlives every test's own runtime.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async move {
                    let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                    axum::serve(listener, plugin_registry()).await.unwrap()
                })
        });
        std::env::set_var("ANSEO_PLUGIN_REGISTRY_URL", url);

        // The only write to the secret store, made before any test can read it.
        let sealed_kek = anseo_benchmark::ProjectKek::load_or_create(
            &anseo_core::default_chain(),
            &project_id_for_name(&format!("brand-{SEALED_TAG}")).to_string(),
        )
        .unwrap();
        TestEnv {
            _config_home: config_home,
            sealed_kek,
        }
    })
}

/// The server's router. Every request of this binary goes through one, so the
/// shared environment is in place before anything reads it.
fn router(state: AppState) -> Router {
    test_env();
    anseo_api::router(state)
}

/// Shared state changes only inside `test_env` (and its helpers have none).
#[test]
fn shared_state_is_written_only_by_the_initialiser() {
    let source = include_str!("workos_auth.rs");
    let start = source.find("fn test_env() -> ").expect("test_env");
    let end = start + source[start..].find("\n}\n").expect("end of test_env");
    let initialiser = &source[start..end];
    for needle in [
        concat!("set", "_var("),
        concat!("remove", "_var("),
        concat!("default", "_chain("),
    ] {
        assert_eq!(
            source.matches(needle).count(),
            initialiser.matches(needle).count(),
            "`{needle}` outside test_env"
        );
        assert!(!include_str!("support/route_table.rs").contains(needle));
    }
    assert!(!initialiser.contains(concat!("remove", "_var(")));
    // One call to the real router: the wrapper above.
    assert_eq!(source.matches(concat!("anseo_api::", "router(")).count(), 1);
    // The sealed project belongs to one test, under either spelling of its tag.
    let uses = |tag: &str| {
        let fixture = format!("tenant_fixture(&admin, {tag})");
        source.matches(&fixture).count()
    };
    assert_eq!(uses("SEALED_TAG"), 1);
    assert_eq!(uses(&format!("{SEALED_TAG:?}")), 0);
}

/// The server's slug checks agree with the RBAC matrix.
#[test]
fn role_and_capability_slugs_match_the_matrix() {
    let roles = [
        "owner",
        "admin",
        "billing",
        "operator",
        "viewer",
        "member",
        "superadmin",
        "Owner",
        "",
    ];
    let capabilities = ALL_CAPABILITIES
        .iter()
        .map(|c| c.slug())
        .chain(["unknown", "Run_Read", ""]);
    for capability in capabilities {
        for role in roles {
            let expected = match (Role::from_slug(role), Capability::from_slug(capability)) {
                (Some(r), Some(c)) => is_allowed(r, c),
                _ => false,
            };
            assert_eq!(
                role_permits(role, capability),
                expected,
                "{role:?} {capability:?}"
            );
        }
    }
    for role in roles {
        assert_eq!(
            is_known_role(role),
            Role::from_slug(role).is_some(),
            "{role:?}"
        );
    }
}

/// A token for `sub`, with `org` and `role` claims when given.
fn token(sub: &str, org: Option<&str>, role: Option<&str>) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let mut claims = json!({
        "sub": sub, "sid": "session_1", "iss": ISSUER, "client_id": CLIENT_ID,
        "iat": now, "exp": now + 600,
    });
    if let Some(org) = org {
        claims["org_id"] = json!(org);
    }
    if let Some(role) = role {
        claims["role"] = json!(role);
    }
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some("k1".into());
    let der = rsa_key().to_pkcs1_der().unwrap();
    encode(&header, &claims, &EncodingKey::from_rsa_der(der.as_bytes())).unwrap()
}

/// The adapter the server itself uses.
#[cfg(feature = "workos")]
fn port(verifier: WorkOsTokenVerifier) -> Arc<dyn AccessTokenVerifier> {
    Arc::new(verifier)
}

/// The default build ships no adapter, so the test supplies the same mapping.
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

/// One connection, acting as the restricted role for its whole life.
async fn restricted_pool(admin: &PgPool) -> PgPool {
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
        .max_connections(1)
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

struct Tenant {
    org: Uuid,
    workos_org: String,
    brand: String,
    prompt: PromptId,
    project: ProjectId,
}

async fn tenant_fixture(admin: &PgPool, tag: &str) -> Tenant {
    let storage = Storage::from_pool(admin.clone());
    let workos_org = format!("org_01{tag}");
    let org: Uuid = sqlx::query_scalar(
        "INSERT INTO organizations (slug, name, workos_org_id) VALUES ($1, $1, $2) RETURNING id",
    )
    .bind(format!("org-{tag}"))
    .bind(&workos_org)
    .fetch_one(admin)
    .await
    .unwrap();
    let brand = format!("brand-{tag}");
    let project = project_id_for_name(&brand);
    storage
        .projects()
        .insert(&ProjectRow {
            id: project,
            name: brand.clone(),
            organization_id: None,
            tenant_id: None,
            created_at: chrono::Utc::now(),
        })
        .await
        .unwrap();
    let prompt = PromptId::new();
    storage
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
    for table in ["projects", "prompts"] {
        let column = if table == "projects" {
            "id"
        } else {
            "project_id"
        };
        sqlx::query(&format!(
            "UPDATE {table} SET org_id = $1 WHERE {column} = $2"
        ))
        .bind(org)
        .bind(project)
        .execute(admin)
        .await
        .unwrap();
    }
    Tenant {
        org,
        workos_org,
        brand,
        prompt,
        project,
    }
}

/// An operator linked to WorkOS user `sub`, a member of each tenant with `role`.
async fn member(admin: &PgPool, sub: &str, role: &str, tenants: &[&Tenant]) -> Uuid {
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO operators (login, workos_user_id) VALUES ($1, $1) RETURNING id",
    )
    .bind(sub)
    .fetch_one(admin)
    .await
    .unwrap();
    for t in tenants {
        sqlx::query(
            "INSERT INTO operator_org_roles (operator_id, org_id, role) \
             VALUES ($1, $2, $3::org_role)",
        )
        .bind(id)
        .bind(t.org)
        .bind(role)
        .execute(admin)
        .await
        .unwrap();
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
    id
}

async fn app(admin: &PgPool) -> (MockServer, PgPool, AppState) {
    let (server, verifier) = verifier().await;
    let pool = restricted_pool(admin).await;
    let (events, _) = tokio::sync::broadcast::channel(8);
    let state = AppState::new(
        Arc::new(Storage::from_pool(pool.clone())),
        ProjectId::new(),
        events,
        Arc::new("unused".to_string()),
    )
    .with_workos(verifier);
    (server, pool, state)
}

async fn call(
    app: &Router,
    method: &str,
    uri: &str,
    bearer: &str,
    project: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, String) {
    let authorization = format!("Bearer {bearer}");
    let credential = ("authorization", authorization.as_str());
    send(app, method, uri, credential, project, body).await
}

/// The same request authenticated with a project API key.
async fn call_with_key(
    app: &Router,
    method: &str,
    uri: &str,
    key: &str,
    project: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, String) {
    let credential = ("x-anseo-api-key", key);
    send(app, method, uri, credential, project, body).await
}

async fn send(
    app: &Router,
    method: &str,
    uri: &str,
    credential: (&str, &str),
    project: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, String) {
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header(credential.0, credential.1)
        .header("content-type", "application/json");
    if let Some(project) = project {
        request = request.header("x-anseo-project", project);
    }
    let body = body.map_or_else(Body::empty, |v| Body::from(v.to_string()));
    let response = app
        .clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// `app.org` as seen on the pooled connection outside any transaction.
async fn residual_app_org(pool: &PgPool) -> String {
    sqlx::query_scalar("SELECT COALESCE(current_setting('app.org', true), '')")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn alternating_tenants_on_one_connection_never_cross(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    let b = tenant_fixture(&admin, "bbb").await;
    member(&admin, "user_a", "owner", &[&a]).await;
    member(&admin, "user_b", "owner", &[&b]).await;
    let (_idp, pool, state) = app(&admin).await;
    let api = router(state);
    let ta = token("user_a", Some(&a.workos_org), Some("owner"));
    let tb = token("user_b", Some(&b.workos_org), Some("owner"));

    for round in 0..3 {
        for (tok, own, other) in [(&ta, &a, &b), (&tb, &b, &a)] {
            let (status, body) =
                call(&api, "GET", "/v1/prompts", tok, Some(&own.brand), None).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert!(body.contains(&format!("prompt-{}", &own.brand[6..])));
            assert!(!body.contains(&format!("prompt-{}", &other.brand[6..])));
            assert_eq!(residual_app_org(&pool).await, "", "after read {round}");

            // The sole-project fallback resolves inside the tenant only.
            let (status, body) = call(&api, "GET", "/v1/prompts", tok, None, None).await;
            assert_eq!(status, StatusCode::OK, "{body}");

            // Naming the other tenant's brand reveals and writes nothing.
            let (status, body) =
                call(&api, "GET", "/v1/prompts", tok, Some(&other.brand), None).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
            let (status, _) = call(
                &api,
                "POST",
                "/v1/prompts",
                tok,
                Some(&other.brand),
                Some(json!({"name": "intruder", "text": "x"})),
            )
            .await;
            assert_eq!(status, StatusCode::NOT_FOUND);

            // Another tenant's prompt id cannot be changed or removed.
            let uri = format!("/v1/prompts/{}", other.prompt);
            let (status, _) = call(&api, "DELETE", &uri, tok, Some(&own.brand), None).await;
            assert!(status.is_client_error(), "{status}");

            // Error path: an insert that violates the unique name.
            let dup = json!({"name": format!("prompt-{}", &own.brand[6..]), "text": "x"});
            let (status, _) = call(
                &api,
                "POST",
                "/v1/prompts",
                tok,
                Some(&own.brand),
                Some(dup),
            )
            .await;
            assert!(!status.is_success(), "{status}");
            assert_eq!(residual_app_org(&pool).await, "", "after error {round}");
        }
    }

    // A write lands in the caller's organization, not the default one.
    let (status, body) = call(
        &api,
        "POST",
        "/v1/prompts",
        &ta,
        Some(&a.brand),
        Some(json!({"name": "new-a", "text": "x"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let owner: Uuid = sqlx::query_scalar("SELECT org_id FROM prompts WHERE name = 'new-a'")
        .fetch_one(&admin)
        .await
        .unwrap();
    assert_eq!(owner, a.org);
    let prompts: i64 = sqlx::query_scalar("SELECT count(*) FROM prompts WHERE org_id = ANY($1)")
        .bind([a.org, b.org])
        .fetch_one(&admin)
        .await
        .unwrap();
    assert_eq!(prompts, 3, "no cross-tenant insert or delete");

    // Cancellation: drop requests at varying points, then use the connection.
    for micros in [1, 200, 500, 1_000, 2_000, 4_000, 8_000] {
        let request = call(&api, "GET", "/v1/prompts", &ta, Some(&a.brand), None);
        let _ = tokio::time::timeout(Duration::from_micros(micros), request).await;
        assert_eq!(residual_app_org(&pool).await, "", "cancelled at {micros}us");
        let (status, body) = call(&api, "GET", "/v1/prompts", &tb, Some(&b.brand), None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(!body.contains("prompt-aaa") && !body.contains("new-a"));
    }
}

/// SELECT / INSERT / UPDATE / DELETE under the restricted role.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn restricted_role_blocks_cross_tenant_statements(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    let b = tenant_fixture(&admin, "bbb").await;
    let pool = restricted_pool(&admin).await;
    let storage = Storage::from_pool(pool.clone());

    tenant::with_org(a.org, async {
        let db = storage.tenant_pool();
        let visible: Vec<Uuid> = sqlx::query_scalar("SELECT org_id FROM prompts")
            .fetch_all(db)
            .await
            .unwrap();
        assert_eq!(visible, vec![a.org]);

        let forged = sqlx::query(
            "INSERT INTO prompts (id, project_id, name, text, org_id) \
             VALUES (gen_random_uuid(), $1, 'forged', 'x', $2)",
        )
        .bind(b.project)
        .bind(b.org)
        .execute(db)
        .await;
        assert!(forged
            .unwrap_err()
            .to_string()
            .contains("row-level security"));

        for sql in [
            "UPDATE prompts SET text = 'owned' WHERE org_id = $1",
            "DELETE FROM prompts WHERE org_id = $1",
        ] {
            let done = sqlx::query(sql).bind(b.org).execute(db).await.unwrap();
            assert_eq!(done.rows_affected(), 0, "{sql}");
        }

        let moved = sqlx::query("UPDATE prompts SET org_id = $1")
            .bind(b.org)
            .execute(db)
            .await;
        assert!(moved.is_err(), "a row cannot be moved to another tenant");

        // A transaction opened through the scoped pool is scoped too, and an
        // abandoned one rolls back with its setting.
        let mut tx = db.begin().await.unwrap();
        sqlx::query("DELETE FROM prompts")
            .execute(&mut *tx)
            .await
            .unwrap();
        drop(tx);

        // Omitting org_id means "this tenant".
        sqlx::query(
            "INSERT INTO prompts (id, project_id, name, text) \
             VALUES (gen_random_uuid(), $1, 'implicit', 'x')",
        )
        .bind(a.project)
        .execute(db)
        .await
        .unwrap();
    })
    .await;

    assert_eq!(residual_app_org(&pool).await, "");
    let unscoped = sqlx::query_scalar::<_, Uuid>("SELECT org_id FROM prompts")
        .fetch_all(&pool)
        .await;
    let rows = unscoped.expect("an empty app.org reads as unset, not as a bad uuid");
    assert!(rows.is_empty(), "no tenant scope, no rows");
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT name, text FROM prompts WHERE org_id = $1 OR org_id = $2")
            .bind(a.org)
            .bind(b.org)
            .fetch_all(&admin)
            .await
            .unwrap();
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|(_, text)| text != "owned"));
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn identity_and_organization_resolution(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    let b = tenant_fixture(&admin, "bbb").await;
    member(&admin, "user_one", "admin", &[&a]).await;
    member(&admin, "user_two", "admin", &[&a, &b]).await;
    member(&admin, "user_none", "admin", &[]).await;
    let (_idp, pool, state) = app(&admin).await;
    let api = router(state);
    let count = |table: &'static str| {
        let admin = admin.clone();
        async move {
            sqlx::query_scalar::<_, i64>(&format!("SELECT count(*) FROM {table}"))
                .fetch_one(&admin)
                .await
                .unwrap()
        }
    };
    let before = (count("operators").await, count("organizations").await);
    let get = |tok: String| {
        let api = api.clone();
        async move { call(&api, "GET", "/v1/prompts", &tok, None, None).await }
    };

    // No org claim: exactly one membership is used.
    let (status, body) = get(token("user_one", None, None)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("prompt-aaa") && !body.contains("prompt-bbb"));
    assert_eq!(residual_app_org(&pool).await, "");
    for sub in ["user_two", "user_none"] {
        let (status, body) = get(token(sub, None, None)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{sub}: {body}");
        assert!(body.contains("organization_selection_required"));
    }

    // Unknown identities are refused, including a UUID posing as a WorkOS id.
    let uuid_as_org = a.org.to_string();
    for (sub, org) in [
        ("user_unknown", Some(a.workos_org.as_str())),
        ("user_one", Some("org_01unknown")),
        ("user_one", Some(uuid_as_org.as_str())),
    ] {
        let (status, _) = get(token(sub, org, Some("admin"))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{sub} {org:?}");
    }
    let (status, _) = get("not.a.token".into()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        before,
        (count("operators").await, count("organizations").await),
        "nothing is provisioned"
    );

    // A member of A presenting B's organization.
    let (status, _) = get(token("user_one", Some(&b.workos_org), Some("admin"))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn roles_membership_and_route_limits(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    for role in ["owner", "admin", "billing", "operator", "viewer"] {
        member(&admin, &format!("user_{role}"), role, &[&a]).await;
    }
    let (_idp, _pool, state) = app(&admin).await;
    let api = router(state);
    let tok = |sub: &str, role: Option<&str>| token(sub, Some(&a.workos_org), role);
    let read = |t: String| {
        let api = api.clone();
        async move { call(&api, "GET", "/v1/prompts", &t, None, None).await.0 }
    };
    let write = |t: String, name: &'static str| {
        let api = api.clone();
        async move {
            let body = json!({"name": name, "text": "x"});
            call(&api, "POST", "/v1/prompts", &t, None, Some(body))
                .await
                .0
        }
    };

    for (role, name, can_read, can_write) in [
        ("owner", "w-owner", true, true),
        ("admin", "w-admin", true, true),
        ("operator", "w-operator", true, true),
        ("viewer", "w-viewer", true, false),
        ("billing", "w-billing", false, false),
    ] {
        let t = tok(&format!("user_{role}"), Some(role));
        assert_eq!(read(t.clone()).await == StatusCode::OK, can_read, "{role}");
        let status = write(t, name).await;
        assert_eq!(status == StatusCode::CREATED, can_write, "{role} {status}");
    }

    for role in [Some("member"), Some("superadmin"), Some("Owner"), None] {
        assert_eq!(
            read(tok("user_owner", role)).await,
            StatusCode::FORBIDDEN,
            "{role:?}"
        );
    }

    // The stored role wins over the token's claim, in both directions.
    assert_eq!(
        write(tok("user_viewer", Some("owner")), "escalate").await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        write(tok("user_owner", Some("viewer")), "stored-owner").await,
        StatusCode::CREATED
    );

    // Deployment-wide routes are closed to access tokens.
    for (method, uri) in [
        ("POST", "/v1/setup/api-keys/openai"),
        ("GET", "/v1/setup/clickhouse/status"),
        ("GET", "/v1/account/sessions"),
    ] {
        let (status, body) = call(
            &api,
            method,
            uri,
            &tok("user_owner", Some("owner")),
            None,
            Some(json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}: {body}");
    }

    // Removal and deactivation take effect on an unexpired token.
    let admin_token = tok("user_admin", Some("admin"));
    sqlx::query(
        "DELETE FROM operator_org_roles USING operators o \
         WHERE o.id = operator_id AND o.workos_user_id = 'user_admin'",
    )
    .execute(&admin)
    .await
    .unwrap();
    assert_eq!(read(admin_token).await, StatusCode::FORBIDDEN);

    let owner_token = tok("user_owner", Some("owner"));
    assert_eq!(read(owner_token.clone()).await, StatusCode::OK);
    sqlx::query("UPDATE operators SET deactivated_at = now() WHERE workos_user_id = 'user_owner'")
        .execute(&admin)
        .await
        .unwrap();
    assert_eq!(read(owner_token).await, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn database_role_readiness(admin: PgPool) {
    let superuser = Storage::from_pool(admin.clone());
    assert!(db_role_readiness(&superuser, true).await.unwrap().is_some());
    assert!(db_role_readiness(&superuser, false)
        .await
        .unwrap()
        .is_none());
    let restricted = Storage::from_pool(restricted_pool(&admin).await);
    assert!(db_role_readiness(&restricted, true)
        .await
        .unwrap()
        .is_none());

    tenant_fixture(&admin, "aaa").await;
    let a = tenant_fixture(&admin, "zzz").await;
    member(&admin, "user_a", "owner", &[&a]).await;
    let (_idp, _pool, mut state) = app(&admin).await;
    state.readiness_failure = Some("database role bypasses row-level security");
    let (status, _) = call(
        &router(state),
        "GET",
        "/v1/healthz",
        &token("user_a", Some(&a.workos_org), Some("owner")),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn legacy_signup_and_sso_stubs_are_gone_only_under_workos(admin: PgPool) {
    let storage = Arc::new(Storage::from_pool(admin.clone()));
    let (events, _) = tokio::sync::broadcast::channel(8);
    let state = AppState::new(storage, ProjectId::new(), events, Arc::new("x".into()));
    let signup = json!({"email": "n@acme.test", "org_name": "Acme", "password": "password123"});
    let verify = json!({"saga_id": Uuid::new_v4(), "token": "t"});
    let routes = [
        ("POST", "/v1/auth/signup", Some(signup.clone())),
        ("POST", "/v1/auth/verify-email", Some(verify)),
        (
            "GET",
            "/v1/auth/sso/redirect?org_id=00000000-0000-0000-0000-000000000000\
             &connector_id=00000000-0000-0000-0000-000000000000",
            None,
        ),
        ("GET", "/v1/auth/sso/callback?code=c&state=s", None),
    ];

    let workos = router(state.clone().with_auth_provider(AuthProvider::Workos));
    for (method, uri, body) in routes {
        let (status, text) = call(&workos, method, uri, "none", None, body).await;
        assert_eq!(status, StatusCode::GONE, "{uri}: {text}");
        assert!(!text.contains("token"), "{uri}: {text}");
        if method == "POST" {
            assert!(text.contains("https://anseo.ai/signup"));
        }
    }
    let hashes: i64 =
        sqlx::query_scalar("SELECT count(*) FROM operators WHERE password_hash IS NOT NULL")
            .fetch_one(&admin)
            .await
            .unwrap();
    assert_eq!(hashes, 0);

    let legacy = router(state);
    // The legacy handler is still mounted: its own validation answers. (A
    // full signup fails on the base schema for a reason outside this story.)
    let weak = json!({"email": "n@acme.test", "org_name": "Acme", "password": "short"});
    let (status, text) = call(&legacy, "POST", "/v1/auth/signup", "none", None, Some(weak)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(text.contains("weak_password"), "{text}");
    let (status, text) = call(&legacy, "GET", "/v1/auth/sso/callback", "none", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(text.contains("stub-bearer-token"));
    // Access tokens are not accepted unless WorkOS is configured.
    let (status, _) = call(
        &legacy,
        "GET",
        "/v1/prompts",
        &token("user_a", None, None),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

/// Another brand in an existing organization.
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

/// An active API key for the tenant's brand; returns the plaintext.
async fn api_key(admin: &PgPool, tenant: &Tenant) -> String {
    let key = anseo_core::api_key::generate();
    let id = Storage::from_pool(admin.clone())
        .api_keys()
        .insert(
            tenant.project,
            "test",
            &key.sha256_hash,
            &key.display_prefix,
        )
        .await
        .unwrap();
    sqlx::query("UPDATE api_keys SET org_id = $1 WHERE id = $2")
        .bind(tenant.org)
        .bind(id)
        .execute(admin)
        .await
        .unwrap();
    key.plaintext
}

/// One prompt run under `project`, owned by `org`.
async fn seed_run(admin: &PgPool, org: Uuid, project: ProjectId, name: &str) -> PromptRunId {
    let storage = Storage::from_pool(admin.clone());
    let prompt_id = PromptId::new();
    let now = chrono::Utc::now();
    storage
        .prompts()
        .insert(&PromptRow {
            id: prompt_id,
            project_id: project,
            name: name.into(),
            text: "q".into(),
            tags: vec![],
            organization_id: None,
            tenant_id: None,
            created_at: now,
        })
        .await
        .unwrap();
    let run = PromptRunId::new();
    storage
        .prompt_runs()
        .insert(&PromptRunRow {
            id: run,
            prompt_id,
            provider: "openai".into(),
            provider_model_version: "gpt-4o-mini".into(),
            provider_region: None,
            started_at: now,
            finished_at: Some(now),
            raw_response: json!({"text": "t"}),
            request_parameters: json!({}),
            status: "ok".into(),
            error_kind: None,
            organization_id: None,
            tenant_id: None,
            created_at: now,
        })
        .await
        .unwrap();
    for table in ["prompts", "prompt_runs"] {
        sqlx::query(&format!(
            "UPDATE {table} SET org_id = $1 WHERE org_id <> $1 AND \
             id IN (SELECT id FROM prompts WHERE project_id = $2 \
                    UNION SELECT r.id FROM prompt_runs r JOIN prompts p ON p.id = r.prompt_id \
                    WHERE p.project_id = $2)"
        ))
        .bind(org)
        .bind(project)
        .execute(admin)
        .await
        .unwrap();
    }
    run
}

/// Access tokens (org A) and API keys (org B) take turns on one connection.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn api_keys_and_access_tokens_share_one_restricted_connection(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    let b = tenant_fixture(&admin, "bbb").await;
    member(&admin, "user_a", "owner", &[&a]).await;
    let key = api_key(&admin, &b).await;
    let (_idp, pool, state) = app(&admin).await;
    let storage = state.storage.clone();
    let api = router(state);
    let ta = token("user_a", Some(&a.workos_org), Some("owner"));

    for round in 0..3 {
        let (status, body) = call(&api, "GET", "/v1/prompts", &ta, Some(&a.brand), None).await;
        assert_eq!(status, StatusCode::OK, "{round}: {body}");
        assert!(body.contains("prompt-aaa") && !body.contains("prompt-bbb"));
        assert_eq!(residual_app_org(&pool).await, "");

        for brand in [Some(b.brand.as_str()), None] {
            let (status, body) = call_with_key(&api, "GET", "/v1/prompts", &key, brand, None).await;
            assert_eq!(status, StatusCode::OK, "{round}: {body}");
            assert!(body.contains("prompt-bbb") && !body.contains("prompt-aaa"));
            assert_eq!(residual_app_org(&pool).await, "");
        }
        let (status, body) =
            call_with_key(&api, "GET", "/v1/prompts", &key, Some(&a.brand), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    }

    let new_prompt = json!({"name": "from-key", "text": "x"});
    let (status, body) =
        call_with_key(&api, "POST", "/v1/prompts", &key, None, Some(new_prompt)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let owner: Uuid = sqlx::query_scalar("SELECT org_id FROM prompts WHERE name = 'from-key'")
        .fetch_one(&admin)
        .await
        .unwrap();
    assert_eq!(owner, b.org);

    // The detached last-used update runs under the key's tenant too.
    let mut used = false;
    for _ in 0..100 {
        used = sqlx::query_scalar("SELECT last_used_at IS NOT NULL FROM api_keys")
            .fetch_one(&admin)
            .await
            .unwrap();
        if used {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(used, "last_used_at was not recorded");

    // Every policy of the first RLS migration reads the emptied setting as unset.
    tenant::with_org(b.org, async {
        sqlx::query("SELECT 1")
            .execute(storage.tenant_pool())
            .await
            .unwrap();
    })
    .await;
    for table in [
        "projects",
        "prompts",
        "prompt_runs",
        "mentions",
        "citations",
        "api_keys",
        "webhooks",
        "webhook_deliveries",
        "notification_targets",
        "schedules",
        "schedule_ticks",
        "recommendations",
        "audit_runs",
        "anonymous_contributions",
        "benchmark_consent",
        "contributions",
        "alert_rules",
        "plugin_installs",
    ] {
        let visible: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
            .fetch_one(&pool)
            .await
            .unwrap_or_else(|e| panic!("{table}: {e}"));
        assert_eq!(visible, 0, "{table}");
    }

    sqlx::query("UPDATE api_keys SET revoked_at = now()")
        .execute(&admin)
        .await
        .unwrap();
    let (status, _) = call_with_key(&api, "GET", "/v1/prompts", &key, None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(residual_app_org(&pool).await, "");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn alert_rules_belong_to_the_selected_project(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    let second = add_project(&admin, a.org, "brand-second").await;
    member(&admin, "user_a", "owner", &[&a]).await;
    let (_idp, _pool, state) = app(&admin).await;
    let api = router(state);
    let t = token("user_a", Some(&a.workos_org), Some("owner"));
    let rule = json!({"name": "rule-b", "on": "x > 1", "target": "*", "channels": []});

    let (status, body) = call(
        &api,
        "POST",
        "/v1/alert-rules",
        &t,
        Some("brand-second"),
        Some(rule),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let project: ProjectId =
        sqlx::query_scalar("SELECT project_id FROM alert_rules WHERE name = 'rule-b'")
            .fetch_one(&admin)
            .await
            .unwrap();
    assert_eq!(project, second);

    let (status, body) = call(&api, "GET", "/v1/alert-rules", &t, Some(&a.brand), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains("rule-b"), "{body}");
    let (status, body) = call(
        &api,
        "GET",
        "/v1/alert-rules",
        &t,
        Some("brand-second"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("rule-b"), "{body}");

    let uri = "/v1/alert-rules/rule-b";
    let mute = Some(json!({"status": "muted"}));
    let (status, _) = call(&api, "PATCH", uri, &t, Some(&a.brand), mute).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(&api, "DELETE", uri, &t, Some(&a.brand), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, body) = call(&api, "DELETE", uri, &t, Some("brand-second"), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn operator_and_viewer_need_a_brand_grant(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    let mut ids = Vec::new();
    for role in ["owner", "admin", "operator", "viewer"] {
        let id = member(&admin, &format!("user_{role}"), role, &[&a]).await;
        ids.push(id);
    }
    sqlx::query("DELETE FROM brand_grants")
        .execute(&admin)
        .await
        .unwrap();
    let (_idp, _pool, state) = app(&admin).await;
    let api = router(state);
    let tok = |role: &str| token(&format!("user_{role}"), Some(&a.workos_org), Some(role));
    let grant = |operator: Uuid, project: ProjectId| {
        let admin = admin.clone();
        let org = a.org;
        async move {
            sqlx::query(
                "INSERT INTO brand_grants (operator_id, project_id, org_id) VALUES ($1, $2, $3)",
            )
            .bind(operator)
            .bind(project)
            .bind(org)
            .execute(&admin)
            .await
            .unwrap();
        }
    };

    // The sole-project fallback needs a grant just as a named brand does.
    for role in ["operator", "viewer"] {
        for brand in [Some(a.brand.as_str()), None] {
            let (status, body) = call(&api, "GET", "/v1/prompts", &tok(role), brand, None).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{role} {brand:?}: {body}");
        }
        let (status, _) = call(&api, "GET", "/v1/healthz", &tok(role), None, None).await;
        assert_eq!(status, StatusCode::OK, "{role}: no brand data");
    }
    let write = json!({"name": "ungranted", "text": "x"});
    let (status, _) = call(
        &api,
        "POST",
        "/v1/prompts",
        &tok("operator"),
        Some(&a.brand),
        Some(write),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let other = add_project(&admin, a.org, "brand-second").await;
    let own_run = seed_run(&admin, a.org, a.project, "run-own").await;
    let other_run = seed_run(&admin, a.org, other, "run-other").await;

    for role in ["owner", "admin"] {
        for brand in [a.brand.as_str(), "brand-second"] {
            let (status, body) =
                call(&api, "GET", "/v1/prompts", &tok(role), Some(brand), None).await;
            assert_eq!(status, StatusCode::OK, "{role} {brand}: {body}");
        }
    }

    for (role, id) in [("operator", ids[2]), ("viewer", ids[3])] {
        grant(id, a.project).await;
        // Includes the handlers that read the authenticated project.
        for uri in [
            "/v1/prompts",
            "/v1/brands",
            "/v1/schedules",
            "/v1/recommendations",
            "/v1/anomalies",
        ] {
            let (status, body) = call(&api, "GET", uri, &tok(role), Some(&a.brand), None).await;
            assert_eq!(status, StatusCode::OK, "{role} {uri}: {body}");
        }
        let (status, _) = call(
            &api,
            "GET",
            "/v1/prompts",
            &tok(role),
            Some("brand-second"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{role}");

        // A run id does not reach around the grant.
        for suffix in ["", "/mentions", "/citations", "/provenance", "/responses"] {
            let uri = format!("/v1/runs/{other_run}{suffix}");
            let (status, body) = call(&api, "GET", &uri, &tok(role), Some(&a.brand), None).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{role} {uri}: {body}");
        }
        let uri = format!("/v1/runs/{own_run}");
        let (status, body) = call(&api, "GET", &uri, &tok(role), Some(&a.brand), None).await;
        assert_eq!(status, StatusCode::OK, "{role}: {body}");
    }
}

/// The server boots as a role that has neither DDL rights nor a row-security
/// bypass, once the migrations have been applied by another.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn server_boots_under_the_restricted_role(admin: PgPool) {
    restricted_pool(&admin).await.close().await;
    admin
        .execute("REVOKE CREATE ON SCHEMA public FROM PUBLIC")
        .await
        .unwrap();
    let storage = Storage::from_pool(admin.clone());
    let project = add_project(
        &admin,
        sqlx::query_scalar("SELECT default_org_id()")
            .fetch_one(&admin)
            .await
            .unwrap(),
        "brand-boot",
    )
    .await;
    let key = anseo_core::api_key::generate();
    storage
        .api_keys()
        .insert(project, "boot", &key.sha256_hash, &key.display_prefix)
        .await
        .unwrap();

    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL");
    let (server, _) = url
        .split('?')
        .next()
        .unwrap()
        .rsplit_once('/')
        .expect("database url");
    let options = admin.connect_options();
    let database = options.get_database().expect("test database");

    // A public bind is accepted only if the key is visible to the boot reads.
    test_env();
    let parts = build_parts(ApiBootConfig {
        database_url: format!("{server}/{database}?options[role]={APP_ROLE}"),
        bind_addr: "0.0.0.0:0".into(),
        config_path: "/nonexistent/anseo.yaml".into(),
        serve_info: None,
    })
    .await
    .expect("boot under the restricted role");
    assert_eq!(parts.state.project_id, project);
    assert_eq!(parts.state.readiness_failure, None);
}

// ── Restricted-role coverage for API-key and operator paths ─────────────────

async fn operator_call(
    app: &Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, String) {
    let credential = ("x-anseo-api-key", OPERATOR_KEY);
    send(app, method, uri, credential, None, body).await
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn manual_schedule_run_is_tenant_scoped(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    let key = api_key(&admin, &a).await;
    let schedule = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO schedules (id, project_id, name, cron, prompts, providers, org_id) \
         VALUES ($1, $2, 'nightly', 'daily', $3, $4, $5)",
    )
    .bind(schedule)
    .bind(a.project)
    .bind(json!(["prompt-aaa"]))
    .bind(json!(["openai"]))
    .bind(a.org)
    .execute(&admin)
    .await
    .unwrap();

    let (_idp, pool, state) = app(&admin).await;
    let now = chrono::Utc::now();

    // Without a tenant scope the claim is refused; with one it succeeds.
    let unscoped = claim_tick(&pool, schedule, now, "test").await;
    let refused = format!("{unscoped:?}");
    assert!(refused.contains("row-level security"), "{refused}");
    let storage = state.storage.clone();
    let claimed = tenant::with_org(
        a.org,
        claim_tick(storage.tenant_pool(), schedule, now, "test"),
    )
    .await
    .unwrap();
    assert!(matches!(claimed, ClaimOutcome::Claimed { .. }));

    let config = anseo_core::Config::from_yaml_str(
        "schema_version: \"0.1\"\nbrand:\n  name: brand-aaa\n\
         prompts:\n  - name: prompt-aaa\n    text: q\nproviders:\n  - name: openai\n",
    )
    .unwrap();
    let mock = MockProvider::new(ProviderName::Openai)
        .accept_model("gpt-4o-mini")
        .accept_model("gpt-4o")
        .accept_model("gpt-6-luna")
        .queue_response("brand-aaa is a good choice");
    let mut registry = ProviderRegistry::new();
    registry.insert(ProviderName::Openai, Arc::new(mock) as Arc<dyn Provider>);
    // A hosted API key's run is charged like any other (Story 70.3).
    seed_credits(&admin, a.org, 400).await;
    let gate = BillingCreditGate::new(state.storage.clone());
    let api = router(
        state
            .with_config(Some(Arc::new(config)))
            .with_provider_registry(Some(Arc::new(registry)))
            .with_credit_gate(Some(Arc::new(gate))),
    );

    let uri = format!("/v1/schedules/{schedule}/run");
    let (status, body) = call_with_key(&api, "POST", &uri, &key, None, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("\"prompt_run_count\":1"), "{body}");
    assert!(debits(&admin, a.org).await > 0, "the run was not charged");

    let (org, tick_status): (Uuid, String) = sqlx::query_as(
        "SELECT r.org_id, t.status FROM prompt_runs r \
         JOIN schedule_ticks t ON t.id = r.schedule_tick_id",
    )
    .fetch_one(&admin)
    .await
    .unwrap();
    assert_eq!((org, tick_status.as_str()), (a.org, "completed"));
    assert_eq!(residual_app_org(&pool).await, "");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn organization_admin_routes_are_tenant_scoped(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    let (_idp, pool, state) = app(&admin).await;
    let api = router(state);
    let org = a.org;

    // Bundle import writes projects, prompts and runs into the path's org.
    let (project, prompt, run) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let at = "2026-01-01T00:00:00Z";
    let bundle = json!({"bundle_version": "1.0", "exported_at": at, "projects": [{
        "id": project, "name": "imported", "created_at": at, "prompts": [{
            "id": prompt, "name": "imported-prompt", "text": "q", "tags": ["t"],
            "created_at": at, "runs": [{
                "id": run, "provider": "openai", "provider_model_version": "gpt-4o",
                "status": "ok", "started_at": at, "finished_at": at, "created_at": at,
            }],
        }],
    }]});
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut gzip, bundle.to_string().as_bytes()).unwrap();
    let request = Request::builder()
        .method("POST")
        .uri(format!("/v1/orgs/{org}/import/bundle"))
        .header("x-anseo-api-key", OPERATOR_KEY)
        .body(Body::from(gzip.finish().unwrap()))
        .unwrap();
    let response = api.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let body = String::from_utf8_lossy(&body);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("\"runs_imported\":1"), "{body}");
    let owners: (Uuid, Uuid, Uuid) = sqlx::query_as(
        "SELECT p.org_id, q.org_id, r.org_id FROM projects p \
         JOIN prompts q ON q.project_id = p.id JOIN prompt_runs r ON r.prompt_id = q.id \
         WHERE p.id = $1",
    )
    .bind(project)
    .fetch_one(&admin)
    .await
    .unwrap();
    assert_eq!(owners, (org, org, org));
    assert_eq!(residual_app_org(&pool).await, "");

    // Routes over other forced-RLS tables write and read back their own rows.
    let connector = json!({
        "provider": "generic_oidc", "client_id": "cid", "client_secret_ref": "ref",
        "issuer_url": "https://idp.example", "redirect_uri": "https://app.example/cb",
    });
    let dsar = json!({"kind": "access", "subject_email": "s@acme.test", "legal_basis": "art15"});
    for (uri, body, marker) in [
        (format!("/v1/orgs/{org}/sso"), connector, "generic_oidc"),
        (format!("/v1/admin/orgs/{org}/dsar"), dsar, "s@acme.test"),
    ] {
        let (status, text) = operator_call(&api, "POST", &uri, Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{uri}: {text}");
        let (status, text) = operator_call(&api, "GET", &uri, None).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {text}");
        assert!(text.contains(marker), "{uri}: {text}");
    }

    // The audit append that accompanies org creation is scoped to the new org.
    let new_org = json!({"slug": "newco", "name": "Newco"});
    let (status, text) = operator_call(&api, "POST", "/v1/orgs", Some(new_org)).await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    let audited: i64 =
        sqlx::query_scalar("SELECT count(*) FROM org_audit_events WHERE action = 'org.create'")
            .fetch_one(&admin)
            .await
            .unwrap();
    assert_eq!(audited, 1);
    assert_eq!(residual_app_org(&pool).await, "");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn operator_reads_span_organizations(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    let b = tenant_fixture(&admin, "bbb").await;
    let domain = "acme.example";
    sqlx::query("INSERT INTO entities (domain, display_name, role) VALUES ($1, $1, 'brand')")
        .bind(domain)
        .execute(&admin)
        .await
        .unwrap();
    for t in [&a, &b] {
        let consent: Uuid = sqlx::query_scalar(
            "INSERT INTO benchmark_consent (id, project_id, event, tier, terms_version, org_id) \
             VALUES (gen_random_uuid(), $1, 'optin', 'brand_visibility', 'v1', $2) RETURNING id",
        )
        .bind(t.project)
        .bind(t.org)
        .fetch_one(&admin)
        .await
        .unwrap();
        // Only A has an identified contribution.
        if t.org == a.org {
            sqlx::query(
                "INSERT INTO contributions (project_id, project_hmac, consent_record_id, \
                 verification_token, terms_version, entity_domain, org_id) \
                 VALUES ($1, 'h', $2, 't', 'v1', $3, $4)",
            )
            .bind(t.project)
            .bind(consent)
            .bind(domain)
            .bind(t.org)
            .execute(&admin)
            .await
            .unwrap();
        }
    }
    let (_idp, pool, state) = app(&admin).await;
    let storage = state.storage.clone();
    let api = router(state);

    let (status, body) = operator_call(&api, "GET", "/v1/operator/consent/kek-status", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["count"], 2, "{body}");
    let status_of = |project: ProjectId| {
        body["projects"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["project_id"] == project.to_string())
            .map(|p| p["status"].clone())
    };
    // No KEK is provisioned: the contribution is what tells the two apart.
    assert_eq!(status_of(a.project), Some(json!("shredded")));
    assert_eq!(status_of(b.project), Some(json!("pending")));

    for (uri, field) in [
        ("/v1/operator/consent/records", "records"),
        ("/v1/operator/consent/events", "events"),
    ] {
        let (status, body) = operator_call(&api, "GET", uri, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let all: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(all["count"], 2, "{uri}: {all}");
        let second = format!("{uri}?limit=1&offset=1");
        let (_, body) = operator_call(&api, "GET", &second, None).await;
        let second: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(second["count"], 1, "{uri}: {second}");
        assert_eq!(second[field][0], all[field][1], "{uri}");
    }

    for t in [&a, &b] {
        let brand = Uuid::from_bytes(t.project.into_ulid().to_bytes());
        let uri = format!("/v1/operator/brands/{brand}/accuracy");
        let (status, body) = operator_call(&api, "GET", &uri, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    // Erase finds the owning project (so its KEK is shredded) and de-links the
    // contribution before deleting the entity.
    assert!(matches!(
        storage.entities().project_for_domain(domain).await.unwrap(),
        EntityProjectMapping::Unique(_)
    ));
    let counts = storage.entities().erase(domain).await.unwrap();
    assert_eq!(counts.entity_rows, 1);
    let linked: i64 =
        sqlx::query_scalar("SELECT count(*) FROM contributions WHERE entity_domain IS NOT NULL")
            .fetch_one(&admin)
            .await
            .unwrap();
    assert_eq!(linked, 0);
    assert_eq!(residual_app_org(&pool).await, "");
}

// ── Story 70.3 — caller identity, role checks and route capabilities ────────

async fn seed_credits(admin: &PgPool, org: Uuid, qcr: i32) {
    sqlx::query(
        "INSERT INTO org_credit_balances \
         (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at) \
         VALUES ($1, 0, $2, now() + interval '30 days') \
         ON CONFLICT (org_id) DO UPDATE SET topup_remaining_qcr = EXCLUDED.topup_remaining_qcr",
    )
    .bind(org)
    .bind(qcr)
    .execute(admin)
    .await
    .unwrap();
}

/// Run Credits debited from the organization, in quarter credits.
async fn debits(admin: &PgPool, org: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT COALESCE(-SUM(delta_qcr), 0)::bigint FROM credit_ledger \
         WHERE org_id = $1 AND delta_qcr < 0",
    )
    .bind(org)
    .fetch_one(admin)
    .await
    .unwrap()
}

fn brand_uuid(project: ProjectId) -> Uuid {
    Uuid::from_bytes(project.into_ulid().to_bytes())
}

/// Every role on every route a signed-in user may reach, on every mount: the
/// role check refuses exactly what the matrix refuses.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn five_role_matrix_on_every_user_route(admin: PgPool) {
    const DENIED: &str = "your role does not permit this action";
    const ROLES: [&str; 5] = ["owner", "admin", "billing", "operator", "viewer"];
    let a = tenant_fixture(&admin, "aaa").await;
    for role in ROLES {
        member(&admin, &format!("user_{role}"), role, &[&a]).await;
    }
    let (_idp, _pool, state) = app(&admin).await;
    let api = router(state);

    let mut routes = Vec::new();
    for (method, path) in route_table::load_route_table() {
        let alias = path
            .strip_prefix("/v1/")
            .map(|rest| format!("/api/v1/{rest}"));
        for path in std::iter::once(path).chain(alias) {
            let verb = axum::http::Method::from_bytes(method.as_bytes()).unwrap();
            let Some(rule) = route_rule(&verb, &path) else {
                continue;
            };
            // `None` is a route every member may call.
            let capability = match rule.access {
                Access::Tenant(cap) => cap,
                Access::UsersOnly(cap) => Some(cap),
                _ => continue,
            };
            routes.push((method.clone(), path, capability));
        }
    }
    assert!(routes.len() > 80, "only {} routes", routes.len());
    assert!(routes.iter().any(|(_, _, cap)| cap.is_none()));

    // The only server errors an allowed call may answer with here: this setup
    // has no `anseo.yaml`, no Stripe client and no route to OpenRouter.
    const EXPECTED_UNAVAILABLE: [(&str, &str); 6] = [
        ("/v1/schedules/:id/run", "config_unavailable"),
        ("/v1/recommendations/generate", "config_unavailable"),
        ("/v1/billing/checkout", "service_unavailable"),
        ("/v1/billing/credit-packs/checkout", "service_unavailable"),
        ("/v1/billing/portal", "service_unavailable"),
        (
            "/v1/providers/openrouter/models",
            "openrouter_catalog_unavailable",
        ),
    ];

    for (method, path, capability) in &routes {
        // The nil id names nothing, so an allowed call changes no seeded row.
        let uri = route_table::concrete_path(path);
        let mounted = path.strip_prefix("/api").unwrap_or(path);
        for role in ROLES {
            let t = token(&format!("user_{role}"), Some(&a.workos_org), Some(role));
            let body = (method != "GET").then(|| json!({}));
            let (status, text) = tokio::time::timeout(
                Duration::from_secs(20),
                call(&api, method, &uri, &t, Some(&a.brand), body),
            )
            .await
            .unwrap_or_else(|_| panic!("{role} {method} {path} did not answer"));
            let denied = status == StatusCode::FORBIDDEN && text.contains(DENIED);
            assert_eq!(
                denied,
                capability.is_some_and(|cap| !role_permits(role, cap)),
                "{role} {method} {path} ({capability:?}): {status} {text}"
            );
            assert_ne!(status, StatusCode::UNAUTHORIZED, "{role} {method} {path}");
            if status.is_server_error() {
                assert!(
                    EXPECTED_UNAVAILABLE.iter().any(|(route, code)| {
                        *route == mounted && text.contains(&format!("\"{code}\""))
                    }),
                    "{role} {method} {path}: unexpected {status} {text}"
                );
            }
        }
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn hosted_api_key_is_held_to_its_own_project(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    let second = add_project(&admin, a.org, "brand-second").await;
    let b = tenant_fixture(&admin, "bbb").await;
    let own_run = seed_run(&admin, a.org, a.project, "run-own").await;
    let other_run = seed_run(&admin, a.org, second, "run-other").await;
    let key = api_key(&admin, &a).await;
    let (_idp, pool, state) = app(&admin).await;
    let api = router(state);
    let get = |uri: String, brand: Option<&'static str>| {
        let api = api.clone();
        let key = key.clone();
        async move { call_with_key(&api, "GET", &uri, &key, brand, None).await }
    };

    // Its own project, named or not, on both mounts.
    for uri in ["/v1/prompts", "/v1/runs", "/api/runs", "/healthz"] {
        for brand in [None, Some("brand-aaa"), Some("default")] {
            let (status, body) = get(uri.into(), brand).await;
            assert_eq!(status, StatusCode::OK, "{uri} {brand:?}: {body}");
        }
    }
    // A sibling project of the same organization, or another organization's.
    for uri in [
        "/v1/prompts",
        "/v1/runs",
        "/api/runs",
        "/api/citations/summary",
    ] {
        let (status, body) = get(uri.into(), Some("brand-second")).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}: {body}");
        assert!(body.contains("project_key_forbidden"), "{body}");
        let (status, body) = get(uri.into(), Some("brand-bbb")).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}: {body}");
    }
    // Run ids.
    for mount in ["/v1", "/api"] {
        let (status, body) = get(format!("{mount}/runs/{own_run}"), None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        for suffix in ["", "/mentions", "/citations", "/provenance", "/responses"] {
            let (status, body) = get(format!("{mount}/runs/{other_run}{suffix}"), None).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{mount}{suffix}: {body}");
        }
    }
    // Path project ids.
    let (status, body) = get(format!("/v1/projects/{}", a.project), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    for other in [second, b.project] {
        for uri in [
            format!("/v1/projects/{other}"),
            format!("/v1/projects/{}/providers/byo-key", brand_uuid(other)),
            format!("/v1/brands/{}/accuracy", brand_uuid(other)),
        ] {
            let (status, body) = get(uri.clone(), None).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{uri}: {body}");
        }
    }
    let (status, body) = get("/v1/projects".into(), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("brand-aaa"), "{body}");
    assert!(!body.contains("brand-second") && !body.contains("brand-bbb"));
    assert_eq!(residual_app_org(&pool).await, "");
}

/// Hosted project API keys read benchmark citations of their own project only.
/// Self-host keeps the previous, unfiltered reads.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn hosted_api_key_benchmark_reads_are_limited_to_its_project(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    let second = add_project(&admin, a.org, "brand-second").await;
    let empty = add_project(&admin, a.org, "brand-empty").await;
    let b = tenant_fixture(&admin, "bbb").await;

    let own = seed_run(&admin, a.org, a.project, "own").await;
    let own2 = seed_run(&admin, a.org, a.project, "own2").await;
    let sibling = seed_run(&admin, a.org, second, "sibling").await;
    let foreign = seed_run(&admin, b.org, b.project, "foreign").await;
    for (org, run, domain, frequency) in [
        (a.org, own, "shared.example", 2_i32),
        (a.org, own2, "shared.example", 1),
        (a.org, own, "own-top.example", 5),
        (a.org, sibling, "shared.example", 40),
        (a.org, sibling, "sibling-only.example", 30),
        (b.org, foreign, "shared.example", 100),
        (b.org, foreign, "foreign-only.example", 100),
    ] {
        sqlx::query(
            "INSERT INTO citations (id, prompt_run_id, domain, frequency, org_id) \
             VALUES (gen_random_uuid(), $1, $2, $3, $4)",
        )
        .bind(Uuid::from_bytes(run.into_ulid().to_bytes()))
        .bind(domain)
        .bind(frequency)
        .bind(org)
        .execute(&admin)
        .await
        .unwrap();
    }

    let key_a = api_key(&admin, &a).await;
    let key_second = api_key(
        &admin,
        &Tenant {
            org: a.org,
            workos_org: a.workos_org.clone(),
            brand: "brand-second".into(),
            prompt: a.prompt,
            project: second,
        },
    )
    .await;
    let key_empty = api_key(
        &admin,
        &Tenant {
            org: a.org,
            workos_org: a.workos_org.clone(),
            brand: "brand-empty".into(),
            prompt: a.prompt,
            project: empty,
        },
    )
    .await;

    let (_idp, _pool, state) = app(&admin).await;
    let api = router(state);
    let names = [
        (key_a.clone(), "brand-aaa"),
        (key_second.clone(), "brand-second"),
        (key_empty.clone(), "brand-empty"),
    ];
    let get = |api: Router, key: String, uri: &'static str| {
        let name = names.iter().find(|(k, _)| *k == key).map(|(_, n)| *n);
        async move {
            let (status, text) = call_with_key(&api, "GET", uri, &key, name, None).await;
            assert_eq!(status, StatusCode::OK, "{uri}: {text}");
            json_body(&text)
        }
    };
    let leaderboard = |body: Value| -> Vec<(String, i64)> {
        body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| {
                (
                    i["domain"].as_str().unwrap().to_string(),
                    i["citation_count"].as_i64().unwrap(),
                )
            })
            .collect()
    };
    let pair = |d: &str, n: i64| (d.to_string(), n);

    let board = "/v1/benchmark/leaderboard";
    let shared = "/v1/benchmark/profile/shared.example";
    let hidden = "/v1/benchmark/profile/sibling-only.example";

    assert_eq!(
        leaderboard(get(api.clone(), key_a.clone(), board).await),
        vec![pair("own-top.example", 5), pair("shared.example", 3)]
    );
    let p = get(api.clone(), key_a.clone(), shared).await;
    assert_eq!(p["total_citations"], 3, "{p}");
    assert_eq!(p["contributor_count"], 2, "{p}");
    assert_eq!(p["current_rank"], 2, "{p}");
    let p = get(api.clone(), key_a.clone(), hidden).await;
    assert_eq!(p["total_citations"], 0, "{p}");
    assert_eq!(p["contributor_count"], 0, "{p}");
    assert!(p["current_rank"].is_null(), "{p}");

    assert_eq!(
        leaderboard(get(api.clone(), key_second.clone(), board).await),
        vec![pair("shared.example", 40), pair("sibling-only.example", 30)]
    );
    let p = get(api.clone(), key_second, shared).await;
    assert_eq!(p["total_citations"], 40, "{p}");
    assert_eq!(p["contributor_count"], 1, "{p}");
    assert_eq!(p["current_rank"], 1, "{p}");

    assert!(leaderboard(get(api.clone(), key_empty.clone(), board).await).is_empty());

    // Naming a sibling project is refused.
    for uri in [board, shared] {
        let (status, text) =
            call_with_key(&api, "GET", uri, &key_a, Some("brand-second"), None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}: {text}");
        let (status, text) = call_with_key(&api, "GET", uri, &key_a, None, None).await;
        let diagnostics = if status == StatusCode::OK {
            String::new()
        } else {
            tenant_diagnostics(&admin, &a, &key_a).await
        };
        assert_eq!(
            status,
            StatusCode::OK,
            "no header {uri}: {text}{diagnostics}"
        );
        assert_eq!(json_body(&text), get(api.clone(), key_a.clone(), uri).await);
    }

    // Self-host is unchanged.
    let legacy = router(legacy_state(&admin));
    assert_eq!(
        leaderboard(get(legacy.clone(), key_a.clone(), board).await),
        vec![
            pair("shared.example", 143),
            pair("foreign-only.example", 100),
            pair("sibling-only.example", 30),
            pair("own-top.example", 5),
        ]
    );
    let p = get(legacy, key_a, shared).await;
    assert_eq!(p["total_citations"], 143, "{p}");
    assert_eq!(p["contributor_count"], 4, "{p}");
}

/// Tenant context and the rows a project key resolves through, for the message
/// of a failed read.
async fn tenant_diagnostics(admin: &PgPool, tenant: &Tenant, key: &str) -> String {
    let mut out = format!(
        "\norg={} project={} ({}) brand={} key_prefix={}",
        tenant.org,
        tenant.project,
        brand_uuid(tenant.project),
        tenant.brand,
        key.chars().take(12).collect::<String>()
    );
    for table in ["projects", "api_keys", "benchmark_consent"] {
        // Key hashes stay out of test logs.
        let rows: Result<String, sqlx::Error> = sqlx::query_scalar(&format!(
            "SELECT COALESCE(jsonb_agg(to_jsonb(x) - 'key_hash' - 'sha256_hash'), '[]')::text \
             FROM {table} x WHERE org_id = $1"
        ))
        .bind(tenant.org)
        .fetch_one(admin)
        .await;
        out.push_str(&format!("\n{table}: {rows:?}"));
    }
    out
}

/// The calls `apps/mcp` makes with a project API key: allowed on its own
/// project, refused elsewhere and on closed routes.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn hosted_api_key_mcp_calls_and_closed_routes(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    add_project(&admin, a.org, "brand-second").await;
    let key = api_key(&admin, &a).await;
    let (_idp, _pool, state) = app(&admin).await;
    let api = router(state);

    let metrics = "/v1/analytics/metrics";
    let (status, body) = call_with_key(&api, "GET", metrics, &key, None, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let uri = "/v1/recommendations";
    let (status, body) = call_with_key(&api, "GET", uri, &key, Some("brand-second"), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    for (method, uri) in [
        ("POST", "/v1/setup/clickhouse/install"),
        ("POST", "/v1/projects"),
        ("POST", "/v1/setup/api-keys/openai"),
        ("GET", "/v1/billing/credits"),
        ("POST", "/v1/analytics/byok"),
        ("GET", "/v1/mcp/calls"),
        ("PUT", "/v1/setup/brand"),
        (
            "POST",
            "/v1/analytics/recipes/credit_burn_and_margin_forecast/run",
        ),
    ] {
        let body = (method != "GET").then(|| json!({"name": "x", "parameters": {}}));
        let (status, text) = call_with_key(&api, method, uri, &key, None, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}: {text}");
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn hosted_api_key_sees_only_its_projects_dashboards(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    add_project(&admin, a.org, "brand-second").await;
    member(&admin, "user_a", "owner", &[&a]).await;
    let key = api_key(&admin, &a).await;
    let (_idp, _pool, state) = app(&admin).await;
    let api = router(state);
    let owner = token("user_a", Some(&a.workos_org), Some("owner"));

    let mut ids = Vec::new();
    for brand in ["brand-aaa", "brand-second"] {
        let body = Some(json!({"name": brand, "template_id": "executive_overview"}));
        let uri = "/v1/dashboards";
        let (status, text) = call(&api, "POST", uri, &owner, Some(brand), body).await;
        assert_eq!(status, StatusCode::CREATED, "{text}");
        let created: Value = serde_json::from_str(&text).unwrap();
        ids.push(created["id"].as_str().unwrap().to_string());
    }

    for mount in ["/v1", "/api/v1"] {
        let uri = format!("{mount}/dashboards");
        let (status, body) = call_with_key(&api, "GET", &uri, &key, None, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains(&ids[0]) && !body.contains(&ids[1]), "{body}");
        let other = format!("{mount}/dashboards/{}", ids[1]);
        for (method, uri) in [
            ("GET", other.clone()),
            ("GET", format!("{other}/data")),
            ("GET", format!("{other}/share-links")),
            ("POST", format!("{other}/duplicate")),
            ("POST", format!("{other}/pin")),
            ("DELETE", other.clone()),
        ] {
            let (status, body) = call_with_key(&api, method, &uri, &key, None, None).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}: {body}");
        }
        let share = format!("{mount}/dashboards/{}/share-links", ids[0]);
        let (status, body) = call_with_key(&api, "POST", &share, &key, None, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

        let own = format!("{mount}/dashboards/{}", ids[0]);
        let (status, body) = call_with_key(&api, "GET", &own, &key, None, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let permissions = &json_body(&body)["permissions"];
        assert_eq!(permissions["can_write"], true, "{body}");
        assert_eq!(permissions["can_share"], false, "{body}");
        let (status, body) = call(&api, "GET", &own, &owner, Some("brand-aaa"), None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(json_body(&body)["permissions"]["can_share"], true, "{body}");
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn hosted_api_key_cannot_reach_or_leave_a_dashboard_without_widgets(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    member(&admin, "user_a", "owner", &[&a]).await;
    let key = api_key(&admin, &a).await;
    let (_idp, _pool, state) = app(&admin).await;
    let api = router(state);
    let owner = token("user_a", Some(&a.workos_org), Some("owner"));
    let uri = "/v1/dashboards";

    let body = Some(json!({"name": "empty"}));
    let (status, text) = call(&api, "POST", uri, &owner, Some("brand-aaa"), body).await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    let empty = json_body(&text)["id"].as_str().unwrap().to_string();

    let body = Some(json!({"name": "mine", "template_id": "executive_overview"}));
    let (status, text) = call_with_key(&api, "POST", uri, &key, None, body).await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    let created = json_body(&text);
    let mine = created["id"].as_str().unwrap().to_string();

    for mount in ["/v1", "/api/v1"] {
        let list = format!("{mount}/dashboards");
        let (status, body) = call_with_key(&api, "GET", &list, &key, None, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains(&mine) && !body.contains(&empty), "{body}");

        let hidden = format!("{list}/{empty}");
        for (method, uri) in [
            ("GET", hidden.clone()),
            ("GET", format!("{hidden}/data")),
            ("POST", format!("{hidden}/duplicate")),
            ("DELETE", hidden.clone()),
        ] {
            let (status, body) = call_with_key(&api, method, &uri, &key, None, None).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}: {body}");
        }

        let body = Some(json!({"name": "blank"}));
        let (status, text) = call_with_key(&api, "POST", &list, &key, None, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{text}");
    }

    let own = format!("{uri}/{mine}");
    let (status, text) = call_with_key(&api, "GET", &own, &key, None, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let dashboard = json_body(&text);
    let widgets: Vec<String> = dashboard["widgets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["id"].as_str().unwrap().to_string())
        .collect();
    assert!(widgets.len() > 1, "{text}");
    // Concurrent removals leave exactly one widget.
    let mut removals = tokio::task::JoinSet::new();
    for widget in &widgets {
        let (api, key) = (api.clone(), key.clone());
        let path = format!("{own}/widgets/{widget}");
        removals.spawn(async move {
            call_with_key(&api, "DELETE", &path, &key, None, None)
                .await
                .0
        });
    }
    let mut refused = 0;
    while let Some(status) = removals.join_next().await {
        let status = status.unwrap();
        if status == StatusCode::FORBIDDEN {
            refused += 1;
        } else {
            assert!(status.is_success(), "{status}");
        }
    }
    assert_eq!(refused, 1);
    let (status, text) = call_with_key(&api, "GET", &own, &key, None, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let remaining = json_body(&text)["widgets"].clone();
    assert_eq!(remaining.as_array().unwrap().len(), 1, "{text}");
    let last = remaining[0]["id"].as_str().unwrap();
    let path = format!("{own}/widgets/{last}");
    let (status, text) = call_with_key(&api, "DELETE", &path, &key, None, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{text}");

    // A signed-in user is not limited.
    let (status, text) = call(&api, "DELETE", &path, &owner, Some("brand-aaa"), None).await;
    assert!(status.is_success(), "{status}: {text}");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn hosted_project_creation_grants_the_creator_and_reports_taken_names(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    tenant_fixture(&admin, "bbb").await;
    let operator = member_without_grant(&admin, "user_a", "operator", &a).await;
    let (_idp, _pool, state) = app(&admin).await;
    let api = router(state);
    let bearer = token("user_a", Some(&a.workos_org), Some("operator"));
    let uri = "/v1/projects";

    let body = Some(json!({"name": "fresh-brand"}));
    let (status, text) = call(&api, "POST", uri, &bearer, None, body).await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    let id = json_body(&text)["project_id"].as_str().unwrap().to_string();

    let granted: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM brand_grants \
         WHERE operator_id = $1 AND project_id = $2 AND org_id = $3)",
    )
    .bind(operator)
    .bind(project_id_for_name("fresh-brand"))
    .bind(a.org)
    .fetch_one(&admin)
    .await
    .unwrap();
    assert!(granted);
    let owner: (Option<Uuid>, Uuid) =
        sqlx::query_as("SELECT organization_id, org_id FROM projects WHERE id = $1")
            .bind(project_id_for_name("fresh-brand"))
            .fetch_one(&admin)
            .await
            .unwrap();
    assert_eq!(owner, (Some(a.org), a.org));
    let (status, text) = call(&api, "GET", uri, &bearer, None, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains(&id), "{text}");
    let (status, text) = call(&api, "GET", &format!("{uri}/{id}"), &bearer, None, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");

    // Another organization's project name is a conflict, not a server error.
    let body = Some(json!({"name": "brand-bbb"}));
    let (status, text) = call(&api, "POST", uri, &bearer, None, body).await;
    assert_eq!(status, StatusCode::CONFLICT, "{text}");
    assert!(text.contains("project_exists"), "{text}");

    // A grant that fails leaves no project behind.
    let storage = Storage::from_pool(restricted_pool(&admin).await);
    let brand = anseo_core::BrandConfig {
        name: "orphan-brand".into(),
        variants: Vec::new(),
        site_url: None,
    };
    let failed = storage
        .orgs()
        .create_project_with_grant(a.org, Uuid::new_v4(), &brand)
        .await;
    assert!(failed.is_err(), "{failed:?}");
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM projects WHERE name = 'orphan-brand'")
        .fetch_one(&admin)
        .await
        .unwrap();
    assert_eq!(left, 0);
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn hosted_audits_fetch_only_public_web_addresses(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    member(&admin, "user_a", "owner", &[&a]).await;
    let (_idp, _pool, state) = app(&admin).await;
    let api = router(state);
    let bearer = token("user_a", Some(&a.workos_org), Some("owner"));
    let internal = MockServer::start().await;

    for target in [
        internal.uri(),
        "http://169.254.169.254/latest/meta-data/".to_string(),
        "http://localhost:8080/".to_string(),
        "file:///etc/hosts".to_string(),
        "/etc/hosts".to_string(),
    ] {
        let body = Some(json!({"target": target}));
        let (status, text) = call(&api, "POST", "/v1/audit", &bearer, None, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{target}: {text}");
        assert!(text.contains("invalid_target"), "{text}");
    }
    assert!(internal.received_requests().await.unwrap().is_empty());
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn hosted_brand_rename_keeps_grants_keys_history_and_dashboards(admin: PgPool) {
    use anseo_storage::repositories::org_provider_keys::OrgProviderKeysRepo;
    let a = tenant_fixture(&admin, "aaa").await;
    tenant_fixture(&admin, "bbb").await;
    member(&admin, "user_a", "owner", &[&a]).await;
    let operator = member_without_grant(&admin, "user_o", "operator", &a).await;
    let (_idp, _pool, state) = app(&admin).await;
    let api = router(state.with_secret_store(Arc::new(anseo_core::InMemoryStore::new())));
    let owner = token("user_a", Some(&a.workos_org), Some("owner"));
    let op = token("user_o", Some(&a.workos_org), Some("operator"));

    let body = Some(json!({"name": "fresh-brand"}));
    let (status, text) = call(&api, "POST", "/v1/projects", &op, None, body).await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    let old = project_id_for_name("fresh-brand");
    let old_uuid = brand_uuid(old);

    let vault = OrgProviderKeysRepo::new(&admin);
    vault
        .upsert(
            a.org,
            Some(old_uuid),
            "openai",
            &anseo_core::Secret::new("sk-rename-test-key".to_string()),
        )
        .await
        .unwrap();
    for sql in [
        "INSERT INTO audit_runs (id, org_id, project_id, target, overall_score, pages_crawled, report) \
         VALUES (gen_random_uuid(), $1, $2, 'https://example.com', 50, 1, '{}')",
        "INSERT INTO brand_ground_truth_facts (id, organization_id, project_id, entity, fact_key, fact_value) \
         VALUES (gen_random_uuid(), $1, $2, 'fresh', 'k', 'v')",
    ] {
        sqlx::query(sql)
            .bind(a.org)
            .bind(old_uuid)
            .execute(&admin)
            .await
            .unwrap();
    }
    for sql in [
        "INSERT INTO crawler_events (project_id, ts, bot_id, path, status, source_adapter, raw_event_id, privacy_mode) \
         VALUES ($1, now(), 'bot', '/', 200, 'test', 'e1', 'raw')",
        "INSERT INTO contribution_resolutions (project_id, token_hash, decision) VALUES ($1, 'h', 'resolved')",
    ] {
        sqlx::query(sql).bind(old_uuid).execute(&admin).await.unwrap();
    }

    let body = Some(json!({"name": "board", "template_id": "executive_overview"}));
    let (status, text) = call(
        &api,
        "POST",
        "/v1/dashboards",
        &owner,
        Some("fresh-brand"),
        body,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    let dashboard: Uuid = json_body(&text)["id"].as_str().unwrap().parse().unwrap();
    let (status, text) = call(
        &api,
        "POST",
        &format!("/v1/dashboards/{dashboard}/share-links"),
        &owner,
        Some("fresh-brand"),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    // A widget may name its brand in ULID form.
    sqlx::query(
        "UPDATE dashboard_widgets SET params = jsonb_set(params, '{brand_id}', to_jsonb($1::text)) \
         WHERE id = (SELECT id FROM dashboard_widgets WHERE dashboard_id = $2 LIMIT 1)",
    )
    .bind(old.to_string())
    .bind(dashboard)
    .execute(&admin)
    .await
    .unwrap();

    let uri = "/v1/setup/brand";
    // A key that cannot be decrypted stops the rename and changes nothing.
    let broken: Uuid = sqlx::query_scalar(
        "INSERT INTO org_provider_keys (org_id, project_id, provider, ciphertext, nonce, key_hint) \
         VALUES ($1, $2, 'anthropic', decode(repeat('00', 16), 'hex'), decode(repeat('00', 12), 'hex'), 'abcd') \
         RETURNING id",
    )
    .bind(a.org)
    .bind(old_uuid)
    .fetch_one(&admin)
    .await
    .unwrap();
    let body = Some(json!({"name": "renamed-brand"}));
    let (status, text) = call(&api, "PUT", uri, &owner, Some("fresh-brand"), body).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{text}");
    assert!(text.contains("vault_unavailable"), "{text}");
    let kept = vault
        .decrypt_for_run(a.org, old_uuid, "openai")
        .await
        .unwrap();
    assert_eq!(kept.unwrap().expose(), "sk-rename-test-key");
    sqlx::query("DELETE FROM org_provider_keys WHERE id = $1")
        .bind(broken)
        .execute(&admin)
        .await
        .unwrap();

    let body = Some(json!({"name": "brand-bbb"}));
    let (status, text) = call(&api, "PUT", uri, &owner, Some("fresh-brand"), body).await;
    assert_eq!(status, StatusCode::CONFLICT, "{text}");
    assert!(text.contains("project_exists"), "{text}");
    assert!(!text.contains("duplicate key"), "{text}");

    let body = Some(json!({"name": "renamed-brand"}));
    let (status, text) = call(&api, "PUT", uri, &owner, Some("fresh-brand"), body).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let new = project_id_for_name("renamed-brand");
    let new_uuid = brand_uuid(new);

    for table in [
        "brand_grants",
        "org_provider_keys",
        "audit_runs",
        "brand_ground_truth_facts",
        "crawler_events",
        "contribution_resolutions",
    ] {
        let rows: Vec<Uuid> = sqlx::query_scalar(&format!(
            "SELECT project_id FROM {table} WHERE project_id IN ($1, $2)"
        ))
        .bind(old_uuid)
        .bind(new_uuid)
        .fetch_all(&admin)
        .await
        .unwrap();
        assert_eq!(rows, vec![new_uuid], "{table}");
    }
    let moved = vault
        .decrypt_for_run(a.org, new_uuid, "openai")
        .await
        .unwrap();
    assert_eq!(moved.unwrap().expose(), "sk-rename-test-key");

    // Renaming one prompt carries its recommendations along.
    let body = Some(json!({"name": "first-prompt", "text": "q"}));
    let (status, text) = call(
        &api,
        "POST",
        "/v1/prompts",
        &owner,
        Some("renamed-brand"),
        body,
    )
    .await;
    assert!(status.is_success(), "{status}: {text}");
    let prompt = json_body(&text)["id"].as_str().unwrap().to_string();
    sqlx::query(
        "INSERT INTO recommendations (id, project_id, kind, severity, confidence_band, state, \
         summary, payload, traceability, reproducibility_class, input_fingerprint, \
         engine_version, org_id) \
         VALUES (gen_random_uuid(), $1, 'k', 's', 'c', 'generated', 's', \
         jsonb_build_object('affected_prompt_id', $2::text), '{}', 'r', 'f', '1', $3)",
    )
    .bind(new_uuid)
    .bind(&prompt)
    .bind(a.org)
    .execute(&admin)
    .await
    .unwrap();
    let body = Some(json!({"name": "second-prompt", "text": "q"}));
    let (status, text) = call(
        &api,
        "PUT",
        &format!("/v1/prompts/{prompt}"),
        &owner,
        Some("renamed-brand"),
        body,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let renamed_prompt = json_body(&text)["id"].as_str().unwrap().to_string();
    assert_ne!(renamed_prompt, prompt);
    let affected: String = sqlx::query_scalar(
        "SELECT payload->>'affected_prompt_id' FROM recommendations WHERE project_id = $1",
    )
    .bind(new_uuid)
    .fetch_one(&admin)
    .await
    .unwrap();
    assert_eq!(affected, renamed_prompt);

    let granted: Uuid =
        sqlx::query_scalar("SELECT project_id FROM brand_grants WHERE operator_id = $1")
            .bind(operator)
            .fetch_one(&admin)
            .await
            .unwrap();
    assert_eq!(granted, new_uuid);
    let (status, text) = call(&api, "GET", uri, &op, Some("renamed-brand"), None).await;
    assert_eq!(status, StatusCode::OK, "{text}");

    let brands: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT params->>'brand_id' FROM dashboard_widgets WHERE dashboard_id = $1",
    )
    .bind(dashboard)
    .fetch_all(&admin)
    .await
    .unwrap();
    assert_eq!(brands, vec![new_uuid.to_string()]);
    let shared: Vec<Uuid> = sqlx::query_scalar(
        "SELECT unnest(authorized_brand_ids) FROM dashboard_share_links WHERE dashboard_id = $1",
    )
    .bind(dashboard)
    .fetch_all(&admin)
    .await
    .unwrap();
    assert_eq!(shared, vec![new_uuid]);

    // Append-only verdicts block a rename instead of being left behind.
    sqlx::query(
        "INSERT INTO accuracy_verdicts (claim_id, entity, status, rationale, org_id, project_id) \
         VALUES (gen_random_uuid(), 'e', 'accurate', 'r', $1, $2)",
    )
    .bind(a.org)
    .bind(new_uuid)
    .execute(&admin)
    .await
    .unwrap();
    let body = Some(json!({"name": "again-brand"}));
    let (status, text) = call(&api, "PUT", uri, &owner, Some("renamed-brand"), body).await;
    assert_eq!(status, StatusCode::CONFLICT, "{text}");
    assert!(text.contains("rename_blocked_has_verdicts"), "{text}");
}

/// A secret store that cannot be read.
struct BrokenStore;

impl anseo_core::SecretStore for BrokenStore {
    fn get(&self, _: &str) -> Result<anseo_core::Secret, anseo_core::SecretStoreError> {
        Err(anseo_core::SecretStoreError::InvalidPassphrase)
    }
    fn set(&self, _: &str, _: anseo_core::Secret) -> Result<(), anseo_core::SecretStoreError> {
        Err(anseo_core::SecretStoreError::InvalidPassphrase)
    }
    fn remove(&self, _: &str) -> Result<(), anseo_core::SecretStoreError> {
        Err(anseo_core::SecretStoreError::InvalidPassphrase)
    }
    fn backend_name(&self) -> &'static str {
        "broken"
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn brand_rename_is_refused_while_the_secret_store_holds_project_secrets(admin: PgPool) {
    use anseo_core::{provider_secret_key, InMemoryStore, Secret, SecretStore};
    let a = tenant_fixture(&admin, "aaa").await;
    member(&admin, "user_a", "owner", &[&a]).await;
    let (_idp, _pool, state) = app(&admin).await;
    let store = Arc::new(InMemoryStore::new());
    let broken = router(state.clone().with_secret_store(Arc::new(BrokenStore)));
    let api = router(state.with_secret_store(store.clone()));
    let owner = token("user_a", Some(&a.workos_org), Some("owner"));
    let old = a.project;
    let new = project_id_for_name("renamed-brand");
    let uri = "/v1/setup/brand";
    let rename = || Some(json!({"name": "renamed-brand"}));

    for key in [
        provider_secret_key(&old.to_string(), "openai"),
        anseo_benchmark::kek_secret_key(&old.to_string()),
        anseo_benchmark::kek_secret_key(&brand_uuid(old).to_string()),
    ] {
        store.set(&key, Secret::new("sk-held-secret")).unwrap();
        let (status, text) = call(&api, "PUT", uri, &owner, Some(&a.brand), rename()).await;
        assert_eq!(status, StatusCode::CONFLICT, "{key}: {text}");
        assert!(text.contains("rename_blocked_has_secrets"), "{text}");
        assert!(!text.contains("sk-held-secret"), "{text}");
        store.remove(&key).unwrap();
    }

    let (status, text) = call(&broken, "PUT", uri, &owner, Some(&a.brand), rename()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{text}");
    assert!(text.contains("secret_store_unavailable"), "{text}");

    // A deployment-wide secret is not tied to the project.
    store
        .set("openai", Secret::new("sk-global-secret"))
        .unwrap();
    let (status, text) = call(&api, "PUT", uri, &owner, Some(&a.brand), rename()).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(json_body(&text)["project_id"], new.to_string());
}

/// Self-host renames exactly as before Story 70.3.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn self_host_rename_is_unchanged(admin: PgPool) {
    use anseo_core::{prompt_id_for, provider_secret_key, InMemoryStore, Secret, SecretStore};
    let a = tenant_fixture(&admin, "legacy").await;
    tenant_fixture(&admin, "taken").await;
    let key = api_key(&admin, &a).await;
    let old = a.project;
    let old_uuid = brand_uuid(old);
    let store = Arc::new(InMemoryStore::new());
    store
        .set(
            &provider_secret_key(&old.to_string(), "openai"),
            Secret::new("sk-held-secret"),
        )
        .unwrap();
    let (events, _) = tokio::sync::broadcast::channel(8);
    let api = router(
        AppState::new(
            Arc::new(Storage::from_pool(admin.clone())),
            old,
            events,
            Arc::new(a.brand.clone()),
        )
        .with_secret_store(store),
    );
    let own = Some(a.brand.as_str());

    for sql in [
        "INSERT INTO audit_runs (id, org_id, project_id, target, overall_score, pages_crawled, report) \
         VALUES (gen_random_uuid(), $1, $2, 'https://example.com', 50, 1, '{}')",
        "INSERT INTO accuracy_verdicts (claim_id, entity, status, rationale, org_id, project_id) \
         VALUES (gen_random_uuid(), 'e', 'accurate', 'r', $1, $2)",
    ] {
        sqlx::query(sql)
            .bind(a.org)
            .bind(old_uuid)
            .execute(&admin)
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO recommendations (id, project_id, kind, severity, confidence_band, state, \
         summary, payload, traceability, reproducibility_class, input_fingerprint, \
         engine_version, org_id) \
         VALUES (gen_random_uuid(), $1, 'k', 's', 'c', 'generated', 's', \
         jsonb_build_object('affected_prompt_id', $2::text), '{}', 'r', 'f', '1', $3)",
    )
    .bind(old_uuid)
    .bind(a.prompt.to_string())
    .bind(a.org)
    .execute(&admin)
    .await
    .unwrap();
    let affected = || async {
        sqlx::query_scalar::<_, String>(
            "SELECT payload->>'affected_prompt_id' FROM recommendations",
        )
        .fetch_one(&admin)
        .await
        .unwrap()
    };

    // A prompt rename leaves the recommendation's prompt id alone.
    let (status, text) = call_with_key(
        &api,
        "PUT",
        &format!("/v1/prompts/{}", a.prompt),
        &key,
        own,
        Some(json!({"name": "second-prompt", "text": "q"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(affected().await, a.prompt.to_string());
    let second = prompt_id_for(&a.brand, "second-prompt");
    sqlx::query(
        "UPDATE recommendations SET payload = jsonb_build_object('affected_prompt_id', $1::text)",
    )
    .bind(second.to_string())
    .execute(&admin)
    .await
    .unwrap();

    let ingest = || {
        Some(
            json!({"prompt_slug": "undeclared", "provider": "openai", "model": "m", "response_text": "x"}),
        )
    };
    for _ in 0..60 {
        let (status, text) =
            call_with_key(&api, "POST", "/v1/ingest/run", &key, own, ingest()).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{text}");
    }
    let (status, text) = call_with_key(&api, "POST", "/v1/ingest/run", &key, own, ingest()).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{text}");

    let uri = "/v1/setup/brand";
    let body = Some(json!({"name": "brand-taken"}));
    let (status, text) = call_with_key(&api, "PUT", uri, &key, own, body).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{text}");
    assert!(text.contains("rename_failed"), "{text}");
    assert!(text.contains("duplicate key"), "{text}");

    // Neither the stored secret nor the verdicts stop the rename.
    let body = Some(json!({"name": "legacy-renamed"}));
    let (status, text) = call_with_key(&api, "PUT", uri, &key, own, body).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let new = project_id_for_name("legacy-renamed");
    assert_eq!(json_body(&text)["project_id"], new.to_string());
    assert_eq!(json_body(&text)["restart_required"], true);

    let audits: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_runs")
        .fetch_one(&admin)
        .await
        .unwrap();
    assert_eq!(audits, 0);
    let verdict: Uuid = sqlx::query_scalar("SELECT project_id FROM accuracy_verdicts")
        .fetch_one(&admin)
        .await
        .unwrap();
    assert_eq!(verdict, old_uuid);
    assert_eq!(affected().await, second.to_string());
    let prompts = Storage::from_pool(admin.clone())
        .prompts()
        .list_by_project(new)
        .await
        .unwrap();
    assert_eq!(
        prompts[0].id,
        prompt_id_for("legacy-renamed", "second-prompt")
    );

    // The ingest rate-limit window stays with the old id.
    let (status, text) = call_with_key(
        &api,
        "POST",
        "/v1/ingest/run",
        &key,
        Some("legacy-renamed"),
        ingest(),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{text}");
}

/// A hosted rename carries the ingest rate-limit window to the new id.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn hosted_rename_moves_the_ingest_rate_limit(admin: PgPool) {
    let a = tenant_fixture(&admin, "limited").await;
    let key = api_key(&admin, &a).await;
    member(&admin, "user_a", "owner", &[&a]).await;
    let (_idp, _pool, state) = app(&admin).await;
    let api = router(state.with_secret_store(Arc::new(anseo_core::InMemoryStore::new())));
    let owner = token("user_a", Some(&a.workos_org), Some("owner"));
    let ingest = || {
        Some(
            json!({"prompt_slug": "undeclared", "provider": "openai", "model": "m", "response_text": "x"}),
        )
    };
    for _ in 0..60 {
        let (status, text) = call_with_key(
            &api,
            "POST",
            "/v1/ingest/run",
            &key,
            Some(&a.brand),
            ingest(),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{text}");
    }
    let body = Some(json!({"name": "limited-renamed"}));
    let (status, text) = call(&api, "PUT", "/v1/setup/brand", &owner, Some(&a.brand), body).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, text) = call_with_key(
        &api,
        "POST",
        "/v1/ingest/run",
        &key,
        Some("limited-renamed"),
        ingest(),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{text}");
}

struct FixedCaller(anseo_core::access::CallerContext);

#[async_trait::async_trait]
impl anseo_core::access::CallerResolver for FixedCaller {
    async fn resolve(
        &self,
        _scope: &anseo_core::access::AuthScope,
        _parts: &axum::http::request::Parts,
    ) -> Result<Option<anseo_core::access::CallerContext>, anseo_core::access::ResolveError> {
        Ok(Some(self.0))
    }
}

/// Outside hosted mode a caller context does not make suggestions billable.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn self_host_suggestions_stay_uncharged_with_a_caller(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    let key = api_key(&admin, &a).await;
    let answer = r#"[{"name":"best-crm","text":"Best CRM?","category":"c"}]"#;
    let mock = MockProvider::new(ProviderName::Openai).queue_response(answer);
    let mut registry = ProviderRegistry::new();
    registry.insert(ProviderName::Openai, Arc::new(mock) as Arc<dyn Provider>);
    let (events, _) = tokio::sync::broadcast::channel(8);
    let caller = anseo_core::access::CallerContext {
        org_id: a.org,
        operator_id: None,
    };
    let api = router(
        AppState::new(
            Arc::new(Storage::from_pool(admin.clone())),
            a.project,
            events,
            Arc::new(a.brand.clone()),
        )
        .with_provider_registry(Some(Arc::new(registry)))
        .with_caller_resolver(Arc::new(FixedCaller(caller))),
    );
    let body = Some(json!({"provider": "openai"}));
    let (status, text) = call_with_key(
        &api,
        "POST",
        "/v1/prompts/suggest",
        &key,
        Some(&a.brand),
        body,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("best-crm"), "{text}");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn hosted_policy_binds_callers_without_an_operator(admin: PgPool) {
    use anseo_authz::policy::StoragePolicy;
    use anseo_core::access::{AccessPolicy, CallerContext, Decision};
    use anseo_storage::key_scope::with_key_project;

    let a = tenant_fixture(&admin, "aaa").await;
    let second = add_project(&admin, a.org, "brand-second").await;
    let b = tenant_fixture(&admin, "bbb").await;
    let ctx = CallerContext {
        org_id: a.org,
        operator_id: None,
    };
    let own = brand_uuid(a.project);
    let (_idp, _pool, state) = app(&admin).await;
    let policies: [Arc<dyn AccessPolicy>; 2] = [
        Arc::new(StoragePolicy::hosted(Arc::new(Storage::from_pool(
            admin.clone(),
        )))),
        // What a hosted server installs.
        state.policy.clone(),
    ];
    for policy in policies {
        let unbound = policy.can_access_brand(&ctx, own).await;
        assert!(matches!(unbound, Decision::Deny { .. }), "{unbound:?}");
        let bound = with_key_project(own, policy.can_access_brand(&ctx, own)).await;
        assert!(matches!(bound, Decision::Allow { .. }), "{bound:?}");
        for brand in [brand_uuid(second), brand_uuid(b.project)] {
            let denied = with_key_project(own, policy.can_access_brand(&ctx, brand)).await;
            assert!(matches!(denied, Decision::Deny { .. }), "{denied:?}");
        }
        // A binding to a project of another organization grants nothing.
        let foreign = brand_uuid(b.project);
        let denied = with_key_project(foreign, policy.can_access_brand(&ctx, foreign)).await;
        assert!(matches!(denied, Decision::Deny { .. }), "{denied:?}");
    }

    // A deployment's own policy cannot widen the key either.
    let overlaid = state.with_policy(Arc::new(AllowAll));
    let unbound = overlaid.brand_access(&ctx, own).await;
    assert!(matches!(unbound, Decision::Deny { .. }), "{unbound:?}");
    let bound = with_key_project(own, overlaid.brand_access(&ctx, own)).await;
    assert!(matches!(bound, Decision::Allow { .. }), "{bound:?}");
    for brand in [brand_uuid(second), brand_uuid(b.project)] {
        let denied = with_key_project(own, overlaid.brand_access(&ctx, brand)).await;
        assert!(matches!(denied, Decision::Deny { .. }), "{denied:?}");
    }
    let foreign = brand_uuid(b.project);
    let denied = with_key_project(foreign, overlaid.brand_access(&ctx, foreign)).await;
    assert!(matches!(denied, Decision::Deny { .. }), "{denied:?}");

    // Self-host is unchanged.
    let legacy = StoragePolicy::new(Arc::new(Storage::from_pool(admin.clone())));
    let allowed = legacy.can_access_brand(&ctx, brand_uuid(b.project)).await;
    assert!(matches!(allowed, Decision::Allow { .. }), "{allowed:?}");
}

/// The hosted policy decides as the role matrix and the storage-backed matrix
/// policy do, for every role and capability and for brand grants.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn hosted_policy_agrees_with_the_storage_policy(admin: PgPool) {
    use anseo_api::middleware::hosted_policy::HostedPolicy;
    use anseo_authz::matrix::ALL_ROLES;
    use anseo_authz::policy::StoragePolicy;
    use anseo_core::access::{AccessPolicy, CallerContext, Decision};
    use anseo_storage::key_scope::with_key_project;

    let a = tenant_fixture(&admin, "aaa").await;
    let second = add_project(&admin, a.org, "brand-second").await;
    let b = tenant_fixture(&admin, "bbb").await;
    let storage = Arc::new(Storage::from_pool(restricted_pool(&admin).await));
    let hosted = HostedPolicy::new(storage.clone());
    let reference = StoragePolicy::hosted(storage);
    let kind = |d: Decision| match d {
        Decision::Allow { role } => format!("allow {role:?}"),
        Decision::Deny { .. } => "deny".to_string(),
        Decision::Unavailable => "unavailable".to_string(),
    };

    let mut callers = vec![(None, Some(Role::Operator))];
    for &role in ALL_ROLES {
        let slug = ["owner", "admin", "billing", "operator", "viewer"]
            .into_iter()
            .find(|slug| Role::from_slug(slug) == Some(role))
            .expect("every matrix role has a slug");
        let id = member(&admin, &format!("user_{slug}"), slug, &[&a]).await;
        callers.push((Some(id), Some(role)));
        let bare = member_without_grant(&admin, &format!("bare_{slug}"), slug, &a).await;
        callers.push((Some(bare), Some(role)));
    }
    callers.push((Some(member(&admin, "user_b", "owner", &[&b]).await), None));
    for (operator_id, role) in callers {
        let ctx = CallerContext {
            org_id: a.org,
            operator_id,
        };
        for &cap in ALL_CAPABILITIES {
            let decided = hosted.authorize(&ctx, cap.slug()).await;
            let expected = role.is_some_and(|role| is_allowed(role, cap));
            assert_eq!(
                matches!(decided, Decision::Allow { .. }),
                expected,
                "{operator_id:?} {role:?} {cap:?}: {decided:?}"
            );
            assert_eq!(
                kind(decided),
                kind(reference.authorize(&ctx, cap.slug()).await),
                "{operator_id:?} {cap:?}"
            );
        }
        for cap in ["unknown", "Run_Read", ""] {
            let decided = hosted.authorize(&ctx, cap).await;
            assert!(matches!(decided, Decision::Deny { .. }), "{cap:?}");
            assert_eq!(kind(decided), kind(reference.authorize(&ctx, cap).await));
        }
        for brand in [a.project, second, b.project] {
            let brand = brand_uuid(brand);
            assert_eq!(
                kind(hosted.can_access_brand(&ctx, brand).await),
                kind(reference.can_access_brand(&ctx, brand).await),
                "{operator_id:?} {brand}"
            );
        }
    }

    // Brand grants decide for operator and viewer; owner and admin see every
    // brand of the organization and billing sees none.
    for (slug, granted, ungranted) in [
        ("owner", true, true),
        ("admin", true, true),
        ("billing", false, false),
        ("operator", true, false),
        ("viewer", true, false),
    ] {
        let id = member(&admin, &format!("grant_{slug}"), slug, &[&a]).await;
        let ctx = CallerContext {
            org_id: a.org,
            operator_id: Some(id),
        };
        for (brand, expected) in [
            (a.project, granted),
            (second, ungranted),
            (b.project, false),
        ] {
            let brand = brand_uuid(brand);
            let decided = hosted.can_access_brand(&ctx, brand).await;
            assert_eq!(
                matches!(decided, Decision::Allow { .. }),
                expected,
                "{slug} {brand}: {decided:?}"
            );
            assert_eq!(
                kind(decided),
                kind(reference.can_access_brand(&ctx, brand).await)
            );
        }
        sqlx::query(
            "INSERT INTO brand_grants (operator_id, project_id, org_id) VALUES ($1, $2, $3)",
        )
        .bind(id)
        .bind(second)
        .bind(a.org)
        .execute(&admin)
        .await
        .unwrap();
        let brand = brand_uuid(second);
        let decided = hosted.can_access_brand(&ctx, brand).await;
        assert_eq!(
            matches!(decided, Decision::Allow { .. }),
            granted,
            "{slug} after a grant: {decided:?}"
        );
        assert_eq!(
            kind(decided),
            kind(reference.can_access_brand(&ctx, brand).await)
        );
    }

    let key = CallerContext {
        org_id: a.org,
        operator_id: None,
    };
    let own = brand_uuid(a.project);
    for brand in [a.project, second, b.project] {
        let brand = brand_uuid(brand);
        assert_eq!(
            kind(with_key_project(own, hosted.can_access_brand(&key, brand)).await),
            kind(with_key_project(own, reference.can_access_brand(&key, brand)).await),
        );
    }
}

/// Unknown roles and capabilities and failed lookups never allow.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn hosted_policy_fails_closed(admin: PgPool) {
    use anseo_api::middleware::hosted_policy::HostedPolicy;
    use anseo_core::access::{caps, AccessPolicy, CallerContext, Decision};
    use anseo_storage::key_scope::with_key_project;

    let a = tenant_fixture(&admin, "aaa").await;
    let owner = member(&admin, "user_owner", "owner", &[&a]).await;
    let viewer = member(&admin, "user_viewer", "viewer", &[&a]).await;
    admin
        .execute("ALTER TYPE org_role ADD VALUE 'auditor'")
        .await
        .unwrap();
    let stranger = member(&admin, "user_auditor", "auditor", &[&a]).await;
    let pool = restricted_pool(&admin).await;
    let hosted = HostedPolicy::new(Arc::new(Storage::from_pool(pool.clone())));
    let ctx = |operator_id| CallerContext {
        org_id: a.org,
        operator_id,
    };
    let brand = brand_uuid(a.project);

    let unknown = ctx(Some(stranger));
    for cap in ALL_CAPABILITIES {
        let d = hosted.authorize(&unknown, cap.slug()).await;
        assert!(matches!(d, Decision::Deny { .. }), "{cap:?}: {d:?}");
    }
    let d = hosted.can_access_brand(&unknown, brand).await;
    assert!(matches!(d, Decision::Deny { .. }), "{d:?}");

    for caller in [ctx(Some(owner)), ctx(None)] {
        for cap in ["unknown", "", "ORG_READ"] {
            let d = hosted.authorize(&caller, cap).await;
            assert!(matches!(d, Decision::Deny { .. }), "{cap:?}: {d:?}");
        }
    }

    // Each lookup failing on its own.
    let revoke = |table: &'static str| {
        let admin = admin.clone();
        async move {
            admin
                .execute(format!("REVOKE SELECT ON {table} FROM {APP_ROLE}").as_str())
                .await
                .unwrap();
        }
    };
    let restore = |table: &'static str| {
        let admin = admin.clone();
        async move {
            admin
                .execute(format!("GRANT SELECT ON {table} TO {APP_ROLE}").as_str())
                .await
                .unwrap();
        }
    };

    revoke("brand_grants").await;
    let d = hosted.can_access_brand(&ctx(Some(viewer)), brand).await;
    assert!(matches!(d, Decision::Unavailable), "{d:?}");
    restore("brand_grants").await;

    revoke("operator_org_roles").await;
    let d = hosted.authorize(&ctx(Some(owner)), caps::ORG_READ).await;
    assert!(matches!(d, Decision::Unavailable), "{d:?}");
    let d = hosted.can_access_brand(&ctx(Some(owner)), brand).await;
    assert!(matches!(d, Decision::Unavailable), "{d:?}");
    restore("operator_org_roles").await;

    revoke("projects").await;
    let d = hosted.can_access_brand(&ctx(Some(owner)), brand).await;
    assert!(matches!(d, Decision::Unavailable), "{d:?}");
    let d = with_key_project(brand, hosted.can_access_brand(&ctx(None), brand)).await;
    assert!(matches!(d, Decision::Unavailable), "{d:?}");
    restore("projects").await;

    let d = hosted.authorize(&ctx(Some(owner)), caps::ORG_READ).await;
    assert!(matches!(d, Decision::Allow { .. }), "{d:?}");

    // Through the router: a stored unknown role is refused, and a failed
    // policy lookup answers 503.
    let (_idp, _pool, state) = app(&admin).await;
    let api = router(state.clone());
    let bearer = token("user_auditor", Some(&a.workos_org), Some("owner"));
    let (status, text) = call(&api, "GET", "/v1/prompts", &bearer, None, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{text}");

    pool.close().await;
    let api = router(state.with_policy(Arc::new(hosted)));
    let bearer = token("user_owner", Some(&a.workos_org), Some("owner"));
    let (status, text) = call(&api, "GET", "/v1/prompts", &bearer, None, None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{text}");
}

fn legacy_state(pool: &PgPool) -> AppState {
    let (events, _) = tokio::sync::broadcast::channel(8);
    AppState::new(
        Arc::new(Storage::from_pool(pool.clone())),
        ProjectId::new(),
        events,
        Arc::new("unused".to_string()),
    )
}

/// Only hosted mode installs the hosted policy, and a deployment's own policy
/// is kept as it is, whichever order the two are set in.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn hosted_policy_is_installed_only_when_hosted_and_keeps_an_overlay(admin: PgPool) {
    use anseo_core::access::{caps, AccessPolicy, CallerContext, Decision};

    let a = tenant_fixture(&admin, "aaa").await;
    let viewer = member(&admin, "user_viewer", "viewer", &[&a]).await;
    let ctx = CallerContext {
        org_id: a.org,
        operator_id: Some(viewer),
    };
    let (_idp, verifier) = verifier().await;

    for state in [
        legacy_state(&admin),
        legacy_state(&admin).with_auth_provider(AuthProvider::Legacy),
    ] {
        let d = state.policy.authorize(&ctx, caps::BILLING_UPDATE).await;
        assert!(matches!(d, Decision::Allow { role: None }), "{d:?}");
    }
    for state in [
        legacy_state(&admin).with_auth_provider(AuthProvider::Workos),
        legacy_state(&admin).with_workos(verifier.clone()),
        legacy_state(&admin)
            .with_auth_provider(AuthProvider::Workos)
            .with_workos(verifier.clone()),
    ] {
        let d = state.policy.authorize(&ctx, caps::BILLING_UPDATE).await;
        assert!(matches!(d, Decision::Deny { .. }), "{d:?}");
        let d = state.policy.authorize(&ctx, caps::ORG_READ).await;
        assert!(
            matches!(&d, Decision::Allow { role: Some(r) } if r == "viewer"),
            "{d:?}"
        );
    }

    let overlay: Arc<dyn AccessPolicy> = Arc::new(AllowAll);
    let mut assigned = legacy_state(&admin);
    assigned.policy = overlay.clone();
    for state in [
        legacy_state(&admin)
            .with_policy(overlay.clone())
            .with_workos(verifier.clone()),
        legacy_state(&admin)
            .with_workos(verifier.clone())
            .with_policy(overlay.clone()),
        legacy_state(&admin)
            .with_policy(overlay.clone())
            .with_auth_provider(AuthProvider::Workos),
        assigned.with_workos(verifier.clone()),
    ] {
        assert!(Arc::ptr_eq(&state.policy, &overlay));
    }
}

/// Records every caller the access policy is asked about.
#[derive(Default)]
struct SeenCallers(std::sync::Mutex<Vec<anseo_core::access::CallerContext>>);

#[async_trait::async_trait]
impl anseo_core::access::AccessPolicy for SeenCallers {
    async fn authorize(
        &self,
        ctx: &anseo_core::access::CallerContext,
        _capability: &str,
    ) -> anseo_core::access::Decision {
        self.0.lock().unwrap().push(*ctx);
        anseo_core::access::Decision::Deny {
            detail: "recorded".into(),
        }
    }
    async fn can_access_brand(
        &self,
        ctx: &anseo_core::access::CallerContext,
        _brand_id: Uuid,
    ) -> anseo_core::access::Decision {
        self.0.lock().unwrap().push(*ctx);
        anseo_core::access::Decision::Deny {
            detail: "recorded".into(),
        }
    }
}

async fn echo_caller(
    axum::Extension(ctx): axum::Extension<anseo_core::access::CallerContext>,
    axum::Extension(anseo_api::middleware::authz::CallerRoleSlug(role)): axum::Extension<
        anseo_api::middleware::authz::CallerRoleSlug,
    >,
) -> axum::Json<Value> {
    axum::Json(json!({"org": ctx.org_id, "operator": ctx.operator_id, "role": role}))
}

/// On every hosted route group, authorization sees the authenticated caller,
/// and a request that fails authentication never reaches authorization.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn every_hosted_route_group_identifies_the_caller_before_authorizing(admin: PgPool) {
    use anseo_api::middleware::workos_auth::require_tenant_auth;

    let a = tenant_fixture(&admin, "aaa").await;
    let owner = member(&admin, "user_owner", "owner", &[&a]).await;
    let key = api_key(&admin, &a).await;
    let bearer = token("user_owner", Some(&a.workos_org), Some("owner"));
    let (_idp, _pool, state) = app(&admin).await;
    let seen = Arc::new(SeenCallers::default());
    let api = router(state.clone().with_policy(seen.clone()));
    let project = brand_uuid(a.project);

    // (method, path, whether a hosted key may reach authorization there)
    let groups = [
        ("GET", "/api/runs".to_string(), true),
        ("GET", "/v1/runs".to_string(), true),
        ("GET", "/v1/prompts".to_string(), true),
        ("POST", "/v1/prompt-runs".to_string(), true),
        ("POST", format!("/v1/schedules/{}/run", Uuid::nil()), true),
        ("GET", "/v1/projects".to_string(), true),
        ("GET", "/v1/suite/prompts".to_string(), true),
        ("GET", "/v1/billing/credits".to_string(), false),
        (
            "GET",
            format!("/v1/projects/{project}/providers/byo-key"),
            true,
        ),
        ("GET", "/v1/analytics/byok".to_string(), true),
        ("GET", "/api/v1/analytics/byok".to_string(), true),
        ("GET", "/v1/analytics/metrics".to_string(), true),
        ("GET", "/api/v1/analytics/metrics".to_string(), true),
        ("GET", "/v1/dashboards".to_string(), true),
        ("GET", "/api/v1/dashboards".to_string(), true),
    ];
    for (method, uri, keys) in &groups {
        let body = (*method != "GET").then(|| json!({}));
        let (status, text) = call(&api, method, uri, "not-a-token", None, body.clone()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri}: {text}");
        let (status, text) =
            call_with_key(&api, method, uri, "not-a-key", None, body.clone()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri}: {text}");
        assert!(seen.0.lock().unwrap().is_empty(), "{uri}");

        let (status, text) = call(&api, method, uri, &bearer, None, body.clone()).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}: {text}");
        let calls: Vec<_> = seen.0.lock().unwrap().drain(..).collect();
        assert_eq!(calls.len(), 1, "{uri}");
        assert_eq!(calls[0].org_id, a.org, "{uri}");
        assert_eq!(calls[0].operator_id, Some(owner), "{uri}");

        let (status, text) = call_with_key(&api, method, uri, &key, None, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}: {text}");
        let calls: Vec<_> = seen.0.lock().unwrap().drain(..).collect();
        assert_eq!(calls.len(), usize::from(*keys), "{uri}");
        for ctx in calls {
            assert_eq!(ctx.org_id, a.org, "{uri}");
            assert_eq!(ctx.operator_id, None, "{uri}");
        }
    }

    // The same middleware hands the identified caller to what runs behind it.
    for (method, uri, keys) in &groups {
        let pattern = if uri.contains("/schedules/") {
            "/v1/schedules/:id/run"
        } else if uri.ends_with("/providers/byo-key") {
            "/v1/projects/:project_id/providers/byo-key"
        } else {
            uri.as_str()
        };
        let probe = Router::new()
            .route(pattern, axum::routing::any(echo_caller))
            .route_layer(axum::middleware::from_fn_with_state(
                state.clone(),
                require_tenant_auth,
            ))
            .with_state(state.clone());
        let (status, text) = call(&probe, method, uri, &bearer, None, None).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {text}");
        assert_eq!(
            json_body(&text),
            json!({"org": a.org, "operator": owner, "role": "owner"}),
            "{uri}"
        );
        if *keys {
            let (status, text) = call_with_key(&probe, method, uri, &key, None, None).await;
            assert_eq!(status, StatusCode::OK, "{uri}: {text}");
            assert_eq!(
                json_body(&text),
                json!({"org": a.org, "operator": null, "role": "operator"}),
                "{uri}"
            );
        }
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn mixed_credentials_are_refused_on_every_tenant_surface(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    member(&admin, "user_a", "owner", &[&a]).await;
    let key = api_key(&admin, &a).await;
    let (_idp, _pool, state) = app(&admin).await;
    let api = router(state);
    let bearer = token("user_a", Some(&a.workos_org), Some("owner"));
    let authorization = format!("Bearer {bearer}");

    for (method, uri) in [
        ("GET", "/healthz"),
        ("GET", "/api/runs"),
        ("GET", "/v1/prompts"),
        ("GET", "/v1/projects"),
        ("GET", "/v1/billing/credits"),
        ("GET", "/v1/dashboards"),
        ("GET", "/api/v1/dashboards"),
        ("GET", "/api/v1/analytics/metrics"),
        ("POST", "/v1/prompt-runs"),
    ] {
        // The deprecated alias is still accepted, so it conflicts too.
        #[allow(deprecated)]
        let legacy = anseo_core::api_key::API_KEY_HEADER_LEGACY;
        for header in [API_KEY_HEADER, legacy] {
            let request = Request::builder()
                .method(method)
                .uri(uri)
                .header("authorization", &authorization)
                .header(header, &key)
                .body(Body::empty())
                .unwrap();
            let response = api.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{method} {uri}");
            let body = axum::body::to_bytes(response.into_body(), 1 << 16)
                .await
                .unwrap();
            let body = String::from_utf8_lossy(&body);
            assert!(body.contains("mixed_credentials"), "{body}");
            assert!(!body.contains(&key) && !body.contains(&bearer), "{body}");
        }
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn mixed_credentials_are_refused_on_every_operator_surface(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    member(&admin, "user_a", "owner", &[&a]).await;
    let (_idp, _pool, state) = app(&admin).await;
    let api = router(state);
    let bearer = token("user_a", Some(&a.workos_org), Some("owner"));
    let authorization = format!("Bearer {bearer}");
    let org_admin = format!("/v1/admin/orgs/{}/dsar", a.org);

    for (method, uri) in [
        ("GET", "/v1/plugins"),
        ("GET", "/v1/analytics/site-overview"),
        ("GET", "/v1/operator/entities"),
        ("POST", org_admin.as_str()),
    ] {
        #[allow(deprecated)]
        let legacy = anseo_core::api_key::API_KEY_HEADER_LEGACY;
        for header in [API_KEY_HEADER, legacy] {
            let request = Request::builder()
                .method(method)
                .uri(uri)
                .header("authorization", &authorization)
                .header(header, OPERATOR_KEY)
                .body(Body::empty())
                .unwrap();
            let response = api.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{method} {uri}");
            let body = axum::body::to_bytes(response.into_body(), 1 << 16)
                .await
                .unwrap();
            let body = String::from_utf8_lossy(&body);
            assert!(body.contains("mixed_credentials"), "{body}");
            assert!(
                !body.contains(OPERATOR_KEY) && !body.contains(&bearer),
                "{body}"
            );
        }
    }

    let (status, body) = operator_call(&api, "GET", "/v1/plugins", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn mixed_credentials_are_refused_however_the_bearer_is_written(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    member(&admin, "user_a", "owner", &[&a]).await;
    let key = api_key(&admin, &a).await;
    let (_idp, _pool, state) = app(&admin).await;
    let api = router(state);
    let bearer = token("user_a", Some(&a.workos_org), Some("owner"));

    for (uri, credential) in [("/v1/prompts", key.as_str()), ("/v1/plugins", OPERATOR_KEY)] {
        for authorization in [
            format!("Bearer\t{bearer}"),
            format!("bearer\t {bearer}"),
            "Bearer".to_string(),
        ] {
            let request = Request::builder()
                .uri(uri)
                .header("authorization", &authorization)
                .header(API_KEY_HEADER, credential)
                .body(Body::empty())
                .unwrap();
            let response = api.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{uri}");
        }
    }

    let request = Request::builder()
        .uri("/v1/projects")
        .header("authorization", format!("Bearer\t{bearer}"))
        .body(Body::empty())
        .unwrap();
    let response = api.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

/// A local plugin registry holding one unsigned plugin, `acme`, so the plugin
/// routes never leave the machine.
fn plugin_registry() -> Router {
    use axum::routing::get;
    use sha2::{Digest, Sha256};

    const WASM: &[u8] = b"\0asm\x01\0\0\0";
    const MANIFEST: &str = "name: acme\nversion: 1.0.0\ndescription: stub\n\
                            capabilities: []\nplugin_type: extractor\n\
                            entry_point: entrypoint.wasm\n";
    let index = format!(
        "[[plugin]]\nid = \"acme\"\nversion = \"1.0.0\"\nsha256 = \"{}\"\n",
        hex::encode(Sha256::digest(WASM))
    );
    Router::new()
        .route("/index.toml", get(move || async move { index }))
        .route(
            "/plugins/acme/1.0.0/manifest.yaml",
            get(|| async { MANIFEST }),
        )
        .route(
            "/plugins/acme/1.0.0/entrypoint.wasm",
            get(|| async { WASM }),
        )
}

/// Site analytics and the plugin surface belong to the platform operator when
/// hosted: no customer role and no hosted API key reaches them.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn platform_state_needs_the_operator_key_when_hosted(admin: PgPool) {
    const ROLES: [&str; 5] = ["owner", "admin", "billing", "operator", "viewer"];
    let a = tenant_fixture(&admin, "aaa").await;
    for role in ROLES {
        member(&admin, &format!("user_{role}"), role, &[&a]).await;
    }
    let key = api_key(&admin, &a).await;
    let (_idp, _pool, state) = app(&admin).await;
    let api = router(state);

    for (method, uri) in [
        ("GET", "/v1/analytics/site-overview"),
        ("GET", "/v1/analytics/funnels"),
        ("GET", "/v1/plugins"),
        ("GET", "/v1/marketplace/plugins"),
        ("POST", "/v1/plugins/install"),
        ("POST", "/v1/plugins/acme/upgrade"),
        ("DELETE", "/v1/plugins/acme"),
    ] {
        let body = (method == "POST").then(|| json!({}));
        let (status, text) = call_with_key(&api, method, uri, &key, None, body.clone()).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}: {text}");
        for role in ROLES {
            let bearer = token(&format!("user_{role}"), Some(&a.workos_org), Some(role));
            let (status, text) = call(&api, method, uri, &bearer, None, body.clone()).await;
            assert_eq!(
                status,
                StatusCode::UNAUTHORIZED,
                "{role} {method} {uri}: {text}"
            );
        }
        let expected = match uri {
            "/v1/plugins/install" => StatusCode::UNPROCESSABLE_ENTITY,
            "/v1/plugins/acme" => StatusCode::NOT_FOUND,
            _ => StatusCode::OK,
        };
        let (status, text) = operator_call(&api, method, uri, body).await;
        assert_eq!(status, expected, "{method} {uri}: {text}");
        // Prove the stub registry answered, not an empty fallback.
        match uri {
            "/v1/marketplace/plugins" => assert!(text.contains("acme"), "{text}"),
            "/v1/plugins/acme/upgrade" => {
                assert_eq!(json_body(&text)["signature_status"], "unsigned", "{text}")
            }
            _ => {}
        }
    }

    // The rest of that surface is not platform state: the project registry is
    // for customers, and the static suite catalog is open to every
    // authenticated hosted caller.
    let owner = token("user_owner", Some(&a.workos_org), Some("owner"));
    let (status, text) = call(&api, "GET", "/v1/projects", &owner, None, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, text) = call_with_key(&api, "GET", "/v1/projects", &key, None, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let suite = "/v1/suite/prompts";
    let (status, text) = call_with_key(&api, "GET", suite, &key, None, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    for role in ROLES {
        let bearer = token(&format!("user_{role}"), Some(&a.workos_org), Some(role));
        let (status, text) = call(&api, "GET", suite, &bearer, None, None).await;
        assert_eq!(status, StatusCode::OK, "{role}: {text}");
    }
    let (status, text) = anonymous(&api, suite).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{text}");
}

/// Hosted tenants see which providers are configured and nothing about the
/// deployment itself.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn hosted_setup_status_withholds_deployment_details(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    member(&admin, "user_a", "viewer", &[&a]).await;
    let key = api_key(&admin, &a).await;
    let (_idp, _pool, state) = app(&admin).await;
    let api = router(state);
    let viewer = token("user_a", Some(&a.workos_org), Some("viewer"));
    let uri = "/v1/setup/status";

    for (status, text) in [
        call(&api, "GET", uri, &viewer, None, None).await,
        call_with_key(&api, "GET", uri, &key, None, None).await,
    ] {
        assert_eq!(status, StatusCode::OK, "{text}");
        let body = json_body(&text);
        assert!(!body["api_keys"].as_array().unwrap().is_empty(), "{text}");
        assert!(body["postgres"]["schema_version"].is_null(), "{text}");
        assert!(body["clickhouse"]["url"].is_null(), "{text}");
        assert!(body["worker"]["queue_depth"].is_null(), "{text}");
        assert_eq!(body["webhook_target"]["configured"], false, "{text}");
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn signed_in_users_reach_billing_byok_and_legacy_reads(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    let b = tenant_fixture(&admin, "bbb").await;
    for role in ["owner", "admin", "billing", "operator", "viewer"] {
        member(&admin, &format!("user_{role}"), role, &[&a]).await;
    }
    let (_idp, _pool, state) = app(&admin).await;
    let api = router(state);
    let tok = |role: &str| token(&format!("user_{role}"), Some(&a.workos_org), Some(role));

    let credits = "/v1/billing/credits";
    for role in ["owner", "admin", "billing"] {
        let (status, body) = call(&api, "GET", credits, &tok(role), None, None).await;
        assert_eq!(status, StatusCode::OK, "{role}: {body}");
    }
    for role in ["operator", "viewer"] {
        let (status, body) = call(&api, "GET", credits, &tok(role), None, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{role}: {body}");
    }

    // Past authentication: this organization has no plan. It may list its keys,
    // and the plan gate answers a write for the caller's own project.
    let own = format!("/v1/projects/{}/providers/byo-key", brand_uuid(a.project));
    let (status, body) = call(&api, "GET", &own, &tok("owner"), None, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        json_body(&body),
        json!({"keys": [], "usable_on_plan": false})
    );
    let set = Some(json!({"provider": "openai", "api_key": "sk-test-key-abcdefgh"}));
    let (status, body) = call(&api, "POST", &own, &tok("owner"), None, set).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(
        json_body(&body)["error"],
        "byok_requires_agency_or_enterprise"
    );
    let other = format!("/v1/projects/{}/providers/byo-key", brand_uuid(b.project));
    let (status, body) = call(&api, "GET", &other, &tok("owner"), None, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    // The legacy mount resolves the caller's project, never the boot project.
    let owner = tok("owner");
    let (status, body) = call(&api, "GET", "/api/runs", &owner, None, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = call(&api, "GET", "/api/runs", &owner, Some(&b.brand), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

/// Hosted LLM calls outside the orchestrator are charged, and refused before
/// the provider without a balance or a gate.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn suggestions_are_charged_before_the_provider_is_called(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    member(&admin, "user_a", "owner", &[&a]).await;
    let key = api_key(&admin, &a).await;
    let (_idp, _pool, state) = app(&admin).await;
    // One answer per charged call, in order: a refused call that reached the
    // provider would leave the last one without.
    let answer = r#"[{"name":"best-crm","text":"Best CRM?","category":"c"}]"#;
    let mock = MockProvider::new(ProviderName::Openai)
        .queue_response(answer)
        .queue_response(answer)
        .queue_response(answer)
        .queue_response(answer);
    let mut registry = ProviderRegistry::new();
    registry.insert(ProviderName::Openai, Arc::new(mock) as Arc<dyn Provider>);
    let state = state.with_provider_registry(Some(Arc::new(registry)));
    let gate = BillingCreditGate::new(state.storage.clone());
    let ungated = router(state.clone());
    let api = router(state.with_credit_gate(Some(Arc::new(gate))));
    let bearer = token("user_a", Some(&a.workos_org), Some("owner"));
    let body = || Some(json!({"provider": "openai"}));
    let uri = "/v1/prompts/suggest";

    let (status, text) = call(&ungated, "POST", uri, &bearer, None, body()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{text}");
    for uri in [uri, "/v1/setup/brand/suggest-competitors"] {
        let (status, text) = call(&api, "POST", uri, &bearer, None, body()).await;
        assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{uri}: {text}");
        let (status, text) = call_with_key(&api, "POST", uri, &key, None, body()).await;
        assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{uri}: {text}");
    }
    assert_eq!(debits(&admin, a.org).await, 0);

    seed_credits(&admin, a.org, 400).await;
    let mut charged = 0;
    for uri in [uri, "/v1/setup/brand/suggest-competitors"] {
        for with_key in [false, true] {
            let (status, text) = if with_key {
                call_with_key(&api, "POST", uri, &key, None, body()).await
            } else {
                call(&api, "POST", uri, &bearer, None, body()).await
            };
            assert_eq!(status, StatusCode::OK, "{uri} key={with_key}: {text}");
            assert!(text.contains("best-crm"), "{text}");
            let total = debits(&admin, a.org).await;
            assert!(total > charged, "{uri} key={with_key} was not charged");
            charged = total;
        }
    }
}

/// A direct run by a signed-in user or a hosted key is debited.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn direct_runs_are_charged(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    member(&admin, "user_a", "owner", &[&a]).await;
    let key = api_key(&admin, &a).await;
    let (_idp, _pool, state) = app(&admin).await;
    let config = anseo_core::Config::from_yaml_str(
        "schema_version: \"0.1\"\nbrand:\n  name: brand-aaa\n\
         prompts:\n  - name: prompt-aaa\n    text: q\nproviders:\n  - name: openai\n",
    )
    .unwrap();
    let mock = MockProvider::new(ProviderName::Openai)
        .accept_model("gpt-6-luna")
        .queue_response("brand-aaa is a good choice")
        .queue_response("brand-aaa is a good choice");
    let mut registry = ProviderRegistry::new();
    registry.insert(ProviderName::Openai, Arc::new(mock) as Arc<dyn Provider>);
    seed_credits(&admin, a.org, 400).await;
    let gate = BillingCreditGate::new(state.storage.clone());
    let api = router(
        state
            .with_config(Some(Arc::new(config)))
            .with_provider_registry(Some(Arc::new(registry)))
            .with_credit_gate(Some(Arc::new(gate))),
    );
    let bearer = token("user_a", Some(&a.workos_org), Some("owner"));
    let run = || Some(json!({"prompt_name": "prompt-aaa", "provider": "openai"}));
    let uri = "/v1/prompt-runs";

    let (status, text) = call(&api, "POST", uri, &bearer, None, run()).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{text}");
    assert!(text.contains("\"status\":\"ok\""), "{text}");
    let after_user = debits(&admin, a.org).await;
    assert!(after_user > 0, "the user's run was not charged");

    let (status, text) = call_with_key(&api, "POST", uri, &key, None, run()).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{text}");
    assert!(text.contains("\"status\":\"ok\""), "{text}");
    assert!(
        debits(&admin, a.org).await > after_user,
        "the key's run was not charged"
    );
}

/// A provider that remembers every prompt text it was sent.
struct RecordingProvider {
    inner: MockProvider,
    seen: Arc<std::sync::Mutex<Vec<String>>>,
}

#[async_trait::async_trait]
impl Provider for RecordingProvider {
    fn name(&self) -> ProviderName {
        self.inner.name()
    }

    fn validate_model(&self, model: &str) -> Result<String, anseo_providers::ProviderError> {
        self.inner.validate_model(model)
    }

    async fn run(
        &self,
        request: anseo_providers::ProviderRequest,
    ) -> Result<anseo_providers::ProviderResponse, anseo_providers::ProviderError> {
        self.seen.lock().unwrap().push(request.prompt_text.clone());
        self.inner.run(request).await
    }
}

/// Hosted runs, ingestion and prompt matching use the selected project's own
/// brand and prompts, never those of the boot `anseo.yaml`.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn hosted_work_uses_the_projects_own_brand_and_prompts(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    member(&admin, "user_a", "owner", &[&a]).await;
    let own_text = "which vector database suits a small team";
    sqlx::query("UPDATE prompts SET text = $1 WHERE project_id = $2")
        .bind(own_text)
        .bind(a.project)
        .execute(&admin)
        .await
        .unwrap();
    sqlx::query("UPDATE projects SET competitors = $1 WHERE id = $2")
        .bind(json!([{"name": "rivalco", "variants": []}]))
        .bind(a.project)
        .execute(&admin)
        .await
        .unwrap();
    let schedule = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO schedules (id, project_id, name, cron, prompts, providers, org_id) \
         VALUES ($1, $2, 'nightly', 'daily', $3, $4, $5)",
    )
    .bind(schedule)
    .bind(a.project)
    .bind(json!(["prompt-aaa"]))
    .bind(json!(["openai"]))
    .bind(a.org)
    .execute(&admin)
    .await
    .unwrap();

    let (_idp, _pool, state) = app(&admin).await;
    let boot = anseo_core::Config::from_yaml_str(
        "schema_version: \"0.1\"\nbrand:\n  name: bootbrand\n\
         competitors:\n  - name: bootrival\n\
         prompts:\n  - name: prompt-aaa\n    text: the boot prompt text\n\
         \x20 - name: boot-only\n    text: which vector database suits a small team\n\
         providers:\n  - name: anthropic\n",
    )
    .unwrap();
    let answer = "brand-aaa, rivalco, bootbrand and bootrival are all options";
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let provider = RecordingProvider {
        inner: MockProvider::new(ProviderName::Openai)
            .accept_model("gpt-4o-mini")
            .accept_model("gpt-4o")
            .accept_model("gpt-6-luna")
            .queue_response(answer)
            .queue_response(answer),
        seen: Arc::clone(&seen),
    };
    let mut registry = ProviderRegistry::new();
    registry.insert(
        ProviderName::Openai,
        Arc::new(provider) as Arc<dyn Provider>,
    );
    seed_credits(&admin, a.org, 400).await;
    let gate = BillingCreditGate::new(state.storage.clone());
    let api = router(
        state
            .with_config(Some(Arc::new(boot)))
            .with_provider_registry(Some(Arc::new(registry)))
            .with_credit_gate(Some(Arc::new(gate))),
    );
    let bearer = token("user_a", Some(&a.workos_org), Some("owner"));
    let mentions = || async {
        let mut entities: Vec<String> = sqlx::query_scalar("SELECT entity FROM mentions")
            .fetch_all(&admin)
            .await
            .unwrap();
        entities.sort();
        sqlx::query("DELETE FROM mentions")
            .execute(&admin)
            .await
            .unwrap();
        entities
    };
    let expected = vec!["brand-aaa".to_string(), "rivalco".to_string()];
    mentions().await;

    // The boot config does not list openai either.
    let run = Some(json!({"prompt_name": "prompt-aaa", "provider": "openai"}));
    let (status, text) = call(&api, "POST", "/v1/prompt-runs", &bearer, None, run).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{text}");
    assert!(text.contains("\"status\":\"ok\""), "{text}");
    assert_eq!(*seen.lock().unwrap(), vec![own_text.to_string()]);
    assert_eq!(mentions().await, expected);

    let uri = format!("/v1/schedules/{schedule}/run");
    let (status, text) = call(&api, "POST", &uri, &bearer, None, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(seen.lock().unwrap().len(), 2, "{text}");
    assert_eq!(mentions().await, expected);

    let ingest = Some(json!({
        "prompt_slug": "prompt-aaa",
        "provider": "openai",
        "model": "gpt-6-luna",
        "response_text": answer,
    }));
    let key = api_key(&admin, &a).await;
    let (status, text) = call_with_key(&api, "POST", "/v1/ingest/run", &key, None, ingest).await;
    assert!(status.is_success(), "{status}: {text}");
    assert_eq!(mentions().await, expected);

    let uri =
        "/v1/prompts/similarity-index?text=which%20vector%20database%20suits%20a%20small%20team";
    let (status, text) = call(&api, "GET", uri, &bearer, None, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let matches = json_body(&text)["matches"].clone();
    assert_eq!(matches.as_array().unwrap().len(), 1, "{text}");
    assert_eq!(matches[0]["name"], "prompt-aaa", "{text}");
    assert_eq!(matches[0]["prompt"], own_text, "{text}");

    let uri = "/v1/recommendations/generate";
    let (status, text) = call(&api, "POST", uri, &bearer, None, None).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{text}");
}

/// A manual schedule trigger by a signed-in user is paused without a balance
/// and debited from the user's organization with one.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn signed_in_schedule_triggers_are_charged(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    member(&admin, "user_a", "operator", &[&a]).await;
    let mut schedules = Vec::new();
    for name in ["unfunded", "funded"] {
        let schedule = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO schedules (id, project_id, name, cron, prompts, providers, org_id) \
             VALUES ($1, $2, $3, 'daily', $4, $5, $6)",
        )
        .bind(schedule)
        .bind(a.project)
        .bind(name)
        .bind(json!(["prompt-aaa"]))
        .bind(json!(["openai"]))
        .bind(a.org)
        .execute(&admin)
        .await
        .unwrap();
        schedules.push(format!("/v1/schedules/{schedule}/run"));
    }
    let (_idp, _pool, state) = app(&admin).await;
    let config = anseo_core::Config::from_yaml_str(
        "schema_version: \"0.1\"\nbrand:\n  name: brand-aaa\n\
         prompts:\n  - name: prompt-aaa\n    text: q\nproviders:\n  - name: openai\n",
    )
    .unwrap();
    // One answer only: an unfunded trigger that reached the provider would use it.
    let mock = MockProvider::new(ProviderName::Openai)
        .accept_model("gpt-4o-mini")
        .accept_model("gpt-4o")
        .accept_model("gpt-6-luna")
        .queue_response("brand-aaa is a good choice");
    let mut registry = ProviderRegistry::new();
    registry.insert(ProviderName::Openai, Arc::new(mock) as Arc<dyn Provider>);
    let gate = BillingCreditGate::new(state.storage.clone());
    let api = router(
        state
            .with_config(Some(Arc::new(config)))
            .with_provider_registry(Some(Arc::new(registry)))
            .with_credit_gate(Some(Arc::new(gate))),
    );
    let bearer = token("user_a", Some(&a.workos_org), Some("operator"));

    let (status, text) = call(&api, "POST", &schedules[0], &bearer, None, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(json_body(&text)["paused_count"], 1, "{text}");
    assert_eq!(debits(&admin, a.org).await, 0);

    seed_credits(&admin, a.org, 400).await;
    let (status, text) = call(&api, "POST", &schedules[1], &bearer, None, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let body = json_body(&text);
    assert_eq!(body["prompt_run_count"], 1, "{text}");
    assert_eq!(body["failed_run_count"], 0, "{text}");
    assert!(
        debits(&admin, a.org).await > 0,
        "the trigger was not charged"
    );
}

/// Every first-party default model, which the suggestion routes use, is one the
/// managed credit classifier charges rather than rejects.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn default_models_are_accepted_by_the_credit_gate(admin: PgPool) {
    use anseo_providers::{PreFlightDecision, PreFlightHook};

    let a = tenant_fixture(&admin, "aaa").await;
    seed_credits(&admin, a.org, 4000).await;
    let gate = BillingCreditGate::new(Arc::new(Storage::from_pool(admin.clone())));
    for name in [
        "openai",
        "anthropic",
        "gemini",
        "perplexity",
        "grok",
        "mistral",
        "openrouter",
    ] {
        let model = ProviderName::parse(name).unwrap().default_model();
        let decision = gate
            .pre_flight(
                a.org,
                brand_uuid(a.project),
                &format!("default:{name}"),
                name,
                model,
                false,
                &Value::Null,
            )
            .await
            .unwrap();
        assert!(
            matches!(decision, PreFlightDecision::Proceed(_)),
            "{name} {model}"
        );
    }
}

/// A direct run by a user or a hosted key is paused, with no debit, when the
/// organization has no balance.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn direct_runs_pause_without_a_balance(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    member(&admin, "user_a", "owner", &[&a]).await;
    let key = api_key(&admin, &a).await;
    let (_idp, _pool, state) = app(&admin).await;
    let config = anseo_core::Config::from_yaml_str(
        "schema_version: \"0.1\"\nbrand:\n  name: brand-aaa\n\
         prompts:\n  - name: prompt-aaa\n    text: q\nproviders:\n  - name: openai\n",
    )
    .unwrap();
    let mut registry = ProviderRegistry::new();
    registry.insert(
        ProviderName::Openai,
        Arc::new(MockProvider::new(ProviderName::Openai).accept_model("gpt-6-luna"))
            as Arc<dyn Provider>,
    );
    let gate = BillingCreditGate::new(state.storage.clone());
    let api = router(
        state
            .with_config(Some(Arc::new(config)))
            .with_provider_registry(Some(Arc::new(registry)))
            .with_credit_gate(Some(Arc::new(gate))),
    );
    let bearer = token("user_a", Some(&a.workos_org), Some("owner"));
    let run = || Some(json!({"prompt_name": "prompt-aaa", "provider": "openai"}));
    let uri = "/v1/prompt-runs";

    let (status, text) = call(&api, "POST", uri, &bearer, None, run()).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{text}");
    assert!(text.contains("paused_insufficient_credits"), "{text}");
    let (status, text) = call_with_key(&api, "POST", uri, &key, None, run()).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{text}");
    assert!(text.contains("paused_insufficient_credits"), "{text}");
    assert_eq!(debits(&admin, a.org).await, 0);
}

/// A Stripe stand-in answering price lookups and session creation.
async fn stripe() -> MockServer {
    let server = MockServer::start().await;
    let price = |amount: i64, recurring: Value| json!({"active": true, "currency": "usd", "unit_amount": amount, "recurring": recurring});
    for (route, body) in [
        (
            "/v1/prices/price_pro",
            price(14900, json!({"interval": "month"})),
        ),
        (
            "/v1/prices/price_boost",
            json!({"active": true, "currency": "usd"}),
        ),
    ] {
        Mock::given(method("GET"))
            .and(wiremock::matchers::path(route))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&server)
            .await;
    }
    for route in ["/v1/checkout/sessions", "/v1/billing_portal/sessions"] {
        Mock::given(method("POST"))
            .and(wiremock::matchers::path(route))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"url": "https://stripe.example.test/session"})),
            )
            .mount(&server)
            .await;
    }
    server
}

fn billing_client(stripe: &MockServer) -> Arc<anseo_billing::BillingClient> {
    let back = "https://app.example.test/billing".to_string();
    Arc::new(anseo_billing::BillingClient::new(
        anseo_billing::BillingConfig {
            stripe_secret_key: "sk_test_70_3".to_string(),
            stripe_webhook_secret: "whsec_70_3".to_string(),
            price_starter_monthly: None,
            price_starter_yearly: None,
            price_pro_monthly: Some("price_pro".to_string()),
            price_pro_yearly: None,
            price_agency_monthly: None,
            price_agency_yearly: None,
            price_pack_boost_750: Some("price_boost".to_string()),
            price_pack_growth_2400: None,
            price_pack_agency_6800: None,
            redirect_allowed_origins: vec!["https://app.example.test".to_string()],
            default_success_url: Some(back.clone()),
            default_cancel_url: Some(back.clone()),
            portal_return_url: Some(back),
            annual_checkout_enabled: false,
            stripe_base_url: stripe.uri(),
        },
    ))
}

/// Owner and billing change billing; every other role is refused.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn signed_in_users_open_stripe_sessions_by_role(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    for role in ["owner", "admin", "billing", "operator", "viewer"] {
        member(&admin, &format!("user_{role}"), role, &[&a]).await;
    }
    sqlx::query(
        "INSERT INTO org_entitlements (org_id, plan, seat_count, stripe_customer_id) \
         VALUES ($1, 'free', 1, 'cus_70_3')",
    )
    .bind(a.org)
    .execute(&admin)
    .await
    .unwrap();
    let stripe = stripe().await;
    let (_idp, _pool, state) = app(&admin).await;
    let api = router(state.with_billing_client(Some(billing_client(&stripe))));

    let routes = [
        (
            "/v1/billing/checkout",
            json!({
                "plan": "pro",
                "interval": "month",
                "success_url": "https://app.example.test/ok",
                "cancel_url": "https://app.example.test/no"
            }),
        ),
        (
            "/v1/billing/credit-packs/checkout",
            json!({"pack_sku": "boost_750"}),
        ),
        ("/v1/billing/portal", json!({})),
    ];
    for (uri, body) in routes {
        for role in ["owner", "admin", "billing", "operator", "viewer"] {
            let t = token(&format!("user_{role}"), Some(&a.workos_org), Some(role));
            let (status, text) = call(&api, "POST", uri, &t, None, Some(body.clone())).await;
            let expected = if matches!(role, "owner" | "billing") {
                StatusCode::OK
            } else {
                StatusCode::FORBIDDEN
            };
            assert_eq!(status, expected, "{role} {uri}: {text}");
        }
    }
}

/// Provider keys are created, listed and deleted by a signed-in owner, for
/// their own organization's projects only.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn signed_in_owner_manages_provider_keys(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    let b = tenant_fixture(&admin, "bbb").await;
    member(&admin, "user_a", "owner", &[&a]).await;
    member(&admin, "user_v", "viewer", &[&a]).await;
    // Hosted projects carry `organization_id`, as `create_project` writes them.
    for t in [&a, &b] {
        sqlx::query("UPDATE projects SET organization_id = org_id WHERE id = $1")
            .bind(t.project)
            .execute(&admin)
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO org_entitlements (org_id, plan, seat_count) VALUES ($1, 'agency', 1)")
        .bind(a.org)
        .execute(&admin)
        .await
        .unwrap();
    let (_idp, pool, state) = app(&admin).await;
    let api = router(state);
    let owner = token("user_a", Some(&a.workos_org), Some("owner"));
    let viewer = token("user_v", Some(&a.workos_org), Some("viewer"));
    let base = |p: ProjectId| format!("/v1/projects/{}/providers/byo-key", brand_uuid(p));
    let own = base(a.project);
    let new_key = || Some(json!({"provider": "openai", "api_key": "sk-test-key-abcdefgh"}));

    let (status, text) = call(&api, "POST", &own, &viewer, None, new_key()).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{text}");
    let (status, text) = call(&api, "POST", &own, &owner, None, new_key()).await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    let (status, text) = call(&api, "GET", &own, &owner, None, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("openai"), "{text}");
    assert!(!text.contains("sk-test-key-abcdefgh"), "{text}");

    let other = base(b.project);
    let delete = |uri: &str| format!("{uri}?provider=openai");
    for (method, uri, body) in [
        ("POST", other.clone(), new_key()),
        ("GET", other.clone(), None),
        ("DELETE", delete(&other), None),
    ] {
        let (status, text) = call(&api, method, &uri, &owner, None, body).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}: {text}");
    }

    let (status, text) = call(&api, "DELETE", &delete(&own), &owner, None, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{text}");
    assert_eq!(residual_app_org(&pool).await, "");
}

const ROLES: [&str; 5] = ["owner", "admin", "billing", "operator", "viewer"];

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

/// Store an encrypted key whose last four characters are `wxyz`.
async fn store_provider_key(admin: &PgPool, org: Uuid, project: Option<Uuid>, provider: &str) {
    let id = Uuid::new_v4();
    let (ciphertext, nonce) = anseo_core::vault_cipher::encrypt_key(
        &[0x42; 32],
        id,
        org,
        project,
        provider,
        b"sk-stored-NEVER-SHOWN-wxyz",
    )
    .unwrap();
    sqlx::query(
        "INSERT INTO org_provider_keys \
         (id, org_id, project_id, provider, ciphertext, nonce, key_hint) \
         VALUES ($1, $2, $3, $4, $5, $6, 'wxyz')",
    )
    .bind(id)
    .bind(org)
    .bind(project)
    .bind(provider)
    .bind(ciphertext)
    .bind(&nonce as &[u8])
    .execute(admin)
    .await
    .unwrap();
}

async fn store_analytics_config(admin: &PgPool, org: Uuid) {
    store_provider_key(admin, org, None, "analytics_llm").await;
    sqlx::query(
        "INSERT INTO analytics_llm_configs (org_id, base_url, model) \
         VALUES ($1, 'https://llm.example.test/v1', 'model-a')",
    )
    .bind(org)
    .execute(admin)
    .await
    .unwrap();
}

/// Everything stored for the organization's keys, as text.
async fn stored_keys(admin: &PgPool, org: Uuid) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT k::text FROM org_provider_keys k WHERE org_id = $1 \
         UNION ALL SELECT c::text FROM analytics_llm_configs c WHERE org_id = $1 ORDER BY 1",
    )
    .bind(org)
    .fetch_all(admin)
    .await
    .unwrap()
}

/// Story 66.7, PM decision 8 (a): every role that may list provider keys reads
/// the analytics key metadata an Owner reads, and nothing more.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn analytics_key_metadata_is_read_by_every_role_that_lists_keys(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    for role in ROLES {
        // The configuration is the organization's: no brand grant is needed.
        member_without_grant(&admin, &format!("user_{role}"), role, &a).await;
    }
    let key = api_key(&admin, &a).await;
    set_plan(&admin, a.org, "agency").await;
    let (_idp, pool, state) = app(&admin).await;
    let api = router(state);
    let tok = |role: &str| token(&format!("user_{role}"), Some(&a.workos_org), Some(role));

    for mount in ["/v1", "/api/v1"] {
        let uri = format!("{mount}/analytics/byok");
        for stored in [false, true] {
            if stored {
                store_analytics_config(&admin, a.org).await;
            }
            let (status, text) = call(&api, "GET", &uri, &tok("owner"), None, None).await;
            assert_eq!(status, StatusCode::OK, "{text}");
            let seen = json_body(&text);
            if stored {
                // All an Owner is shown of the key is its last four characters.
                assert!(seen["updated_at"].is_string(), "{text}");
                assert_eq!(
                    seen,
                    json!({
                        "configured": true,
                        "base_url": "https://llm.example.test/v1",
                        "model": "model-a",
                        "key_hint": "wxyz",
                        "use_managed_default": false,
                        "updated_at": seen["updated_at"],
                    })
                );
            } else {
                assert_eq!(seen, json!({"configured": false}));
            }
            for role in ["viewer", "operator", "admin"] {
                let (status, answer) = call(&api, "GET", &uri, &tok(role), None, None).await;
                assert_eq!(status, StatusCode::OK, "{role} {uri}: {answer}");
                assert_eq!(answer, text, "{role} {uri}");
            }
            let (status, answer) = call(&api, "GET", &uri, &tok("billing"), None, None).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
            assert_eq!(json_body(&answer)["error"], "auth_forbidden", "{answer}");
            // A project's API key does not read the organization's configuration.
            let (status, answer) = call_with_key(&api, "GET", &uri, &key, None, None).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
            assert_eq!(json_body(&answer)["error"], "auth_forbidden", "{answer}");
        }
        sqlx::query("DELETE FROM analytics_llm_configs")
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query("DELETE FROM org_provider_keys")
            .execute(&admin)
            .await
            .unwrap();
    }

    // The plan still decides after the role.
    store_analytics_config(&admin, a.org).await;
    for plan in ["free", "starter", "pro"] {
        set_plan(&admin, a.org, plan).await;
        for role in ROLES {
            let uri = "/v1/analytics/byok";
            let (status, text) = call(&api, "GET", uri, &tok(role), None, None).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{plan} {role}: {text}");
            let code = if role == "billing" {
                "auth_forbidden"
            } else {
                "byok_requires_agency_or_enterprise"
            };
            assert_eq!(json_body(&text)["error"], code, "{plan} {role}: {text}");
        }
    }
    assert_eq!(residual_app_org(&pool).await, "");
}

/// Story 66.7, PM decision 8 (a): reading the metadata gives no role a write.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn analytics_key_writes_stay_with_owners_and_admins(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    for role in ROLES {
        member(&admin, &format!("user_{role}"), role, &[&a]).await;
    }
    set_plan(&admin, a.org, "agency").await;
    let (_idp, _pool, state) = app(&admin).await;
    let api = router(state);
    let tok = |role: &str| token(&format!("user_{role}"), Some(&a.workos_org), Some(role));
    // Refused for its empty model, after the role and the plan were accepted.
    let set = json!({"base_url": "https://llm.example.test/v1", "api_key": "sk-new-abcdefgh", "model": ""});

    for mount in ["/v1", "/api/v1"] {
        let uri = format!("{mount}/analytics/byok");
        let default = format!("{uri}/use-managed-default");
        let writes = [
            ("POST", &uri, Some(set.clone())),
            ("POST", &default, None),
            ("DELETE", &uri, None),
        ];
        store_analytics_config(&admin, a.org).await;
        let before = stored_keys(&admin, a.org).await;
        for role in ["billing", "operator", "viewer"] {
            for (method, uri, body) in &writes {
                let (status, text) = call(&api, method, uri, &tok(role), None, body.clone()).await;
                assert_eq!(
                    status,
                    StatusCode::FORBIDDEN,
                    "{role} {method} {uri}: {text}"
                );
                assert_eq!(
                    json_body(&text)["error"],
                    "auth_forbidden",
                    "{role} {method} {uri}: {text}"
                );
            }
        }
        assert_eq!(stored_keys(&admin, a.org).await, before);

        for role in ["owner", "admin"] {
            let (status, text) =
                call(&api, "POST", &uri, &tok(role), None, Some(set.clone())).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{role}: {text}");
            assert_eq!(json_body(&text)["error"], "validation_failed", "{role}");
            let (status, text) = call(&api, "POST", &default, &tok(role), None, None).await;
            assert_eq!(status, StatusCode::OK, "{role}: {text}");
            assert_eq!(json_body(&text), json!({"use_managed_default": true}));
            let (status, text) = call(&api, "DELETE", &uri, &tok(role), None, None).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "{role}: {text}");
            assert!(stored_keys(&admin, a.org).await.is_empty(), "{role}");
            if role == "owner" {
                store_analytics_config(&admin, a.org).await;
            }
        }
    }
}

/// Story 66.7, PM decision 8 (d): after a downgrade the same roles list and
/// remove the stored provider keys as before it, and none can set or rotate.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn a_downgraded_organization_lists_and_removes_its_provider_keys(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    sqlx::query("UPDATE projects SET organization_id = org_id WHERE id = $1")
        .bind(a.project)
        .execute(&admin)
        .await
        .unwrap();
    for role in ROLES {
        member(&admin, &format!("user_{role}"), role, &[&a]).await;
    }
    let (_idp, pool, state) = app(&admin).await;
    let api = router(state);
    let tok = |role: &str| token(&format!("user_{role}"), Some(&a.workos_org), Some(role));
    let project = brand_uuid(a.project);
    let uri = format!("/v1/projects/{project}/providers/byo-key");
    let remove_own = format!("{uri}?provider=openai");
    let remove_shared = format!("{uri}?provider=mistral&scope=organization");

    for plan in ["agency", "free", "starter", "pro"] {
        set_plan(&admin, a.org, plan).await;
        let lower = plan != "agency";
        for role in ROLES {
            sqlx::query("DELETE FROM org_provider_keys")
                .execute(&admin)
                .await
                .unwrap();
            store_provider_key(&admin, a.org, Some(project), "openai").await;
            store_provider_key(&admin, a.org, None, "mistral").await;
            let before = stored_keys(&admin, a.org).await;
            let as_role = tok(role);
            let who = format!("{plan} {role}");
            let (lists, removes, removes_shared) = match role {
                "owner" | "admin" => (true, true, true),
                "operator" => (true, true, false),
                "viewer" => (true, false, false),
                _ => (false, false, false),
            };

            let listed = |text: &str| -> Vec<String> {
                let body = json_body(text);
                assert_eq!(
                    body.get("usable_on_plan"),
                    lower.then_some(&json!(false)),
                    "{who}: {text}"
                );
                let mut providers: Vec<String> = body["keys"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|k| k["provider"].as_str().unwrap().to_string())
                    .collect();
                providers.sort();
                providers
            };
            let (status, text) = call(&api, "GET", &uri, &as_role, None, None).await;
            assert!(!text.contains("NEVER-SHOWN"), "{who}: {text}");
            if lists {
                assert_eq!(status, StatusCode::OK, "{who}: {text}");
                assert_eq!(listed(&text), ["mistral", "openai"], "{who}");
            } else {
                assert_eq!(status, StatusCode::FORBIDDEN, "{who}: {text}");
                assert_eq!(json_body(&text)["error"], "auth_forbidden", "{who}");
            }

            if lower {
                for provider in ["openai", "anthropic"] {
                    let set = json!({"provider": provider, "api_key": "sk-new-key-abcdefgh"});
                    let (status, text) = call(&api, "POST", &uri, &as_role, None, Some(set)).await;
                    assert_eq!(status, StatusCode::FORBIDDEN, "{who}: {text}");
                    let code = if removes {
                        "byok_requires_agency_or_enterprise"
                    } else {
                        "auth_forbidden"
                    };
                    assert_eq!(json_body(&text)["error"], code, "{who}: {text}");
                }
                assert_eq!(stored_keys(&admin, a.org).await, before, "{who}");
            }

            for (target, allowed) in [(&remove_shared, removes_shared), (&remove_own, removes)] {
                let (status, text) = call(&api, "DELETE", target, &as_role, None, None).await;
                if allowed {
                    assert_eq!(status, StatusCode::NO_CONTENT, "{who} {target}: {text}");
                } else {
                    assert_eq!(status, StatusCode::FORBIDDEN, "{who} {target}: {text}");
                    assert_eq!(json_body(&text)["error"], "auth_forbidden", "{who}");
                }
            }
            if lists {
                let (_, text) = call(&api, "GET", &uri, &as_role, None, None).await;
                let left: &[&str] = match (removes_shared, removes) {
                    (true, _) => &[],
                    (false, true) => &["mistral"],
                    _ => &["mistral", "openai"],
                };
                assert_eq!(listed(&text), left, "{who}");
            } else {
                assert_eq!(stored_keys(&admin, a.org).await, before, "{who}");
            }
        }
    }
    assert_eq!(residual_app_org(&pool).await, "");
}

/// A dashboard's billing widget is withheld from roles without `billing:read`.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn billing_widgets_are_withheld_by_role(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    for role in ["owner", "operator", "viewer"] {
        member(&admin, &format!("user_{role}"), role, &[&a]).await;
    }
    let (_idp, _pool, state) = app(&admin).await;
    let api = router(state);
    let tok = |role: &str| token(&format!("user_{role}"), Some(&a.workos_org), Some(role));
    let owner = tok("owner");
    let brand = Some(a.brand.as_str());

    let body = Some(json!({"name": "credits"}));
    let (status, text) = call(&api, "POST", "/v1/dashboards", &owner, brand, body).await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    let created: Value = serde_json::from_str(&text).unwrap();
    let id = created["id"].as_str().unwrap();
    let widget = Some(json!({
        "recipe_id": "credit_burn_and_margin_forecast",
        "widget_type": "kpi"
    }));
    let uri = format!("/v1/dashboards/{id}/widgets");
    let (status, text) = call(&api, "POST", &uri, &owner, brand, widget).await;
    assert_eq!(status, StatusCode::CREATED, "{text}");

    let uri = format!("/v1/dashboards/{id}/data");
    for (role, withheld) in [("owner", false), ("operator", true), ("viewer", true)] {
        let (status, text) = call(&api, "GET", &uri, &tok(role), brand, None).await;
        assert_eq!(status, StatusCode::OK, "{role}: {text}");
        assert_eq!(
            text.contains("billing_forbidden"),
            withheld,
            "{role}: {text}"
        );
    }
}

// ── Story 70.3 — review follow-up ───────────────────────────────────────────

/// A member of the tenant's organization holding no brand grant.
async fn member_without_grant(admin: &PgPool, sub: &str, role: &str, tenant: &Tenant) -> Uuid {
    let id = member(admin, sub, role, &[tenant]).await;
    sqlx::query("DELETE FROM brand_grants WHERE operator_id = $1")
        .bind(id)
        .execute(admin)
        .await
        .unwrap();
    id
}

async fn set_site_url(admin: &PgPool, project: ProjectId, url: &str) {
    sqlx::query("UPDATE projects SET site_url = $1 WHERE id = $2")
        .bind(url)
        .bind(project)
        .execute(admin)
        .await
        .unwrap();
}

fn json_body(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|e| panic!("{e}: {text}"))
}

/// A request carrying no credential at all.
async fn anonymous(app: &Router, uri: &str) -> (StatusCode, String) {
    let request = Request::builder().uri(uri).body(Body::empty()).unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// The refusal comes from the key's project binding: the access policy here
/// allows everything.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn hosted_api_key_cannot_run_an_organization_wide_recipe(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    let key = api_key(&admin, &a).await;
    let (_idp, _pool, state) = app(&admin).await;
    let api = router(state.with_policy(Arc::new(AllowAll)));

    for mount in ["/v1", "/api/v1"] {
        let uri = format!("{mount}/analytics/recipes/credit_burn_and_margin_forecast/run");
        let body = Some(json!({"parameters": {}}));
        let (status, text) = call_with_key(&api, "POST", &uri, &key, None, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}: {text}");
        assert!(text.contains("project_key_forbidden"), "{text}");
    }
    let uri = "/v1/analytics/recipes/provider_sov_comparison/run";
    let body = Some(json!({"parameters": {}}));
    let (status, text) = call_with_key(&api, "POST", uri, &key, None, body).await;
    assert_eq!(status, StatusCode::OK, "{text}");
}

/// A domain is owned by the organization: a key may not select one, in recipe
/// parameters, widgets or dashboard filters.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn hosted_api_key_cannot_select_a_domain(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    let second = add_project(&admin, a.org, "brand-second").await;
    set_site_url(&admin, second, "https://sibling.example").await;
    member(&admin, "user_a", "owner", &[&a]).await;
    let key = api_key(&admin, &a).await;
    let (_idp, _pool, state) = app(&admin).await;
    let api = router(state);
    let owner = token("user_a", Some(&a.workos_org), Some("owner"));
    let domain = json!({"domain": "sibling.example"});

    let run = "/v1/analytics/recipes/readiness_vs_citation_correlation/run";
    let body = Some(json!({"parameters": domain}));
    let brand = Some(a.brand.as_str());
    let (status, text) = call(&api, "POST", run, &owner, brand, body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, text) = call_with_key(&api, "POST", run, &key, None, body).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{text}");
    assert!(text.contains("project_key_forbidden"), "{text}");

    let dashboards = "/v1/dashboards";
    let filtered = Some(json!({
        "name": "filtered",
        "template_id": "executive_overview",
        "global_filters": domain,
    }));
    let (status, text) =
        call_with_key(&api, "POST", dashboards, &key, None, filtered.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{text}");

    let plain = Some(json!({"name": "plain", "template_id": "executive_overview"}));
    let (status, text) = call_with_key(&api, "POST", dashboards, &key, None, plain).await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    let own = format!(
        "/v1/dashboards/{}",
        json_body(&text)["id"].as_str().unwrap()
    );

    let widget = Some(json!({
        "recipe_id": "readiness_vs_citation_correlation",
        "widget_type": "kpi",
        "params": domain,
    }));
    for (method, uri, body) in [
        ("POST", format!("{own}/widgets"), widget),
        (
            "PATCH",
            own.clone(),
            Some(json!({"global_filters": domain})),
        ),
        ("GET", format!("{own}/data?domain=sibling.example"), None),
    ] {
        let (status, text) = call_with_key(&api, method, &uri, &key, None, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}: {text}");
        assert!(text.contains("project_key_forbidden"), "{text}");
    }

    // A user's dashboard filtered by a domain does not exist for the key.
    let (status, text) = call(&api, "POST", dashboards, &owner, brand, filtered).await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    let id = json_body(&text)["id"].as_str().unwrap().to_string();
    for uri in [
        format!("/v1/dashboards/{id}"),
        format!("/v1/dashboards/{id}/data"),
    ] {
        let (status, text) = call_with_key(&api, "GET", &uri, &key, None, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}: {text}");
    }
    let (_, list) = call_with_key(&api, "GET", dashboards, &key, None, None).await;
    assert!(!list.contains(&id), "{list}");
}

/// A model endpoint that runs one recipe, then answers.
async fn model_running(recipe: &str, parameters: Value) -> MockServer {
    let server = MockServer::start().await;
    let reply = |message: Value| {
        ResponseTemplate::new(200).set_body_json(json!({"choices": [{"message": message}]}))
    };
    let tool_call = json!({"role": "assistant", "content": null, "tool_calls": [{
    "id": "call_1", "type": "function", "function": {
        "name": "run_recipe",
        "arguments": json!({"recipe_id": recipe, "parameters": parameters}).to_string(),
    }}]});
    Mock::given(method("POST"))
        .respond_with(reply(tool_call))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(reply(json!({"role": "assistant", "content": "answered"})))
        .mount(&server)
        .await;
    server
}

fn model_config(model: &MockServer) -> anseo_api::analytics_agent::AnalyticsAgentConfig {
    let url = format!("{}/v1", model.uri());
    anseo_api::analytics_agent::AnalyticsAgentConfig::from_lookup(|name| match name {
        "ANSEO_ANALYTICS_LLM_BASE_URL" => Some(url.clone()),
        "ANSEO_ANALYTICS_LLM_API_KEY" => Some("sk-model-test".into()),
        "ANSEO_ANALYTICS_LLM_MODEL" => Some("open-weight".into()),
        _ => None,
    })
    .with_test_loopback_endpoints()
}

/// Ask a question with a hosted key; returns the answer and what the model was
/// told after its tool call.
async fn ask_with_key(
    admin: &PgPool,
    key: &str,
    recipe: &str,
    parameters: Value,
    allow_all: bool,
) -> (StatusCode, String, String) {
    let model = model_running(recipe, parameters).await;
    let config = model_config(&model);
    let (_idp, _pool, mut state) = app(admin).await;
    if allow_all {
        state = state.with_policy(Arc::new(AllowAll));
    }
    let api = router(state.with_analytics_agent(Arc::new(config)));
    let body = Some(json!({"question": "how are we doing?"}));
    let (status, text) = call_with_key(&api, "POST", "/v1/analytics/ask", key, None, body).await;
    let requests = model.received_requests().await.unwrap();
    let told = requests
        .get(1)
        .map(|r| String::from_utf8_lossy(&r.body).into_owned())
        .unwrap_or_default();
    (status, text, told)
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn hosted_api_key_asks_about_its_own_project_only(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    let second = add_project(&admin, a.org, "brand-zzqx").await;
    set_site_url(&admin, second, "https://sibling.example").await;
    seed_run(&admin, a.org, second, "run-zzqx").await;
    let key = api_key(&admin, &a).await;
    let sov = "provider_sov_comparison";

    let (status, text, _) = ask_with_key(&admin, &key, sov, json!({}), false).await;
    assert_eq!(status, StatusCode::OK, "{text}");

    let sibling = json!({"brand_id": brand_uuid(second).to_string()});
    let (status, text, told) = ask_with_key(&admin, &key, sov, sibling, false).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(told.contains("brand not found"), "{told}");

    let domain = json!({"domain": "sibling.example"});
    let readiness = "readiness_vs_citation_correlation";
    let (status, text, told) = ask_with_key(&admin, &key, readiness, domain, false).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(told.contains("domain not found"), "{told}");

    let credit = "credit_burn_and_margin_forecast";
    // `AllowAll`, so only the key binding refuses.
    let (status, text, _) = ask_with_key(&admin, &key, credit, json!({}), true).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{text}");
}

/// Analytics questions cost no Run Credits. Their fair-use limit is counted
/// against the caller's own organization, for users and hosted keys alike.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn analytics_questions_count_against_the_callers_organization(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    let b = tenant_fixture(&admin, "bbb").await;
    member(&admin, "user_a", "owner", &[&a]).await;
    member(&admin, "user_b", "owner", &[&b]).await;
    let key_a = api_key(&admin, &a).await;
    let key_b = api_key(&admin, &b).await;
    seed_credits(&admin, a.org, 400).await;
    let model = model_running("provider_sov_comparison", json!({})).await;
    let mut config = model_config(&model);
    config.hourly_limit = 2;
    let (_idp, _pool, state) = app(&admin).await;
    let gate = BillingCreditGate::new(state.storage.clone());
    let api = router(
        state
            .with_analytics_agent(Arc::new(config))
            .with_credit_gate(Some(Arc::new(gate))),
    );
    let user_a = token("user_a", Some(&a.workos_org), Some("owner"));
    let user_b = token("user_b", Some(&b.workos_org), Some("owner"));
    let uri = "/v1/analytics/ask";
    let ask = || Some(json!({"question": "how are we doing?"}));
    let used = |org: Uuid| {
        let admin = admin.clone();
        async move {
            sqlx::query_scalar::<_, i64>(
                "SELECT COALESCE(SUM(used), 0)::bigint FROM analytics_fair_use \
                 WHERE org_id = $1 AND window_kind = 'day'",
            )
            .bind(org)
            .fetch_one(&admin)
            .await
            .unwrap()
        }
    };

    let (status, text) = call(&api, "POST", uri, &user_a, None, ask()).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(json_body(&text)["credits_charged"], 0, "{text}");
    assert_eq!((used(a.org).await, used(b.org).await), (1, 0));

    let (status, text) = call_with_key(&api, "POST", uri, &key_a, None, ask()).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(json_body(&text)["credits_charged"], 0, "{text}");
    assert_eq!((used(a.org).await, used(b.org).await), (2, 0));

    // The limit is shared by the organization's users and keys.
    let (status, text) = call(&api, "POST", uri, &user_a, None, ask()).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{text}");
    let (status, text) = call_with_key(&api, "POST", uri, &key_a, None, ask()).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{text}");

    let (status, text) = call_with_key(&api, "POST", uri, &key_b, None, ask()).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, text) = call(&api, "POST", uri, &user_b, None, ask()).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!((used(a.org).await, used(b.org).await), (2, 2));

    let counted: i64 = sqlx::query_scalar("SELECT count(DISTINCT org_id) FROM analytics_fair_use")
        .fetch_one(&admin)
        .await
        .unwrap();
    assert_eq!(counted, 2);
    assert_eq!(debits(&admin, a.org).await, 0);
}

/// Every read route, called by a user of one organization on the single pooled
/// connection, with and without another organization's ids in the path.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn no_read_route_returns_another_organizations_data(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    let b = tenant_fixture(&admin, "zzqx").await;
    member(&admin, "user_a", "owner", &[&a]).await;
    member(&admin, "user_b", "owner", &[&b]).await;
    set_site_url(&admin, b.project, "https://zzqx.example").await;
    let b_run = seed_run(&admin, b.org, b.project, "run-zzqx").await;
    sqlx::query(
        "INSERT INTO mentions (id, prompt_run_id, entity, char_offset, rank, matched_text, org_id) \
         VALUES (gen_random_uuid(), $1, 'zzqx-rival', 0, 1, 'zzqx-rival', $2)",
    )
    .bind(b_run)
    .bind(b.org)
    .execute(&admin)
    .await
    .unwrap();
    let b_schedule = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO schedules (id, project_id, name, cron, prompts, providers, org_id) \
         VALUES ($1, $2, 'zzqx-nightly', 'daily', $3, $4, $5)",
    )
    .bind(b_schedule)
    .bind(b.project)
    .bind(json!(["run-zzqx"]))
    .bind(json!(["openai"]))
    .bind(b.org)
    .execute(&admin)
    .await
    .unwrap();

    let (_idp, pool, state) = app(&admin).await;
    let api = router(state);
    let user_a = token("user_a", Some(&a.workos_org), Some("owner"));
    let user_b = token("user_b", Some(&b.workos_org), Some("owner"));
    let body = Some(json!({"name": "zzqx-board", "template_id": "executive_overview"}));
    let (status, text) = call(&api, "POST", "/v1/dashboards", &user_b, None, body).await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    let b_dashboard = json_body(&text)["id"].as_str().unwrap().to_string();

    // Positive control: the markers are there to be found.
    for uri in [
        "/v1/prompts",
        "/v1/runs",
        "/v1/projects",
        "/v1/dashboards",
        "/v1/schedules",
    ] {
        let (status, text) = call(&api, "GET", uri, &user_b, None, None).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {text}");
        assert!(text.contains("zzqx"), "{uri}: {text}");
    }

    let b_ids = [
        b.org.to_string(),
        b.project.to_string(),
        brand_uuid(b.project).to_string(),
        b_run.to_string(),
        b_schedule.to_string(),
        b_dashboard.clone(),
    ];
    let theirs = |path: &str| {
        let segments: Vec<String> = path
            .split('/')
            .map(|segment| match segment {
                ":id" if path.contains("/runs/") => b_run.to_string(),
                ":id" if path.contains("/prompts/") => b.prompt.to_string(),
                ":id" if path.contains("/schedules/") => b_schedule.to_string(),
                ":id" if path.contains("/dashboards/") => b_dashboard.clone(),
                ":id" if path.contains("/projects/") => b.project.to_string(),
                ":project_id" => brand_uuid(b.project).to_string(),
                ":recipe_id" => "provider_sov_comparison".to_string(),
                s if s.starts_with(':') => Uuid::nil().to_string(),
                s => s.to_string(),
            })
            .collect();
        segments.join("/")
    };

    let mut read = 0;
    for (method, path) in route_table::load_route_table() {
        if method != "GET" {
            continue;
        }
        let alias = path
            .strip_prefix("/v1/")
            .map(|rest| format!("/api/v1/{rest}"));
        for path in std::iter::once(path).chain(alias) {
            let Some(rule) = route_rule(&axum::http::Method::GET, &path) else {
                continue;
            };
            if !matches!(rule.access, Access::Tenant(_) | Access::UsersOnly(_)) {
                continue;
            }
            read += 1;
            for uri in [route_table::concrete_path(&path), theirs(&path)] {
                for brand in [None, Some(a.brand.as_str())] {
                    let (status, text) = tokio::time::timeout(
                        Duration::from_secs(20),
                        call(&api, "GET", &uri, &user_a, brand, None),
                    )
                    .await
                    .unwrap_or_else(|_| panic!("{uri} did not answer"));
                    assert!(!text.contains("zzqx"), "{uri}: {status} {text}");
                    for id in b_ids.iter().filter(|id| !uri.contains(id.as_str())) {
                        assert!(!text.contains(id.as_str()), "{uri}: {status} {text}");
                    }
                    assert_eq!(residual_app_org(&pool).await, "", "after {uri}");
                }
            }
        }
    }
    assert!(read > 50, "only {read} read routes");
}

/// `operator` and `viewer` reach a brand only with a grant on it.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn brand_grants_hold_on_every_project_route(admin: PgPool) {
    use anseo_api::middleware::route_access::ProjectSource;

    const NO_GRANT: &str = "you have no access to this brand";
    let a = tenant_fixture(&admin, "aaa").await;
    let second = add_project(&admin, a.org, "brand-second").await;
    let sibling_run = seed_run(&admin, a.org, second, "run-second").await;
    let operator = member_without_grant(&admin, "user_operator", "operator", &a).await;
    let viewer = member_without_grant(&admin, "user_viewer", "viewer", &a).await;
    let (_idp, _pool, state) = app(&admin).await;
    let api = router(state);
    let tok = |role: &str| token(&format!("user_{role}"), Some(&a.workos_org), Some(role));
    let brand = Some("brand-aaa");

    let mut routes = Vec::new();
    for (method, path) in route_table::load_route_table() {
        let alias = path
            .strip_prefix("/v1/")
            .map(|rest| format!("/api/v1/{rest}"));
        for path in std::iter::once(path).chain(alias) {
            let verb = axum::http::Method::from_bytes(method.as_bytes()).unwrap();
            let Some(rule) = route_rule(&verb, &path) else {
                continue;
            };
            let capability = match rule.access {
                Access::Tenant(Some(cap)) | Access::UsersOnly(cap) => cap,
                _ => continue,
            };
            if matches!(
                rule.project,
                ProjectSource::Selected | ProjectSource::Run | ProjectSource::Path(_)
            ) {
                let concrete = if matches!(rule.project, ProjectSource::Path("id")) {
                    path.replace(":id", &a.project.to_string())
                } else {
                    path.replace(":project_id", &brand_uuid(a.project).to_string())
                };
                let uri = route_table::concrete_path(&concrete);
                routes.push((method.clone(), uri, capability));
            }
        }
    }
    assert!(routes.len() > 50, "only {} routes", routes.len());

    let recipe = "/v1/analytics/recipes/provider_sov_comparison/run";
    for granted in [false, true] {
        if granted {
            for id in [operator, viewer] {
                sqlx::query(
                    "INSERT INTO brand_grants (operator_id, project_id, org_id) \
                     VALUES ($1, $2, $3)",
                )
                .bind(id)
                .bind(a.project)
                .bind(a.org)
                .execute(&admin)
                .await
                .unwrap();
            }
        }
        for role in ["operator", "viewer"] {
            for (method, uri, capability) in &routes {
                if !role_permits(role, capability) {
                    continue;
                }
                // Granted, these would open an endless stream or archive the brand.
                if granted && (uri.ends_with("/events") || uri.ends_with("/archive")) {
                    continue;
                }
                let body = (method != "GET").then(|| json!({}));
                let (status, text) = tokio::time::timeout(
                    Duration::from_secs(20),
                    call(&api, method, uri, &tok(role), brand, body),
                )
                .await
                .unwrap_or_else(|_| panic!("{role} {method} {uri} did not answer"));
                let refused = status == StatusCode::FORBIDDEN && text.contains(NO_GRANT);
                assert_eq!(refused, !granted, "{role} {method} {uri}: {status} {text}");
            }

            let body = Some(json!({"parameters": {}}));
            let (status, text) = call(&api, "POST", recipe, &tok(role), brand, body).await;
            assert_eq!(status == StatusCode::OK, granted, "{role}: {status} {text}");
            let (status, text) = call(&api, "GET", "/v1/projects", &tok(role), None, None).await;
            assert_eq!(status, StatusCode::OK, "{role}: {text}");
            assert_eq!(text.contains("brand-aaa"), granted, "{role}: {text}");
            assert!(!text.contains("brand-second"), "{role}: {text}");
        }
        let body = Some(json!({"name": "granted", "template_id": "executive_overview"}));
        let uri = "/v1/dashboards";
        let (status, text) = call(&api, "POST", uri, &tok("operator"), brand, body).await;
        assert_eq!(status == StatusCode::CREATED, granted, "{status} {text}");
    }

    // A grant on one brand does not reach a run of another.
    let uri = format!("/v1/runs/{sibling_run}");
    let (status, text) = call(&api, "GET", &uri, &tok("viewer"), brand, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{text}");
}

/// Credentials and publication belong to people; the operator plane belongs to
/// the operator key.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn hosted_api_keys_hold_no_administrative_power(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    member(&admin, "user_a", "owner", &[&a]).await;
    let key = api_key(&admin, &a).await;
    let (_idp, _pool, state) = app(&admin).await;
    let api = router(state);
    let owner = token("user_a", Some(&a.workos_org), Some("owner"));

    let body = Some(json!({"name": "published"}));
    let (status, text) = call(&api, "POST", "/v1/dashboards", &owner, None, body).await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    let dashboard = json_body(&text)["id"].as_str().unwrap().to_string();
    let shares = format!("/v1/dashboards/{dashboard}/share-links");
    let (status, text) = call(&api, "POST", &shares, &owner, None, None).await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    let link = json_body(&text);
    let link_id = link["id"].as_str().expect("share link id");

    let byo = format!("/v1/projects/{}/providers/byo-key", brand_uuid(a.project));
    let mut refused = vec![("POST", byo.clone()), ("DELETE", byo)];
    for mount in ["/v1", "/api/v1"] {
        let shares = format!("{mount}/dashboards/{dashboard}/share-links");
        refused.push(("DELETE", format!("{shares}/{link_id}")));
        refused.push(("POST", shares));
        refused.push(("GET", format!("{mount}/analytics/byok")));
        refused.push(("POST", format!("{mount}/analytics/byok")));
        refused.push(("DELETE", format!("{mount}/analytics/byok")));
        refused.push((
            "POST",
            format!("{mount}/analytics/byok/use-managed-default"),
        ));
    }
    for (method, uri) in &refused {
        let (status, text) = call_with_key(&api, method, uri, &key, None, Some(json!({}))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}: {text}");
    }

    // The link a user made is still public, with no tenant credential.
    let (status, text) = anonymous(&api, link["url"].as_str().expect("url")).await;
    assert_eq!(status, StatusCode::OK, "{text}");

    for uri in [
        format!("/v1/orgs/{}", a.org),
        format!("/v1/admin/orgs/{}/dsar", a.org),
        "/v1/operator/consent/records".to_string(),
    ] {
        let (status, text) = operator_call(&api, "GET", &uri, None).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {text}");
        let (status, text) = call_with_key(&api, "GET", &uri, &key, None, None).await;
        assert!(
            matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN),
            "{uri}: {status} {text}"
        );
    }
}

/// Self-host: a project key keeps the reach it had on the surfaces that now
/// authenticate tenants.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn legacy_self_host_surfaces_are_unchanged(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    add_project(&admin, a.org, "brand-second").await;
    tenant_fixture(&admin, "bbb").await;
    let key = api_key(&admin, &a).await;
    let (events, _) = tokio::sync::broadcast::channel(8);
    let api = router(AppState::new(
        Arc::new(Storage::from_pool(admin.clone())),
        a.project,
        events,
        Arc::new(a.brand.clone()),
    ));

    let own = Some("brand-aaa");
    for uri in [
        "/healthz",
        "/v1/healthz",
        "/api/runs",
        "/v1/plugins",
        "/v1/suite/prompts",
        "/v1/analytics/site-overview",
        "/v1/analytics/funnels",
    ] {
        let (status, text) = call_with_key(&api, "GET", uri, &key, own, None).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {text}");
    }
    // A header still selects any project, as before.
    let other = Some("brand-second");
    let (status, text) = call_with_key(&api, "GET", "/api/runs", &key, other, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, text) = call_with_key(&api, "GET", "/v1/projects", &key, None, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    for brand in ["brand-aaa", "brand-second", "brand-bbb"] {
        assert!(text.contains(brand), "{text}");
    }
    let (status, text) = call_with_key(&api, "GET", "/v1/setup/status", &key, own, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(
        !json_body(&text)["postgres"]["schema_version"].is_null(),
        "{text}"
    );
    for uri in ["/v1/setup/clickhouse/status", "/v1/billing/credits"] {
        let (status, text) = call_with_key(&api, "GET", uri, &key, own, None).await;
        assert_ne!(status, StatusCode::UNAUTHORIZED, "{uri}: {text}");
        assert!(!text.contains("project_key_forbidden"), "{uri}: {text}");
    }
}

/// Only signed-in users holding `project_archive` may archive a project when
/// hosted. A self-host key still can.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn only_signed_in_users_archive_projects_when_hosted(admin: PgPool) {
    let a = tenant_fixture(&admin, "aaa").await;
    for role in ["owner", "admin", "billing", "operator", "viewer"] {
        member(&admin, &format!("user_{role}"), role, &[&a]).await;
    }
    let key = api_key(&admin, &a).await;
    let (_idp, _pool, state) = app(&admin).await;
    let api = router(state.clone());
    let archived = |project: ProjectId| {
        let admin = admin.clone();
        async move {
            sqlx::query_scalar::<_, bool>(
                "SELECT archived_at IS NOT NULL FROM projects WHERE id = $1",
            )
            .bind(project)
            .fetch_one(&admin)
            .await
            .unwrap()
        }
    };
    let uri = |project: ProjectId| format!("/v1/projects/{project}/archive");

    // Even a policy that allows everything does not open it to a key.
    for api in [api.clone(), router(state.with_policy(Arc::new(AllowAll)))] {
        for id in [a.project.to_string(), brand_uuid(a.project).to_string()] {
            let target = format!("/v1/projects/{id}/archive");
            let (status, text) = call_with_key(&api, "POST", &target, &key, None, None).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{target}: {text}");
            assert!(text.contains("not available to API keys"), "{text}");
        }
    }
    assert!(!archived(a.project).await);

    for role in ["billing", "viewer"] {
        let bearer = token(&format!("user_{role}"), Some(&a.workos_org), Some(role));
        let (status, text) = call(&api, "POST", &uri(a.project), &bearer, None, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{role}: {text}");
    }
    assert!(!archived(a.project).await);

    for role in ["owner", "admin"] {
        let project = add_project(&admin, a.org, &format!("brand-{role}")).await;
        let bearer = token(&format!("user_{role}"), Some(&a.workos_org), Some(role));
        let (status, text) = call(&api, "POST", &uri(project), &bearer, None, None).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{role}: {text}");
        assert!(archived(project).await, "{role}");
    }

    let operator = token("user_operator", Some(&a.workos_org), Some("operator"));
    let (status, text) = call(&api, "POST", &uri(a.project), &operator, None, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{text}");
    assert!(archived(a.project).await);

    let b = tenant_fixture(&admin, "bbb").await;
    let legacy_key = api_key(&admin, &b).await;
    let legacy = router(legacy_state(&admin));
    let (status, text) =
        call_with_key(&legacy, "POST", &uri(b.project), &legacy_key, None, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{text}");
    assert!(archived(b.project).await);
}

// ── Story 70.3 — cross-organization and cross-project write isolation ──────

/// The resources one project owns. Write requests are built from these.
#[derive(Clone)]
struct Holdings {
    brand: String,
    project: ProjectId,
    prompt_id: PromptId,
    prompt: String,
    schedule: Uuid,
    rule: String,
    recommendation: Uuid,
    dashboard: String,
    widget: String,
    link: String,
    domain: String,
    consent: Uuid,
}

impl Holdings {
    fn new(brand: &str, project: ProjectId, domain: &str) -> Self {
        Self {
            brand: brand.into(),
            project,
            prompt_id: PromptId::new(),
            prompt: String::new(),
            schedule: Uuid::nil(),
            rule: String::new(),
            recommendation: Uuid::nil(),
            dashboard: Uuid::nil().to_string(),
            widget: Uuid::nil().to_string(),
            link: Uuid::nil().to_string(),
            domain: domain.into(),
            consent: Uuid::nil(),
        }
    }
}

async fn seed_named_prompt(admin: &PgPool, org: Uuid, on: &mut Holdings, name: &str) {
    on.prompt_id = anseo_core::prompt_id_for(&on.brand, name);
    on.prompt = name.into();
    Storage::from_pool(admin.clone())
        .prompts()
        .insert(&PromptRow {
            id: on.prompt_id,
            project_id: on.project,
            name: name.into(),
            text: "q".into(),
            tags: vec![],
            organization_id: None,
            tenant_id: None,
            created_at: chrono::Utc::now(),
        })
        .await
        .unwrap();
    sqlx::query("UPDATE prompts SET org_id = $1 WHERE id = $2")
        .bind(org)
        .bind(on.prompt_id)
        .execute(admin)
        .await
        .unwrap();
}

async fn seed_schedule(admin: &PgPool, org: Uuid, on: &mut Holdings, name: &str) {
    on.schedule = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO schedules (id, project_id, name, cron, prompts, providers, org_id) \
         VALUES ($1, $2, $3, 'daily', $4, $5, $6)",
    )
    .bind(on.schedule)
    .bind(on.project)
    .bind(name)
    .bind(json!([on.prompt]))
    .bind(json!(["openai"]))
    .bind(org)
    .execute(admin)
    .await
    .unwrap();
}

async fn seed_recommendation(admin: &PgPool, org: Uuid, on: &mut Holdings) {
    on.recommendation = sqlx::query_scalar(
        "INSERT INTO recommendations (id, project_id, kind, severity, confidence_band, state, \
         summary, payload, traceability, reproducibility_class, input_fingerprint, \
         engine_version, org_id) \
         VALUES (gen_random_uuid(), $1, 'k', 's', 'c', 'generated', 's', \
         jsonb_build_object('affected_prompt_id', $2::text), '{}', 'r', \
         gen_random_uuid()::text, '1', $3) RETURNING id",
    )
    .bind(brand_uuid(on.project))
    .bind(on.prompt_id.to_string())
    .bind(org)
    .fetch_one(admin)
    .await
    .unwrap();
}

/// A template dashboard created by the project's own key, so every widget on it
/// reads that project.
async fn seed_dashboard(api: &Router, key: &str, on: &mut Holdings) {
    let body = json!({"name": "board", "template_id": "executive_overview"});
    let brand = Some(on.brand.as_str());
    let (status, text) = call_with_key(api, "POST", "/v1/dashboards", key, brand, Some(body)).await;
    assert_eq!(status, StatusCode::CREATED, "seed dashboard: {text}");
    let created = json_body(&text);
    on.dashboard = created["id"].as_str().unwrap().into();
    on.widget = created["widgets"][0]["id"].as_str().unwrap().into();
}

async fn seed_share_link(api: &Router, bearer: &str, on: &mut Holdings) {
    let uri = format!("/v1/dashboards/{}/share-links", on.dashboard);
    let brand = Some(on.brand.as_str());
    let (status, text) = call(api, "POST", &uri, bearer, brand, Some(json!({}))).await;
    assert_eq!(status, StatusCode::CREATED, "seed share link: {text}");
    let created = json_body(&text);
    on.link = created["id"]
        .as_str()
        .or_else(|| created["link"]["id"].as_str())
        .or_else(|| created["share_link"]["id"].as_str())
        .unwrap_or_else(|| panic!("share link id: {text}"))
        .into();
}

fn provider_key_body() -> Value {
    json!({"provider": "openai", "api_key": "sk-test-key-abcdefgh"})
}

/// One request that must be refused: uri, body, project header and the accepted
/// statuses.
type Attempt<'a> = (String, Option<Value>, Option<&'a str>, Vec<u16>);

/// What the request builder needs besides the ids.
struct Fixed {
    sealed: Value,
    model_url: String,
}

/// Every request this test sends to one write route. The path ids come from
/// `path` and the ids named in the body from `body`. `own` is the caller's
/// project, `domains` adds the organization-level domain filter variants, and
/// `n` keeps created names unique.
#[allow(clippy::too_many_arguments)]
fn write_calls(
    fixed: &Fixed,
    method: &str,
    route: &str,
    own: &Holdings,
    path: &Holdings,
    body: &Holdings,
    domains: bool,
    n: u32,
) -> Vec<(String, Option<Value>)> {
    let (mount, route) = match route.strip_prefix("/api/v1/") {
        Some(rest) => ("/api", format!("/v1/{rest}")),
        None => ("", route.to_string()),
    };
    let to = |uri: String, body: Value| (format!("{mount}{uri}"), Some(body));
    let bare = |uri: String| (format!("{mount}{uri}"), None);
    let dashboard = format!("/v1/dashboards/{}", path.dashboard);
    let brand_id = brand_uuid(body.project).to_string();
    let provider_keys = format!(
        "/v1/projects/{}/providers/byo-key",
        brand_uuid(path.project)
    );
    let project_name = if body.project == own.project {
        format!("new-brand-{n}")
    } else {
        body.brand.clone()
    };
    match (method, route.as_str()) {
        ("POST", "/v1/prompt-runs") => vec![to(
            route.clone(),
            json!({"prompt_name": body.prompt, "provider": "openai"}),
        )],
        ("POST", "/v1/schedules/:id/run") => {
            vec![bare(format!("/v1/schedules/{}/run", path.schedule))]
        }
        ("POST", "/v1/setup/brand/suggest-competitors" | "/v1/prompts/suggest") => {
            vec![to(route.clone(), json!({"provider": "openai"}))]
        }
        ("POST", "/v1/recommendations/generate") => vec![to(route.clone(), json!({}))],
        ("POST", "/v1/audit") => {
            vec![to(route.clone(), json!({"target": "http://127.0.0.1:9/"}))]
        }
        ("PATCH", "/v1/recommendations/:id/state") => vec![to(
            format!("/v1/recommendations/{}/state", path.recommendation),
            json!({"to": "surfaced"}),
        )],
        ("PUT", "/v1/setup/brand") => vec![to(
            route.clone(),
            json!({"name": body.brand, "variants": [], "competitors": [],
                   "site_url": format!("https://{}", body.domain)}),
        )],
        ("POST", "/v1/prompts") => vec![to(
            route.clone(),
            json!({"name": format!("new-prompt-{n}"), "text": "q"}),
        )],
        ("PUT", "/v1/prompts/:id") => {
            let uri = format!("/v1/prompts/{}", path.prompt_id);
            vec![
                to(uri.clone(), json!({"name": body.prompt, "text": "changed"})),
                to(
                    uri,
                    json!({"name": format!("renamed-{n}"), "text": "changed"}),
                ),
            ]
        }
        ("DELETE", "/v1/prompts/:id") => vec![bare(format!("/v1/prompts/{}", path.prompt_id))],
        ("POST", "/v1/schedules") => vec![to(
            route.clone(),
            json!({"name": format!("new-schedule-{n}"), "cron": "daily",
                   "prompts": [body.prompt], "providers": ["openai"]}),
        )],
        ("PUT", "/v1/schedules/:id") => vec![to(
            format!("/v1/schedules/{}", path.schedule),
            json!({"paused": true}),
        )],
        ("DELETE", "/v1/schedules/:id") => {
            vec![bare(format!("/v1/schedules/{}", path.schedule))]
        }
        ("POST", "/v1/alert-rules") => vec![to(
            route.clone(),
            json!({"name": format!("new-rule-{n}"), "on": "x > 1", "target": "*",
                   "channels": []}),
        )],
        ("PATCH", "/v1/alert-rules/:name") => vec![to(
            format!("/v1/alert-rules/{}", path.rule),
            json!({"status": "muted"}),
        )],
        ("DELETE", "/v1/alert-rules/:name") => {
            vec![bare(format!("/v1/alert-rules/{}", path.rule))]
        }
        ("POST", "/v1/projects") => vec![to(route.clone(), json!({"name": project_name}))],
        ("POST", "/v1/projects/:id/archive") => {
            vec![bare(format!("/v1/projects/{}/archive", path.project))]
        }
        ("POST", "/v1/billing/checkout") => vec![to(
            route.clone(),
            json!({"plan": "pro", "interval": "month",
                   "success_url": "https://app.example.test/ok",
                   "cancel_url": "https://app.example.test/no"}),
        )],
        ("POST", "/v1/billing/credit-packs/checkout") => {
            vec![to(route.clone(), json!({"pack_sku": "boost_750"}))]
        }
        ("POST", "/v1/billing/portal") => vec![to(route.clone(), json!({}))],
        ("POST", "/v1/projects/:project_id/providers/byo-key") => {
            vec![to(provider_keys, provider_key_body())]
        }
        ("DELETE", "/v1/projects/:project_id/providers/byo-key") => {
            vec![bare(format!("{provider_keys}?provider=openai"))]
        }
        ("POST", "/v1/analytics/byok") => vec![to(
            route.clone(),
            json!({"base_url": fixed.model_url, "api_key": "sk-byok-test-abcdefgh",
                   "model": "m"}),
        )],
        ("DELETE", "/v1/analytics/byok") => vec![bare(route.clone())],
        ("POST", "/v1/analytics/byok/use-managed-default") => vec![bare(route.clone())],
        ("POST", "/v1/analytics/recipes/:recipe_id/run") => vec![to(
            "/v1/analytics/recipes/provider_sov_comparison/run".to_string(),
            json!({"parameters": {"brand_id": brand_id}}),
        )],
        ("POST", "/v1/analytics/ask") => {
            vec![to(route.clone(), json!({"question": "How are we doing?"}))]
        }
        ("POST", "/v1/dashboards") => {
            let mut calls = vec![to(
                route.clone(),
                json!({"name": "made", "template_id": "executive_overview"}),
            )];
            if domains {
                calls.push(to(
                    route.clone(),
                    json!({"name": "made", "template_id": "executive_overview",
                           "global_filters": {"domain": body.domain}}),
                ));
            }
            calls
        }
        ("PATCH", "/v1/dashboards/:id") => {
            let mut calls = vec![to(dashboard.clone(), json!({"name": "patched"}))];
            if domains {
                calls.push(to(
                    dashboard,
                    json!({"global_filters": {"domain": body.domain}}),
                ));
            }
            calls
        }
        ("DELETE", "/v1/dashboards/:id") => vec![bare(dashboard)],
        ("POST", "/v1/dashboards/:id/duplicate") => vec![bare(format!("{dashboard}/duplicate"))],
        ("POST", "/v1/dashboards/:id/pin") => vec![bare(format!("{dashboard}/pin"))],
        ("POST", "/v1/dashboards/:id/unpin") => vec![bare(format!("{dashboard}/unpin"))],
        ("PUT", "/v1/dashboards/:id/layout") => vec![to(
            format!("{dashboard}/layout"),
            json!([{"widget_id": body.widget, "x": 0, "y": 0, "w": 6, "h": 4}]),
        )],
        ("POST", "/v1/dashboards/:id/widgets") => vec![to(
            format!("{dashboard}/widgets"),
            json!({"recipe_id": "provider_sov_comparison", "widget_type": "kpi",
                   "params": {"brand_id": brand_id}}),
        )],
        ("PATCH", "/v1/dashboards/:id/widgets/:widget_id") => vec![to(
            format!("{dashboard}/widgets/{}", path.widget),
            json!({"title": "patched", "params": {"brand_id": brand_id}}),
        )],
        ("DELETE", "/v1/dashboards/:id/widgets/:widget_id") => {
            vec![bare(format!("{dashboard}/widgets/{}", path.widget))]
        }
        ("POST", "/v1/dashboards/:id/share-links") => vec![to(
            format!("{dashboard}/share-links"),
            json!({"expires_in_days": 3}),
        )],
        ("DELETE", "/v1/dashboards/:id/share-links/:link_id") => {
            vec![bare(format!("{dashboard}/share-links/{}", path.link))]
        }
        ("POST", "/v1/crawlers/ingest") => vec![to(
            route.clone(),
            json!({"lines": [concat!(
                "203.0.113.5 - - [10/Oct/2026:13:55:36 +0000] \"GET /docs HTTP/1.1\" ",
                "200 2326 \"-\" \"Mozilla/5.0 (compatible; GPTBot/1.0)\""
            )]}),
        )],
        ("POST", "/v1/grafana/crawlers/query") => vec![to(route.clone(), json!({}))],
        ("POST", "/v1/ingest/run") => vec![to(
            route.clone(),
            json!({"prompt_slug": body.prompt, "provider": "openai", "model": "gpt-6-luna",
                   "response_text": "an answer"}),
        )],
        ("POST", "/v1/benchmark/contributions") => vec![to(
            route.clone(),
            json!({"sealed": fixed.sealed, "consent_record_id": body.consent}),
        )],
        ("POST", "/v1/brands/:brand_id/accuracy/evaluate") => vec![to(
            format!("/v1/brands/{}/accuracy/evaluate", brand_uuid(path.project)),
            json!({}),
        )],
        _ => panic!("write route {method} {route} is not exercised by this test; add it"),
    }
}

/// Every row of every table that mentions one of `markers`, as seen by the
/// database owner. `last_used_at` is bookkeeping of a key's own reads.
async fn rows_mentioning(admin: &PgPool, markers: &[String]) -> Vec<(String, String)> {
    let union: String = sqlx::query_scalar(
        "SELECT string_agg(format( \
             'SELECT %L::text AS t, (to_jsonb(_row) - ''last_used_at'')::text AS r FROM %I _row', \
             table_name, table_name), ' UNION ALL ') \
         FROM information_schema.tables \
         WHERE table_schema = 'public' AND table_type = 'BASE TABLE' \
           AND table_name <> '_sqlx_migrations'",
    )
    .fetch_one(admin)
    .await
    .unwrap();
    let mut rows: Vec<(String, String)> = sqlx::query_as(&union).fetch_all(admin).await.unwrap();
    rows.retain(|(_, row)| markers.iter().any(|m| row.contains(m.as_str())));
    rows.sort();
    rows
}

fn assert_unchanged(before: &[(String, String)], after: &[(String, String)], context: &str) {
    if before == after {
        return;
    }
    let lost: Vec<_> = before.iter().filter(|r| !after.contains(r)).collect();
    let gained: Vec<_> = after.iter().filter(|r| !before.contains(r)).collect();
    panic!(
        "{context}: protected rows changed ({} -> {} rows)\nremoved: {lost:#?}\nadded: {gained:#?}",
        before.len(),
        after.len()
    );
}

/// Every mounted write route a tenant credential can reach is tried against
/// another organization and against a sibling project, after proving the same
/// request works on the caller's own project.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn no_write_route_changes_another_organization_or_sibling_project(admin: PgPool) {
    // ---- two organizations: A with projects a1 and a2, B with b1 ----------
    // a1 is the sealed project: its benchmark KEK is in the shared secret
    // store, so no other test uses this fixture tag.
    let tenant_a = tenant_fixture(&admin, SEALED_TAG).await;
    let tenant_b = tenant_fixture(&admin, "bbb").await;
    let second = add_project(&admin, tenant_a.org, "brand-second").await;
    let tenant_a2 = Tenant {
        org: tenant_a.org,
        workos_org: tenant_a.workos_org.clone(),
        brand: "brand-second".into(),
        prompt: tenant_a.prompt,
        project: second,
    };
    let user_a = member(&admin, "user_a", "owner", &[&tenant_a]).await;
    member(&admin, "user_b", "owner", &[&tenant_b]).await;
    sqlx::query("INSERT INTO brand_grants (operator_id, project_id, org_id) VALUES ($1, $2, $3)")
        .bind(user_a)
        .bind(second)
        .bind(tenant_a.org)
        .execute(&admin)
        .await
        .unwrap();
    for (tenant, customer) in [(&tenant_a, "cus_a"), (&tenant_b, "cus_b")] {
        sqlx::query(
            "INSERT INTO org_entitlements (org_id, plan, seat_count, stripe_customer_id) \
             VALUES ($1, 'agency', 1, $2)",
        )
        .bind(tenant.org)
        .bind(customer)
        .execute(&admin)
        .await
        .unwrap();
        seed_credits(&admin, tenant.org, 100_000).await;
    }
    sqlx::query("UPDATE projects SET organization_id = org_id")
        .execute(&admin)
        .await
        .unwrap();

    let mut a1 = Holdings::new(&tenant_a.brand, tenant_a.project, "a1.example.test");
    let mut a2 = Holdings::new(&tenant_a2.brand, second, "a2.example.test");
    let mut b1 = Holdings::new(&tenant_b.brand, tenant_b.project, "b1.example.test");
    let key_a1 = api_key(&admin, &tenant_a).await;
    let key_a2 = api_key(&admin, &tenant_a2).await;
    let key_b1 = api_key(&admin, &tenant_b).await;
    let bearer_a = token("user_a", Some(&tenant_a.workos_org), Some("owner"));
    let bearer_b = token("user_b", Some(&tenant_b.workos_org), Some("owner"));
    let bearer_a_as_b = token("user_a", Some(&tenant_b.workos_org), Some("owner"));

    // ---- the server, with every write route able to succeed ----------------
    let config = anseo_core::Config::from_yaml_str(&format!(
        "schema_version: \"0.1\"\nbrand:\n  name: {}\n\
         prompts:\n  - name: seed-a1\n    text: q\nproviders:\n  - name: openai\n",
        tenant_a.brand
    ))
    .unwrap();
    let mut mock = MockProvider::new(ProviderName::Openai)
        .accept_model("gpt-4o-mini")
        .accept_model("gpt-4o")
        .accept_model("gpt-6-luna");
    for _ in 0..64 {
        mock = mock.queue_response(r#"[{"name":"best-crm","text":"Best CRM?","category":"c"}]"#);
    }
    let mut registry = ProviderRegistry::new();
    registry.insert(ProviderName::Openai, Arc::new(mock) as Arc<dyn Provider>);
    let model = model_running(
        "provider_sov_comparison",
        json!({"brand_id": brand_uuid(a1.project)}),
    )
    .await;
    let model_url = format!("{}/v1", model.uri());
    let mut agent = model_config(&model);
    agent.hourly_limit = 1_000;
    let stripe = stripe().await;
    let (_idp, pool, state) = app(&admin).await;
    let gate = BillingCreditGate::new(state.storage.clone());
    let state = state
        .with_config(Some(Arc::new(config)))
        .with_provider_registry(Some(Arc::new(registry)))
        .with_credit_gate(Some(Arc::new(gate)))
        .with_secret_store(Arc::new(anseo_core::InMemoryStore::new()))
        .with_analytics_agent(Arc::new(agent))
        .with_billing_client(Some(billing_client(&stripe)));
    let api = router(state.clone());

    // ---- real rows for all three projects -----------------------------------
    for (tenant, on, tag, key, bearer) in [
        (&tenant_a, &mut a1, "a1", &key_a1, &bearer_a),
        (&tenant_a2, &mut a2, "a2", &key_a2, &bearer_a),
        (&tenant_b, &mut b1, "b1", &key_b1, &bearer_b),
    ] {
        let org = tenant.org;
        set_site_url(&admin, on.project, &format!("https://{}", on.domain)).await;
        seed_named_prompt(&admin, org, on, &format!("seed-{tag}")).await;
        seed_schedule(&admin, org, on, &format!("nightly-{tag}")).await;
        seed_recommendation(&admin, org, on).await;
        seed_run(&admin, org, on.project, &format!("ran-{tag}")).await;
        on.rule = format!("rule-{tag}");
        let rule = json!({"name": on.rule, "on": "x > 1", "target": "*", "channels": []});
        let brand = on.brand.clone();
        let brand = Some(brand.as_str());
        let (status, text) =
            call_with_key(&api, "POST", "/v1/alert-rules", key, brand, Some(rule)).await;
        assert_eq!(status, StatusCode::OK, "seed rule: {text}");
        on.consent = sqlx::query_scalar(
            "INSERT INTO benchmark_consent (id, project_id, event, tier, terms_version, org_id) \
             VALUES (gen_random_uuid(), $1, 'optin', 'brand_visibility', 'v1', $2) RETURNING id",
        )
        .bind(on.project)
        .bind(org)
        .fetch_one(&admin)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO audit_runs (id, org_id, project_id, target, overall_score, \
             pages_crawled, report) \
             VALUES (gen_random_uuid(), $1, $2, 'https://example.com', 50, 1, '{}')",
        )
        .bind(org)
        .bind(brand_uuid(on.project))
        .execute(&admin)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO crawler_events (project_id, ts, bot_id, path, status, \
             source_adapter, raw_event_id, privacy_mode) \
             VALUES ($1, now(), 'bot', '/', 200, 'test', $2, 'raw')",
        )
        .bind(brand_uuid(on.project))
        .bind(format!("event-{tag}"))
        .execute(&admin)
        .await
        .unwrap();
        seed_dashboard(&api, key, on).await;
        seed_share_link(&api, bearer, on).await;
        // a1's runs must keep using the mock provider, so it gets no key here.
        if tag != "a1" {
            let uri = format!("/v1/projects/{}/providers/byo-key", brand_uuid(on.project));
            let body = Some(provider_key_body());
            let (status, text) = call(&api, "POST", &uri, bearer, brand, body).await;
            assert_eq!(status, StatusCode::CREATED, "seed provider key: {text}");
        }
    }
    let byok = json!({"base_url": model_url, "api_key": "sk-byok-test-abcdefgh", "model": "m"});
    let byok_uri = "/v1/analytics/byok";
    let (status, text) = call(&api, "POST", byok_uri, &bearer_b, None, Some(byok.clone())).await;
    assert!(status.is_success(), "seed B analytics key: {status} {text}");

    // ---- a1's sealed contribution and the verified domain it resolves to ----
    let verification = "verification-token-a1";
    let kek = &test_env().sealed_kek;
    let payload = anseo_benchmark::Redactor::new(kek, anseo_benchmark::TERMS_VERSION)
        .redact(anseo_benchmark::RawPromptRun {
            project_id: a1.project.to_string(),
            prompt_slug: "seed-a1".into(),
            provider: "openai".into(),
            model: "gpt-4o".into(),
            observed_at: chrono::Utc::now(),
            observed_rank: Some(1),
            citation_domains: vec!["docs.example.com".into()],
            brand_name: a1.brand.clone(),
            raw_response_text: String::new(),
            api_key_used: String::new(),
            ip_address: String::new(),
        })
        .unwrap();
    let fixed = Fixed {
        sealed: serde_json::to_value(kek.seal_identified(&payload, verification).unwrap()).unwrap(),
        model_url,
    };
    sqlx::query(
        "INSERT INTO entities (domain, display_name, role, claim_status) \
         VALUES ($1, 'A1', 'brand', 'verified')",
    )
    .bind(&a1.domain)
    .execute(&admin)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO verification_attempts (domain, token_hash, method, status, expires_at, \
         used_at) VALUES ($1, $2, 'dns_txt', 'verified', now() + interval '1 day', now())",
    )
    .bind(&a1.domain)
    .bind(anseo_storage::repositories::verification::hash_token(
        verification,
    ))
    .execute(&admin)
    .await
    .unwrap();

    // ---- what must never change ----------------------------------------------
    let mut markers = vec![tenant_b.org.to_string()];
    for on in [&a2, &b1] {
        markers.extend([
            brand_uuid(on.project).to_string(),
            on.project.to_string(),
            on.schedule.to_string(),
            on.recommendation.to_string(),
            on.dashboard.clone(),
            on.widget.clone(),
            on.link.clone(),
            on.consent.to_string(),
            on.domain.clone(),
        ]);
    }
    let initial = rows_mentioning(&admin, &markers).await;
    let seeded = |table: &str, id: &str| {
        initial
            .iter()
            .any(|(t, row)| t == table && row.contains(id))
    };
    for on in [&a2, &b1] {
        let project = brand_uuid(on.project).to_string();
        for table in [
            "prompts",
            "schedules",
            "alert_rules",
            "recommendations",
            "org_provider_keys",
            "benchmark_consent",
            "audit_runs",
            "crawler_events",
            "api_keys",
        ] {
            assert!(seeded(table, &project), "{}: no row in {table}", on.brand);
        }
        assert!(seeded("projects", &on.domain), "{}: projects", on.brand);
        assert!(seeded("dashboard_widgets", &on.dashboard), "{}", on.brand);
        assert!(seeded("dashboard_share_links", &on.link), "{}", on.brand);
        assert!(seeded("custom_dashboards", &on.dashboard), "{}", on.brand);
    }
    let org_b = tenant_b.org.to_string();
    for table in ["prompt_runs", "analytics_llm_configs"] {
        assert!(seeded(table, &org_b), "B: no row in {table}");
    }

    // ---- every mounted write route a tenant credential can reach -------------
    let probe_router = route_table::probe_router(router(state));
    let mut mounted = route_table::load_route_table();
    for (method, path) in mounted.clone() {
        let alias = format!("/api{path}");
        if route_table::is_routed(route_table::probe(&probe_router, &method, &alias).await) {
            mounted.insert((method, alias));
        }
    }
    let mut expected = std::collections::BTreeMap::new();
    for (method, path) in &mounted {
        if !["POST", "PUT", "PATCH", "DELETE"].contains(&method.as_str()) {
            continue;
        }
        let rule = route_rule(&method.parse().unwrap(), path)
            .unwrap_or_else(|| panic!("{method} {path} has no access rule"));
        if matches!(
            rule.access,
            Access::Tenant(_) | Access::UsersOnly(_) | Access::KeysOnly(_)
        ) {
            expected.insert((method.clone(), path.clone()), rule);
        }
    }

    let archive = "/v1/projects/:id/archive";
    let mut n = 0_u32;
    let mut refusals = 0_u32;
    let mut exercised = std::collections::BTreeSet::new();
    for ((method, route), rule) in &expected {
        let method = method.as_str();
        let plain = route.strip_prefix("/api").unwrap_or(route);
        let organization_wide = rule.project == ProjectSource::Organization;
        let (user_allowed, key_allowed) = match rule.access {
            Access::Tenant(cap) => (true, cap.is_none_or(|c| role_permits("operator", c))),
            Access::UsersOnly(_) => (true, false),
            Access::KeysOnly(_) => (false, true),
            _ => unreachable!(),
        };

        // ---- positive control, on fresh a1 resources -------------------------
        for as_key in [false, true] {
            let allowed = if as_key { key_allowed } else { user_allowed };
            // Archiving a1 would hide later refusals, so it runs last.
            if !allowed || plain == archive {
                continue;
            }
            n += 1;
            let mut own = a1.clone();
            let org = tenant_a.org;
            if plain.starts_with("/v1/prompts/:id") {
                seed_named_prompt(&admin, org, &mut own, &format!("fresh-{n}")).await;
            }
            if plain.starts_with("/v1/schedules/:id") {
                seed_schedule(&admin, org, &mut own, &format!("fresh-{n}")).await;
            }
            if plain.starts_with("/v1/recommendations/:id") {
                seed_recommendation(&admin, org, &mut own).await;
            }
            if plain.starts_with("/v1/alert-rules/:name") {
                own.rule = format!("fresh-{n}");
                let rule = json!({"name": own.rule, "on": "x > 1", "target": "*", "channels": []});
                let brand = Some(own.brand.as_str());
                let (status, text) =
                    call_with_key(&api, "POST", "/v1/alert-rules", &key_a1, brand, Some(rule))
                        .await;
                assert_eq!(status, StatusCode::OK, "{text}");
            }
            if plain.starts_with("/v1/dashboards/:id") {
                seed_dashboard(&api, &key_a1, &mut own).await;
                if plain.ends_with(":link_id") {
                    seed_share_link(&api, &bearer_a, &mut own).await;
                }
            }
            if method == "DELETE" && plain.ends_with("/providers/byo-key") {
                let uri = format!("/v1/projects/{}/providers/byo-key", brand_uuid(own.project));
                let body = Some(provider_key_body());
                let (status, text) = call(&api, "POST", &uri, &bearer_a, None, body).await;
                assert_eq!(status, StatusCode::CREATED, "{text}");
            }
            if plain.starts_with("/v1/analytics/byok")
                && (method == "DELETE" || plain.ends_with("use-managed-default"))
            {
                let body = Some(byok.clone());
                let (status, text) = call(&api, "POST", byok_uri, &bearer_a, None, body).await;
                assert!(status.is_success(), "{status} {text}");
            }
            for (uri, body) in write_calls(&fixed, method, route, &own, &own, &own, !as_key, n) {
                let brand = Some(own.brand.as_str());
                let (status, text) = if as_key {
                    call_with_key(&api, method, &uri, &key_a1, brand, body).await
                } else {
                    call(&api, method, &uri, &bearer_a, brand, body).await
                };
                let context = format!(
                    "positive control ({}) {method} {uri}: {status} {text}",
                    if as_key { "a1 key" } else { "owner A" }
                );
                match plain {
                    // Hosted audits fetch only public addresses.
                    "/v1/audit" => {
                        assert_eq!(status, StatusCode::BAD_REQUEST, "{context}");
                        assert!(text.contains("invalid_target"), "{context}");
                    }
                    // The open build answers every evaluation with 402.
                    "/v1/brands/:brand_id/accuracy/evaluate" => {
                        assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{context}");
                    }
                    _ => assert!(status.is_success(), "{context}"),
                }
            }
            if plain.ends_with("/providers/byo-key") {
                sqlx::query("DELETE FROM org_provider_keys WHERE project_id = $1")
                    .bind(brand_uuid(own.project))
                    .execute(&admin)
                    .await
                    .unwrap();
            }
        }

        // ---- refusals: nothing of B or a2 may change --------------------------
        n += 1;
        let before = rows_mentioning(&admin, &markers).await;
        let calls = |path: &Holdings, body: &Holdings| {
            write_calls(&fixed, method, route, &a1, path, body, true, n)
        };
        let own_calls = calls(&a1, &a1);
        let attacks = [
            ("owner A -> org B", false, &b1),
            ("a1 key -> org B", true, &b1),
            ("a1 key -> sibling a2", true, &a2),
        ];
        for (who, as_key, foreign) in attacks {
            let mut tries: Vec<Attempt> = Vec::new();
            let refused = vec![403, 404];
            // An organization-wide route ignores a signed-in user's project
            // header; that case is checked separately below.
            if as_key || !organization_wide {
                for (uri, body) in calls(foreign, foreign) {
                    tries.push((uri, body, Some(&foreign.brand), refused.clone()));
                }
            }
            // The caller's own project selected, foreign ids in path or body.
            // A schedule names prompts by text and resolves them in its own
            // project, so a foreign name there is not a reference.
            let header = (!as_key).then_some(a1.brand.as_str());
            if !organization_wide && plain != "/v1/schedules" {
                let mut smuggled = calls(foreign, foreign);
                if plain.starts_with("/v1/dashboards/:id") {
                    // Own dashboard, foreign widget, link, brand or domain.
                    let mut mixed = a1.clone();
                    mixed.widget = foreign.widget.clone();
                    mixed.link = foreign.link.clone();
                    smuggled.extend(calls(&mixed, foreign));
                    smuggled.extend(calls(&a1, foreign));
                }
                for (uri, body) in smuggled {
                    if own_calls.contains(&(uri.clone(), body.clone())) {
                        continue;
                    }
                    let accepted = match plain {
                        // a1 has runs, so it cannot take another name.
                        "/v1/setup/brand" => vec![403, 409],
                        // Prompt slugs resolve inside the caller's project.
                        "/v1/ingest/run" if as_key => vec![422],
                        // A widget that is not on the dashboard.
                        "/v1/dashboards/:id/layout" => vec![400, 403, 404],
                        _ => refused.clone(),
                    };
                    tries.push((uri, body, header, accepted));
                }
            }
            for (uri, body, header, accepted) in tries {
                let (status, text) = if as_key {
                    call_with_key(&api, method, &uri, &key_a1, header, body.clone()).await
                } else {
                    call(&api, method, &uri, &bearer_a, header, body.clone()).await
                };
                assert!(
                    accepted.contains(&status.as_u16()),
                    "{who}: {method} {uri} header={header:?} body={body:?}: {status} {text}"
                );
                refusals += 1;
            }
        }
        // A token naming an organization the user does not belong to.
        for (uri, body) in &own_calls {
            let brand = Some(a1.brand.as_str());
            let (status, text) = call(&api, method, uri, &bearer_a_as_b, brand, body.clone()).await;
            assert_eq!(
                status,
                StatusCode::FORBIDDEN,
                "A's user with an org B token: {method} {uri}: {text}"
            );
            refusals += 1;
        }
        // Organization-wide routes name no project: B's header changes nothing,
        // and B's brand name cannot be taken.
        if organization_wide && user_allowed {
            if plain.starts_with("/v1/analytics/byok")
                && (method == "DELETE" || plain.ends_with("use-managed-default"))
            {
                let body = Some(byok.clone());
                let (status, text) = call(&api, "POST", byok_uri, &bearer_a, None, body).await;
                assert!(status.is_success(), "{status} {text}");
            }
            for (uri, body) in calls(&a1, &b1) {
                let brand = Some(b1.brand.as_str());
                let (status, text) = call(&api, method, &uri, &bearer_a, brand, body).await;
                if plain == "/v1/projects" {
                    assert_eq!(status, StatusCode::CONFLICT, "{method} {uri}: {text}");
                } else {
                    assert!(status.is_success(), "{method} {uri}: {status} {text}");
                }
            }
        }
        let after = rows_mentioning(&admin, &markers).await;
        assert_unchanged(&before, &after, &format!("{method} {route}"));
        exercised.insert((method.to_string(), route.clone()));
    }

    // ---- atomic consent ownership at the repo layer & self-host unchanged -----
    {
        let storage = anseo_storage::Storage::from_pool(admin.clone());
        let repo = storage.contributions();
        for bad_consent in [b1.consent, Uuid::new_v4()] {
            let row = anseo_storage::repositories::contributions::IdentifiedContribution {
                project_id: a1.project,
                project_hmac: "hmac-atomic-check".into(),
                consent_record_id: bad_consent,
                verification_token: "tok-atomic-check".into(),
                terms_version: anseo_benchmark::TERMS_VERSION.to_string(),
                entity_domain: a1.domain.clone(),
            };
            assert!(
                repo.insert_for_project_consent(&row)
                    .await
                    .unwrap()
                    .is_none(),
                "atomic insert must refuse foreign/missing consent {bad_consent}"
            );
        }
        // Self-host keeps 70.2 behavior: missing consent hits FK 23503 -> 400 invalid_reference.
        let legacy = router(legacy_state(&admin));
        let (status, text) = call_with_key(
            &legacy,
            "POST",
            "/v1/benchmark/contributions",
            &key_a1,
            Some(a1.brand.as_str()),
            Some(json!({"sealed": fixed.sealed, "consent_record_id": Uuid::new_v4()})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "self-host: {text}");
        assert!(text.contains("invalid_reference"), "self-host: {text}");
    }

    // ---- the archive positive control, last -----------------------------------
    let uri = format!("/v1/projects/{}/archive", a1.project);
    let (status, text) = call(&api, "POST", &uri, &bearer_a, None, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{text}");

    assert_eq!(
        exercised,
        expected.keys().cloned().collect(),
        "write routes not exercised"
    );
    let last = rows_mentioning(&admin, &markers).await;
    assert_unchanged(&initial, &last, "whole test");
    assert_eq!(residual_app_org(&pool).await, "");
    println!(
        "exercised {} write routes with {refusals} refused requests; {} protected rows unchanged",
        exercised.len(),
        initial.len()
    );
    for (method, route) in &exercised {
        println!("  {method} {route}");
    }
}
