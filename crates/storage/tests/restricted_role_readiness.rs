//! Story 70.5 — tenant views, boot lookups and the go-live check under a
//! restricted runtime role.

#[path = "support/restricted.rs"]
mod restricted;

use anseo_core::ProjectId;
use anseo_storage::tenant::with_org;
use anseo_storage::Storage;
use restricted::{login_role, runtime_role, tenant, Role};
use sqlx::migrate::Migrator;
use sqlx::{Executor, PgPool};
use uuid::Uuid;

const VIEW_SECURITY: i64 = 20261230170000;
const BOOT_LOOKUPS: i64 = 20261230171000;
const FUNCTIONS: [&str; 3] = [
    "public.boot_active_api_key_count(uuid)",
    "public.boot_single_brand()",
    "public.resolve_org_by_stripe_customer(text)",
];

fn migrator_through(version: i64) -> Migrator {
    let mut migrator = sqlx::migrate!("./migrations");
    migrator.migrations = migrator
        .migrations
        .iter()
        .filter(|m| m.version <= version)
        .cloned()
        .collect::<Vec<_>>()
        .into();
    migrator
}

fn project_id(id: Uuid) -> ProjectId {
    ProjectId(ulid::Ulid::from_bytes(*id.as_bytes()))
}

async fn run(pool: &PgPool, sql: &str) {
    sqlx::raw_sql(sql)
        .execute(pool)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
}

async fn flag(pool: &PgPool, sql: &str) -> bool {
    sqlx::query_scalar(sql)
        .fetch_one(pool)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
}

