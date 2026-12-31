//! Story 70.5 — the real `anseo-api` binary boots as a LOGIN NOSUPERUSER
//! NOBYPASSRLS role when no API key belongs to the default organization.

#[path = "../../../crates/storage/tests/support/restricted.rs"]
mod restricted;

use std::time::{Duration, Instant};

use restricted::{free_port, migration_role, runtime_role, tenant, Binary, Tenant};
use sqlx::PgPool;

const API: &str = env!("CARGO_BIN_EXE_anseo-api");
const NO_KEYS: &str = "no active API keys exist for this project";

fn ulid(project: uuid::Uuid) -> String {
    anseo_core::ProjectId(ulid::Ulid::from_bytes(*project.as_bytes())).to_string()
}

fn spawn(url: &str, bind: &str, extra: &[(&str, &str)]) -> Binary {
    let mut env = vec![("DATABASE_URL", url), ("ANSEO_API_BIND", bind)];
    env.extend_from_slice(extra);
    Binary::spawn(API, &[], &env)
}

/// `/healthz` status, once the server answers.
async fn healthz(server: &mut Binary, port: u16, key: Option<&str>) -> u16 {
    let url = format!("http://127.0.0.1:{port}/healthz");
    let client = reqwest::Client::new();
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let mut request = client.get(&url);
        if let Some(key) = key {
            request = request.header("X-Anseo-API-Key", key);
        }
        if let Ok(response) = request.send().await {
            return response.status().as_u16();
        }
        assert!(server.exit().is_none(), "exited:\n{}", server.log());
        assert!(Instant::now() < deadline, "no answer:\n{}", server.log());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn serves_both(url: &str, tenants: &[&Tenant], extra: &[(&str, &str)]) -> String {
    let port = free_port();
    let mut env = vec![("ANSEO_ENV", "production")];
    env.extend_from_slice(extra);
    let mut server = spawn(url, &format!("0.0.0.0:{port}"), &env);
    assert_eq!(healthz(&mut server, port, None).await, 401);
    for t in tenants {
        assert_eq!(healthz(&mut server, port, Some(&t.key)).await, 200);
    }
    assert!(server.exit().is_none());
    let log = server.log();
    assert!(!log.contains("permission denied"), "{log}");
    assert!(!log.contains("service.db_role_bypasses_rls"), "{log}");
    log
}

fn refused(url: &str, extra: &[(&str, &str)]) -> String {
    let mut server = spawn(url, &format!("0.0.0.0:{}", free_port()), extra);
    let status = server.wait();
    let log = server.log();
    assert!(!status.success(), "{log}");
    log
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn boots_with_no_default_organization_keys(pool: PgPool) {
    let a = tenant(&pool, "Acme").await;
    let b = tenant(&pool, "Initech").await;
    let role = runtime_role(&pool).await;
    let url = role.url();

    serves_both(&url, &[&a, &b], &[("ANSEO_PROJECT_ID", &ulid(a.project))]).await;
    serves_both(&url, &[&a, &b], &[]).await;
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn bind_guard_keeps_its_meaning(pool: PgPool) {
    let role = runtime_role(&pool).await;
    let url = role.url();

    // No organization holds any key.
    let log = refused(&url, &[]);
    assert!(log.contains(NO_KEYS), "{log}");

    // Loopback still starts with zero keys.
    let port = free_port();
    let mut server = spawn(&url, &format!("127.0.0.1:{port}"), &[]);
    assert_eq!(healthz(&mut server, port, None).await, 401);
    drop(server);

    // Keys elsewhere do not unlock a configured project that has none.
    let a = tenant(&pool, "Acme").await;
    tenant(&pool, "Initech").await;
    let log = refused(&url, &[("ANSEO_PROJECT_ID", &ulid(uuid::Uuid::new_v4()))]);
    assert!(log.contains(NO_KEYS), "{log}");

    let log = refused(
        &url,
        &[
            ("ANSEO_PROJECT_ID", &ulid(a.project)),
            ("ANSEO_TEST_MODE", "1"),
        ],
    );
    assert!(log.contains("ANSEO_TEST_MODE=1"), "{log}");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn brand_overlay_uses_the_sole_project_of_any_organization(pool: PgPool) {
    let a = tenant(&pool, "Acme Overlay").await;
    let role = runtime_role(&pool).await;

    // The restricted role and a bypassing role see the same stored brand.
    for url in [role.url(), role.admin_url().to_string()] {
        let port = free_port();
        let mut server = spawn(&url, &format!("0.0.0.0:{port}"), &[]);
        // The key belongs to another project id than the brand name derives,
        // so the guard refuses in both cases unless the ids agree.
        let status = server.wait();
        let log = server.log();
        assert!(!status.success(), "{log}");
        assert!(log.contains("service.brand_db_authoritative"), "{log}");
        assert!(log.contains("Acme Overlay"), "{log}");
        assert!(log.contains(NO_KEYS), "{log}");
    }

    // With the project id derived from the brand, as the product creates it.
    let derived = uuid::Uuid::from_bytes(
        anseo_core::project_id_for_name("Acme Overlay")
            .into_ulid()
            .to_bytes(),
    );
    sqlx::query("DELETE FROM api_keys")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE projects SET id = $1 WHERE id = $2")
        .bind(derived)
        .bind(a.project)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO api_keys (id, project_id, name, sha256_hash, prefix, org_id) \
         VALUES (gen_random_uuid(), $1, 'test', encode(sha256(convert_to($2, 'UTF8')), 'hex'), \
         substr($2, 6, 8), $3)",
    )
    .bind(derived)
    .bind(&a.key)
    .bind(a.org)
    .execute(&pool)
    .await
    .unwrap();
    let log = serves_both(&role.url(), &[&a], &[]).await;
    assert!(log.contains("service.brand_db_authoritative"), "{log}");
}

/// The production auth setup. Nothing is fetched at boot with the issuer and
/// key set URL configured.
#[cfg(feature = "workos")]
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn boots_in_workos_mode_as_the_restricted_role(pool: PgPool) {
    let a = tenant(&pool, "Acme").await;
    let b = tenant(&pool, "Initech").await;
    let role = runtime_role(&pool).await;
    let workos = [
        ("ANSEO_AUTH_PROVIDER", "workos"),
        ("WORKOS_CLIENT_ID", "client_test"),
        ("WORKOS_ISSUER", "https://auth.example.test"),
        ("WORKOS_JWKS_URL", "https://auth.example.test/jwks"),
        ("RESEND_API_KEY", "re_test"),
        ("ANSEO_MAIL_FROM", "from@example.test"),
        ("ANSEO_MAIL_REPLY_TO", "reply@example.test"),
    ];
    serves_both(&role.url(), &[&a, &b], &workos).await;
    let mut with_project = workos.to_vec();
    let project = ulid(a.project);
    with_project.push(("ANSEO_PROJECT_ID", &project));
    serves_both(&role.url(), &[&a, &b], &with_project).await;
}

/// A bypassing role (self-host) seeds the bootstrap project and key as before.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn self_host_bootstrap_seeding_is_unchanged(pool: PgPool) {
    let url = restricted::database_url(&pool);
    let port = free_port();
    let key = format!("anseo_{}", "A".repeat(32));
    let mut server = spawn(
        &url,
        &format!("0.0.0.0:{port}"),
        &[("ANSEO_BOOTSTRAP_API_KEY", &key)],
    );
    assert_eq!(healthz(&mut server, port, Some(&key)).await, 200);
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT k.name FROM api_keys k JOIN organizations o ON o.id = k.org_id \
         WHERE o.slug = 'default'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(names, ["bootstrap"]);
}

/// A self-host role that owns the tables but is not a superuser keeps the boot
/// it had before the lookups existed: brand, key count and seeding all look at
/// the default organization.
#[sqlx::test(migrations = false)]
async fn a_table_owner_keeps_the_self_host_boot(pool: PgPool) {
    let owner = migration_role(&pool).await;
    let url = owner.url();
    let schema = owner.pool().await;
    sqlx::migrate!("../../crates/storage/migrations")
        .run(&schema)
        .await
        .expect("migrate");
    schema.close().await;
    tenant(&pool, "Acme").await;
    tenant(&pool, "Initech").await;

    // Keys of other organizations do not open a non-loopback bind.
    let log = refused(&url, &[]);
    assert!(log.contains(NO_KEYS), "{log}");
    assert!(!log.contains("service.brand_db_authoritative"), "{log}");

    // They do not stop the bootstrap key from being seeded either.
    let key = format!("anseo_{}", "B".repeat(32));
    let bind = format!("0.0.0.0:{}", free_port());
    let port = bind.rsplit(':').next().unwrap().parse().unwrap();
    let mut server = spawn(&url, &bind, &[("ANSEO_BOOTSTRAP_API_KEY", &key)]);
    assert_eq!(healthz(&mut server, port, Some(&key)).await, 200);
    drop(server);
    let seeded: Vec<String> = sqlx::query_scalar(
        "SELECT k.name FROM api_keys k JOIN organizations o ON o.id = k.org_id \
         WHERE o.slug = 'default'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(seeded, ["bootstrap"]);

    // The default organization's sole project supplies the brand and the key,
    // whatever other organizations hold.
    let project = uuid::Uuid::from_bytes(
        anseo_core::project_id_for_name("Selfhost")
            .into_ulid()
            .to_bytes(),
    );
    sqlx::query("UPDATE projects SET archived_at = now() WHERE org_id = default_org_id()")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO projects (id, name) VALUES ($1, 'Selfhost')")
        .bind(project)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE api_keys SET project_id = $1 WHERE org_id = default_org_id()")
        .bind(project)
        .execute(&pool)
        .await
        .unwrap();
    let port = free_port();
    let mut server = spawn(&url, &format!("0.0.0.0:{port}"), &[]);
    assert_eq!(healthz(&mut server, port, Some(&key)).await, 200);
    let log = server.log();
    assert!(log.contains("service.brand_db_authoritative"), "{log}");
    assert!(log.contains("Selfhost"), "{log}");
}
