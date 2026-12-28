//! Story 66.1 AC2–AC5 — WorkOS identity mapping, roles, tenant isolation on a
//! shared pooled connection, and the retired legacy routes.
//!
//! Requests run against a pool of ONE connection that acts as a NOSUPERUSER
//! NOBYPASSRLS role, so row security is what separates the organizations.

use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anseo_api::boot::db_role_readiness;
use anseo_api::middleware::workos_auth::{is_known_role, role_permits, AccessTokenVerifier};
use anseo_api::{router, AppState, AuthProvider};
use anseo_authn::{WorkOsConfig, WorkOsTokenVerifier};
use anseo_authz::matrix::{is_allowed, Capability, Role, ALL_CAPABILITIES};
use anseo_core::{project_id_for_name, ProjectId, PromptId};
use anseo_storage::models::{ProjectRow, PromptRow};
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

const APP_ROLE: &str = "rls_workos_app";
const ISSUER: &str = "https://auth.example.test";
const CLIENT_ID: &str = "client_test";

fn rsa_key() -> &'static RsaPrivateKey {
    static KEY: OnceLock<RsaPrivateKey> = OnceLock::new();
    KEY.get_or_init(|| RsaPrivateKey::new(&mut rand::thread_rng(), 2048).expect("rsa key"))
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
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {bearer}"))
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
    assert!(
        unscoped.map(|rows| rows.is_empty()).unwrap_or(true),
        "no tenant scope, no rows"
    );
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

    // Routes outside the table are closed to access tokens.
    for (method, uri) in [
        ("GET", "/v1/setup/status"),
        ("POST", "/v1/prompt-runs"),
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