#[sqlx::test(migrations = false)]
async fn view_migration_removes_earlier_write_grants_and_keeps_select(pool: PgPool) {
    migrator_through(VIEW_SECURITY - 1)
        .run(&pool)
        .await
        .expect("earlier migrations");
    let table_level = login_role(&pool).await;
    let column_level = login_role(&pool).await;
    run(
        &pool,
        &format!(
            "GRANT SELECT, INSERT, UPDATE, DELETE, TRUNCATE ON brands, brand_cost_summary TO {}; \
             GRANT SELECT, UPDATE (name), INSERT (name) ON brands TO {}; \
             GRANT SELECT ON brand_cost_summary TO {}; \
             GRANT INSERT, UPDATE ON brands TO PUBLIC",
            table_level.name, column_level.name, column_level.name
        ),
    )
    .await;

    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .expect("remaining migrations");

    for role in [&table_level, &column_level] {
        for view in ["brands", "brand_cost_summary"] {
            let writes = format!(
                "SELECT has_table_privilege('{r}', '{view}', 'INSERT, UPDATE, DELETE, TRUNCATE') \
                 OR has_any_column_privilege('{r}', '{view}', 'INSERT, UPDATE')",
                r = role.name
            );
            assert!(!flag(&pool, &writes).await, "{view} is still writable");
            let reads = format!(
                "SELECT has_table_privilege('{}', '{view}', 'SELECT')",
                role.name
            );
            assert!(flag(&pool, &reads).await, "{view} lost SELECT");
        }
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn tenant_views_return_only_the_callers_rows(pool: PgPool) {
    let a = tenant(&pool, "Acme").await;
    let b = tenant(&pool, "Initech").await;
    for t in [&a, &b] {
        let prompt = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO prompts (id, project_id, name, text, org_id) VALUES ($1, $2, 'p', 't', $3)",
        )
        .bind(prompt)
        .bind(t.project)
        .bind(t.org)
        .execute(&pool)
        .await
        .expect("prompt");
        sqlx::query(
            "INSERT INTO prompt_runs (id, prompt_id, provider, provider_model_version, started_at, \
             status, org_id) VALUES (gen_random_uuid(), $1, 'openai', 'm', now(), 'ok', $2)",
        )
        .bind(prompt)
        .bind(t.org)
        .execute(&pool)
        .await
        .expect("run");
    }
    for view in ["brands", "brand_cost_summary"] {
        let invoker = format!(
            "SELECT reloptions @> ARRAY['security_invoker=true'] FROM pg_class \
             WHERE oid = 'public.{view}'::regclass"
        );
        assert!(flag(&pool, &invoker).await, "{view}");
    }

    let role = runtime_role(&pool).await;
    let runtime = role.pool().await;
    let storage = Storage::from_pool(runtime.clone());
    for (own, other) in [(&a, &b), (&b, &a)] {
        for view in ["brands", "brand_cost_summary"] {
            let mut tx = storage.begin_in_org(own.org).await.expect("scope");
            let orgs: Vec<Uuid> = sqlx::query_scalar(&format!("SELECT org_id FROM {view}"))
                .fetch_all(&mut *tx)
                .await
                .expect("view");
            assert_eq!(orgs, [own.org], "{view}");
        }
        let cost = with_org(own.org, storage.cost().org_cost(own.org, None, None, None))
            .await
            .expect("cost");
        assert_eq!(cost.total_runs, 1);
        assert_eq!(cost.by_brand[0].brand_id, own.project);
        // Asking for another organization inside this scope returns nothing.
        let foreign = with_org(
            own.org,
            storage.cost().org_cost(other.org, None, None, None),
        )
        .await
        .expect("foreign cost");
        assert_eq!(foreign.total_runs, 0);
    }
    for view in ["brands", "brand_cost_summary"] {
        for sql in [
            format!("DELETE FROM {view}"),
            format!("UPDATE {view} SET org_id = org_id"),
            format!("TRUNCATE {view}"),
        ] {
            assert!(runtime.execute(sql.as_str()).await.is_err(), "{sql}");
        }
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn boot_lookups_cover_every_organization_and_restore_the_scope(pool: PgPool) {
    let role = runtime_role(&pool).await;
    let storage = Storage::from_pool(role.pool().await);

    assert_eq!(storage.api_keys().boot_count_active(None).await.unwrap(), 0);
    assert!(storage
        .projects()
        .boot_get_single_brand()
        .await
        .unwrap()
        .is_none());

    let a = tenant(&pool, "Acme").await;
    let brand = storage
        .projects()
        .boot_get_single_brand()
        .await
        .unwrap()
        .expect("sole project");
    assert_eq!(
        (brand.id, brand.name.as_str()),
        (project_id(a.project), "Acme")
    );

    let b = tenant(&pool, "Initech").await;
    assert!(storage
        .projects()
        .boot_get_single_brand()
        .await
        .unwrap()
        .is_none());
    let keys = storage.api_keys();
    assert_eq!(keys.boot_count_active(None).await.unwrap(), 2);
    for t in [&a, &b] {
        let count = keys.boot_count_active(Some(project_id(t.project))).await;
        assert_eq!(count.unwrap(), 1);
    }
    assert_eq!(
        keys.boot_count_active(Some(ProjectId::new()))
            .await
            .unwrap(),
        0
    );
    sqlx::query("UPDATE api_keys SET revoked_at = now() WHERE project_id = $1")
        .bind(a.project)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(keys.boot_count_active(None).await.unwrap(), 1);
    sqlx::query("UPDATE projects SET archived_at = now() WHERE id = $1")
        .bind(b.project)
        .execute(&pool)
        .await
        .unwrap();
    let brand = storage.projects().boot_get_single_brand().await.unwrap();
    assert_eq!(brand.expect("sole active project").name, "Acme");

    // Neither function leaves app.org changed, with or without an earlier scope.
    let runtime = role.pool().await;
    for previous in [Some(a.org.to_string()), None] {
        let mut tx = runtime.begin().await.unwrap();
        if let Some(org) = &previous {
            sqlx::query("SELECT set_config('app.org', $1, true)")
                .bind(org)
                .execute(&mut *tx)
                .await
                .unwrap();
        }
        for call in [
            "SELECT boot_active_api_key_count()",
            "SELECT count(*) FROM boot_single_brand()",
        ] {
            sqlx::query(call).execute(&mut *tx).await.expect(call);
            let now: String =
                sqlx::query_scalar("SELECT COALESCE(current_setting('app.org', true), '')")
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap();
            assert_eq!(now, previous.clone().unwrap_or_default(), "{call}");
        }
    }
}

#[sqlx::test(migrations = false)]
async fn boot_lookups_are_narrowly_granted(pool: PgPool) {
    migrator_through(BOOT_LOOKUPS - 1)
        .run(&pool)
        .await
        .expect("earlier migrations");
    // One role with the runtime reads when the migration runs, one without.
    let existing = login_role(&pool).await;
    let partial = login_role(&pool).await;
    run(
        &pool,
        &format!(
            "GRANT SELECT ON organizations, projects, api_keys TO {}; \
             GRANT SELECT ON organizations, projects TO {}",
            existing.name, partial.name
        ),
    )
    .await;
    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .expect("remaining migrations");

    for function in &FUNCTIONS[..2] {
        for (role, expected) in [(&existing, true), (&partial, false)] {
            let sql = format!(
                "SELECT has_function_privilege('{}', '{function}', 'EXECUTE')",
                role.name
            );
            assert_eq!(flag(&pool, &sql).await, expected, "{function}");
        }
        let (definer, config, public, result): (bool, Vec<String>, bool, String) = sqlx::query_as(
            "SELECT p.prosecdef, p.proconfig, \
             EXISTS (SELECT 1 FROM aclexplode(COALESCE(p.proacl, acldefault('f', p.proowner))) a \
                     WHERE a.grantee = 0), \
             pg_get_function_result(p.oid) \
             FROM pg_proc p WHERE p.oid = $1::regprocedure",
        )
        .bind(function)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(!definer, "{function}");
        assert!(!public, "{function}");
        assert_eq!(config, ["search_path=pg_catalog, public"], "{function}");
        // Only a count or the brand columns: no key hash, prefix or name.
        let expected = if function.contains("count") {
            "bigint"
        } else {
            "TABLE(id uuid, name text, variants text[], competitors jsonb, site_url text)"
        };
        assert_eq!(result, expected);
    }
}

/// The 66.5 shape: a non-bypassing migration role owns every object.
#[sqlx::test(migrations = false)]
async fn a_non_superuser_migration_role_yields_a_ready_database(pool: PgPool) {
    let migrator = login_role(&pool).await;
    run(
        &pool,
        &format!("GRANT USAGE, CREATE ON SCHEMA public TO {}", migrator.name),
    )
    .await;
    let owner = migrator.pool().await;
    sqlx::migrate!("./migrations")
        .run(&owner)
        .await
        .expect("migrate as a non-superuser");

    let role = login_role(&pool).await;
    run(
        &owner,
        &restricted::PROVISION.replace("__ROLE__", &role.name),
    )
    .await;
    check(&role).expect("ready");

    let a = tenant(&pool, "Acme").await;
    tenant(&pool, "Initech").await;
    let storage = Storage::from_pool(role.pool().await);
    assert_eq!(storage.api_keys().boot_count_active(None).await.unwrap(), 2);
    let count = storage
        .api_keys()
        .boot_count_active(Some(project_id(a.project)))
        .await;
    assert_eq!(count.unwrap(), 1);
    owner.close().await;
}

/// The reason the boot lookups are SECURITY INVOKER: FORCE ROW LEVEL SECURITY
/// also binds a table owner that is NOSUPERUSER NOBYPASSRLS.
#[sqlx::test(migrations = false)]
async fn security_definer_cannot_cross_organizations_for_a_non_bypassing_owner(pool: PgPool) {
    let owner = login_role(&pool).await;
    let caller = login_role(&pool).await;
    let (owner_name, caller_name) = (&owner.name, &caller.name);
    run(
        &pool,
        &format!("CREATE SCHEMA proof AUTHORIZATION {owner_name}; GRANT USAGE ON SCHEMA proof TO {caller_name}"),
    )
    .await;
    let owner_pool = owner.pool().await;
    run(
        &owner_pool,
        &format!(
            "CREATE TABLE proof.keys (org_id uuid NOT NULL); \
             INSERT INTO proof.keys VALUES \
               ('00000000-0000-0000-0000-00000000000a'), ('00000000-0000-0000-0000-00000000000b'); \
             ALTER TABLE proof.keys ENABLE ROW LEVEL SECURITY; \
             ALTER TABLE proof.keys FORCE ROW LEVEL SECURITY; \
             CREATE POLICY tenant ON proof.keys \
               USING (org_id = NULLIF(current_setting('app.org', true), '')::uuid); \
             CREATE FUNCTION proof.definer_count() RETURNS bigint LANGUAGE sql SECURITY DEFINER \
               SET search_path = pg_catalog AS 'SELECT count(*) FROM proof.keys'; \
             CREATE FUNCTION proof.invoker_count() RETURNS bigint LANGUAGE plpgsql AS $$ \
             DECLARE candidate uuid; total bigint := 0; \
             BEGIN \
               FOREACH candidate IN ARRAY ARRAY['00000000-0000-0000-0000-00000000000a', \
                 '00000000-0000-0000-0000-00000000000b']::uuid[] LOOP \
                 PERFORM set_config('app.org', candidate::text, true); \
                 total := total + (SELECT count(*) FROM proof.keys); \
               END LOOP; \
               RETURN total; \
             END $$; \
             GRANT SELECT ON proof.keys TO {caller_name}"
        ),
    )
    .await;
    let caller_pool = caller.pool().await;
    let definer: i64 = sqlx::query_scalar("SELECT proof.definer_count()")
        .fetch_one(&caller_pool)
        .await
        .unwrap();
    let invoker: i64 = sqlx::query_scalar("SELECT proof.invoker_count()")
        .fetch_one(&caller_pool)
        .await
        .unwrap();
    assert_eq!((definer, invoker), (0, 2));
    owner_pool.close().await;
    caller_pool.close().await;
    run(&pool, "DROP SCHEMA proof CASCADE").await;
}

/// Run `scripts/check-restricted-role-readiness.sh`; `Err` holds its output.
fn check(role: &Role) -> Result<(), String> {
    let script = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/check-restricted-role-readiness.sh"
    );
    let output = std::process::Command::new("bash")
        .args([script, &role.name])
        .env_remove("PGHOST")
        .env("DATABASE_URL", role.admin_url())
        .output()
        .expect("run the check script (psql must be on PATH)");
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    if output.status.success() {
        assert!(text.contains("PASS"), "{text}");
        Ok(())
    } else {
        Err(text)
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn go_live_check_passes_and_names_each_failure(pool: PgPool) {
    let role = runtime_role(&pool).await;
    let bypass = login_role(&pool).await;
    let (rt, other) = (role.name.clone(), bypass.name.clone());
    run(&pool, &format!("ALTER ROLE {other} BYPASSRLS")).await;
    check(&role).expect("a correct database passes");

    let mut cases: Vec<(String, String, &str)> = vec![
        (
            "ALTER VIEW brands RESET (security_invoker)".into(),
            "ALTER VIEW brands SET (security_invoker = true)".into(),
            "tenant_views_security_invoker",
        ),
        (
            "ALTER VIEW brand_cost_summary SET (security_invoker = false)".into(),
            "ALTER VIEW brand_cost_summary SET (security_invoker = true)".into(),
            "tenant_views_security_invoker",
        ),
        (
            "CREATE VIEW leak AS SELECT name FROM projects".into(),
            "DROP VIEW leak".into(),
            "all_tenant_views_security_invoker",
        ),
        (
            "CREATE VIEW inner_leak AS SELECT name FROM projects; \
             CREATE VIEW outer_leak WITH (security_invoker = true) AS SELECT name FROM inner_leak"
                .into(),
            "DROP VIEW outer_leak; DROP VIEW inner_leak".into(),
            "all_tenant_views_security_invoker",
        ),
        (
            "CREATE MATERIALIZED VIEW copy AS SELECT name FROM brands".into(),
            "DROP MATERIALIZED VIEW copy".into(),
            "all_tenant_views_security_invoker",
        ),
        (
            format!("GRANT DELETE ON brands TO {rt}"),
            format!("REVOKE DELETE ON brands FROM {rt}"),
            "runtime_role_no_view_writes",
        ),
        (
            format!("GRANT UPDATE (name) ON brands TO {rt}"),
            format!("REVOKE UPDATE (name) ON brands FROM {rt}"),
            "runtime_role_no_view_writes",
        ),
        (
            format!("ALTER ROLE {rt} SUPERUSER"),
            format!("ALTER ROLE {rt} NOSUPERUSER"),
            "runtime_role_attributes",
        ),
        (
            format!("ALTER ROLE {rt} BYPASSRLS"),
            format!("ALTER ROLE {rt} NOBYPASSRLS"),
            "runtime_role_attributes",
        ),
        (
            format!("GRANT {other} TO {rt}"),
            format!("REVOKE {other} FROM {rt}"),
            "runtime_role_membership",
        ),
        (
            format!("CREATE TABLE owned (x int); ALTER TABLE owned OWNER TO {rt}"),
            "DROP TABLE owned".into(),
            "runtime_role_owns_nothing",
        ),
        (
            format!("GRANT CREATE ON SCHEMA public TO {rt}"),
            format!("REVOKE CREATE ON SCHEMA public FROM {rt}"),
            "runtime_role_no_schema_create",
        ),
        (
            format!("GRANT INSERT ON _sqlx_migrations TO {rt}"),
            format!("REVOKE INSERT ON _sqlx_migrations FROM {rt}"),
            "runtime_role_no_ledger_writes",
        ),
    ];
    for function in FUNCTIONS {
        cases.push((
            format!("GRANT EXECUTE ON FUNCTION {function} TO PUBLIC"),
            format!("REVOKE EXECUTE ON FUNCTION {function} FROM PUBLIC"),
            "public_no_execute",
        ));
        cases.push((
            format!("REVOKE EXECUTE ON FUNCTION {function} FROM {rt}"),
            format!("GRANT EXECUTE ON FUNCTION {function} TO {rt}"),
            "runtime_role_execute",
        ));
    }
    for (apply, revert, name) in cases {
        run(&pool, &apply).await;
        let failure = check(&role).expect_err(&apply);
        assert!(
            failure.contains(&format!("check failed: {name}")),
            "{apply}: {failure}"
        );
        run(&pool, &revert).await;
    }
    check(&role).expect("passes again once every change is reverted");
}
