//! OSS single-tenant default-org roundtrip test.
//!
//! Validates the self-host single-tenant mode described in
//! `crates/storage/migrations/20260617220000_rls_enable.sql` lines 17-20:
//! a database role carries a session-level `app.org` default set via
//! `ALTER ROLE … SET app.org = '<uuid>'`, which scopes every query on
//! row-level-security-protected tables to the default organisation without
//! requiring per-request `SET LOCAL`.
//!
//! The role used in the test is NOSUPERUSER and NOBYPASSRLS; both attributes
//! are asserted from `pg_roles` before any data assertion is made.
//!
//! # Failure policy (AC4)
//!
//! A failure here means the single-tenant default-org mode does not work on
//! the current schema. Fix the schema; do not weaken the test.
//!
//! # Test design (story 57.9b)
//!
//! | AC | Test name                            |
//! |----|--------------------------------------|
//! | 4  | non_superuser_default_org_roundtrip  |

use sqlx::{Connection, Executor, PgConnection, PgPool, Row};
use uuid::Uuid;

/// Round-trip test: a NOSUPERUSER NOBYPASSRLS role with an `ALTER ROLE SET
/// app.org` default can insert and read a project in the default org. The
/// same role with the GUC cleared sees zero rows.
///
/// The role name is unique per test run so concurrent test executions do not
/// collide on the cluster-level role namespace.
#[sqlx::test(migrations = "./migrations")]
async fn non_superuser_default_org_roundtrip(pool: PgPool) {
    let tag = Uuid::new_v4().simple().to_string();
    let role = format!("oss_default_{tag}");
    let password = "oss_test_pass_57_9b";

    // Seed the default organisation using the superuser pool.
    let default_org: Uuid =
        sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ($1, $1) RETURNING id")
            .bind(format!("oss-default-{tag}"))
            .fetch_one(&pool)
            .await
            .expect("seed default organisation");

    // Create the NOSUPERUSER NOBYPASSRLS role.
    pool.execute(
        format!("CREATE ROLE {role} LOGIN NOSUPERUSER NOBYPASSRLS NOINHERIT PASSWORD '{password}'")
            .as_str(),
    )
    .await
    .expect("create oss role");

    // Grant the role read/write access on all public tables.
    pool.execute(
        format!(
            "GRANT USAGE ON SCHEMA public TO {role}; \
             GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {role}; \
             GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO {role}"
        )
        .as_str(),
    )
    .await
    .expect("grant oss role privileges");

    // Apply the single-tenant default-org configuration as described in
    // rls_enable.sql:17-20: set a role-level app.org default so every
    // connection that logs in as this role automatically scopes to the
    // default organisation without a per-request SET LOCAL.
    pool.execute(format!("ALTER ROLE {role} SET \"app.org\" = '{default_org}'").as_str())
        .await
        .expect("alter role set app.org");

    // Open a fresh connection that logs in as the role, triggering the
    // ALTER ROLE SET defaults.
    let role_opts = (*pool.connect_options())
        .clone()
        .username(&role)
        .password(password);
    let mut role_conn = PgConnection::connect_with(&role_opts)
        .await
        .expect("connect as oss role");

    // --- Assert NOSUPERUSER and NOBYPASSRLS from pg_roles ---
    let row = sqlx::query(
        "SELECT rolsuper::bool, rolbypassrls::bool \
         FROM pg_roles WHERE rolname = current_user",
    )
    .fetch_one(&mut role_conn)
    .await
    .expect("read role attributes from pg_roles");
    assert!(
        !row.get::<bool, _>(0),
        "the default-org role must not be a superuser"
    );
    assert!(
        !row.get::<bool, _>(1),
        "the default-org role must not bypass row security"
    );

    // --- Assert ALTER ROLE SET was applied on the fresh login ---
    let app_org: Option<String> = sqlx::query_scalar("SELECT current_setting('app.org', true)")
        .fetch_one(&mut role_conn)
        .await
        .expect("read app.org after login");
    assert_eq!(
        app_org.as_deref().unwrap_or(""),
        &default_org.to_string(),
        "ALTER ROLE SET app.org must be applied on a fresh login"
    );

    // --- Insert a project through the default org ---
    // The role-level app.org GUC scopes the INSERT without an explicit SET LOCAL.
    sqlx::query(
        "INSERT INTO projects (id, name, competitors, variants, org_id) \
         VALUES (gen_random_uuid(), 'oss-default-test', '[]', '{}', $1)",
    )
    .bind(default_org)
    .execute(&mut role_conn)
    .await
    .expect("insert project through default org");

    // --- Read back: the project is visible ---
    let visible: i64 = sqlx::query_scalar("SELECT count(*) FROM projects")
        .fetch_one(&mut role_conn)
        .await
        .expect("count projects with default org");
    assert_eq!(
        visible, 1,
        "default-org project must be visible when app.org is set to the default org"
    );

    // --- Seed a second org and project (superuser) to prove isolation ---
    let other_org: Uuid =
        sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ($1, $1) RETURNING id")
            .bind(format!("oss-other-{tag}"))
            .fetch_one(&pool)
            .await
            .expect("seed second organisation");
    sqlx::query(
        "INSERT INTO projects (id, name, competitors, variants, org_id) \
         VALUES (gen_random_uuid(), 'oss-other-proj', '[]', '{}', $1)",
    )
    .bind(other_org)
    .execute(&pool)
    .await
    .expect("seed project in second org");

    // The default-org connection still sees exactly one row (its own).
    let still_visible: i64 = sqlx::query_scalar("SELECT count(*) FROM projects")
        .fetch_one(&mut role_conn)
        .await
        .expect("count projects after seeding second org");
    assert_eq!(
        still_visible, 1,
        "default-org connection must not see the second org's project"
    );

    // --- GUC unset: role with no ALTER ROLE default sees zero rows ---
    // Remove the role-level app.org default, then open a fresh connection.
    // On a connection where app.org has never been set, current_setting(…, true)
    // returns NULL; NULL = org_id is false, so every org-scoped table returns
    // zero rows without an error. This is the fail-closed guarantee.
    pool.execute(format!("ALTER ROLE {role} RESET \"app.org\"").as_str())
        .await
        .expect("reset role-level app.org default");

    let mut clean_conn = PgConnection::connect_with(&role_opts)
        .await
        .expect("connect as role after app.org reset");

    let guc_after_reset: Option<String> =
        sqlx::query_scalar("SELECT current_setting('app.org', true)")
            .fetch_one(&mut clean_conn)
            .await
            .expect("read app.org after reset");
    assert!(
        guc_after_reset.is_none() || guc_after_reset.as_deref() == Some(""),
        "after ALTER ROLE RESET, app.org must be NULL or empty on a fresh connection"
    );

    let invisible: i64 = sqlx::query_scalar("SELECT count(*) FROM projects")
        .fetch_one(&mut clean_conn)
        .await
        .expect("count projects with app.org unset");
    assert_eq!(
        invisible, 0,
        "with app.org unset (no ALTER ROLE default) the role must see zero projects"
    );

    // Roles are cluster-wide and outlive the per-test database: drop it.
    role_conn.close().await.expect("close role connection");
    clean_conn.close().await.expect("close reset connection");
    pool.execute(format!("DROP OWNED BY {role}; DROP ROLE {role}").as_str())
        .await
        .expect("drop default-org test role");
}
