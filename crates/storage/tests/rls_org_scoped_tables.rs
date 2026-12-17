//! Row-level security on the organisation-scoped access tables:
//! impersonation_grants, operator_org_roles, brand_grants and org_invites.
//!
//! Every behavioural assertion runs on a dedicated connection that has done
//! SET ROLE to a NOSUPERUSER NOBYPASSRLS role (the sqlx test connection is a
//! superuser, which PostgreSQL exempts from row-level security). Each case is
//! exercised twice:
//!   * as a non-owner role holding ordinary table privileges, and
//!   * as a role that owns the table, which proves FORCE ROW LEVEL SECURITY.
//!
//! The superuser connection is used only to create roles, seed rows and
//! change table ownership; it never makes an assertion about visibility.

use sqlx::{Connection, Executor, PgConnection, PgPool, Row};
use uuid::Uuid;

const APP_ROLE: &str = "rls_scoped_app";
const OWNER_ROLE: &str = "rls_scoped_owner";
const MIGRATION_VERSION: i64 = 20261214210000;
const MIGRATION_SQL: &str = include_str!("../migrations/20261214210000_org_scoped_tables_rls.sql");
const ROLLBACK_SQL: &str = include_str!("../rollback/20261214210000_org_scoped_tables_rls.sql");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Table {
    ImpersonationGrants,
    OperatorOrgRoles,
    BrandGrants,
    OrgInvites,
}

impl Table {
    const ALL: [Table; 4] = [
        Table::ImpersonationGrants,
        Table::OperatorOrgRoles,
        Table::BrandGrants,
        Table::OrgInvites,
    ];

    fn name(self) -> &'static str {
        match self {
            Table::ImpersonationGrants => "impersonation_grants",
            Table::OperatorOrgRoles => "operator_org_roles",
            Table::BrandGrants => "brand_grants",
            Table::OrgInvites => "org_invites",
        }
    }

    fn org_col(self) -> &'static str {
        match self {
            Table::ImpersonationGrants => "target_org_id",
            _ => "org_id",
        }
    }

    /// A harmless column assignment used to prove UPDATE reach.
    fn touch(self) -> &'static str {
        match self {
            Table::ImpersonationGrants => "reason = 'touched'",
            Table::OperatorOrgRoles | Table::BrandGrants => "granted_at = now()",
            Table::OrgInvites => "invited_at = now()",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Actor {
    NonOwner,
    Owner,
}

impl Actor {
    fn role(self) -> &'static str {
        match self {
            Actor::NonOwner => APP_ROLE,
            Actor::Owner => OWNER_ROLE,
        }
    }
}

/// Two organisations with one seeded row each in every table.
struct Fixture {
    org_a: Uuid,
    org_b: Uuid,
    op_a: Uuid,
    op_b: Uuid,
    op_spare: Uuid,
    project_b: Uuid,
    grant_b: Uuid,
    invite_b: Uuid,
}

async fn ensure_roles(pool: &PgPool) {
    for role in [APP_ROLE, OWNER_ROLE] {
        pool.execute(
            format!(
                "DO $$ BEGIN \
                    CREATE ROLE {role} NOLOGIN NOSUPERUSER NOBYPASSRLS; \
                 EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; \
                 END $$"
            )
            .as_str(),
        )
        .await
        .expect("create test role");
        pool.execute(
            format!(
                "GRANT USAGE, CREATE ON SCHEMA public TO {role}; \
                 GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {role}; \
                 GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO {role}"
            )
            .as_str(),
        )
        .await
        .expect("grant test role privileges");
        let row = sqlx::query("SELECT rolsuper, rolbypassrls FROM pg_roles WHERE rolname = $1")
            .bind(role)
            .fetch_one(pool)
            .await
            .expect("read role attributes");
        assert!(!row.get::<bool, _>(0), "{role} must not be a superuser");
        assert!(!row.get::<bool, _>(1), "{role} must not have BYPASSRLS");
    }
}

async fn seed(pool: &PgPool) -> Fixture {
    let tag = Uuid::new_v4().simple().to_string();
    let mut org = Vec::new();
    for side in ["a", "b"] {
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO organizations (slug, name) VALUES ($1, $1) RETURNING id",
        )
        .bind(format!("rls-{side}-{tag}"))
        .fetch_one(pool)
        .await
        .expect("seed organisation");
        org.push(id);
    }
    let mut ops = Vec::new();
    for who in ["a", "b", "spare"] {
        let id: Uuid = sqlx::query_scalar("INSERT INTO operators (login) VALUES ($1) RETURNING id")
            .bind(format!("rls-op-{who}-{tag}"))
            .fetch_one(pool)
            .await
            .expect("seed operator");
        ops.push(id);
    }
    let (org_a, org_b) = (org[0], org[1]);
    let (op_a, op_b, op_spare) = (ops[0], ops[1], ops[2]);
    let project_a = Uuid::new_v4();
    let project_b = Uuid::new_v4();
    let grant_a = Uuid::new_v4();
    let grant_b = Uuid::new_v4();
    let invite_a = Uuid::new_v4();
    let invite_b = Uuid::new_v4();

    for (org, op, project, grant, invite) in [
        (org_a, op_a, project_a, grant_a, invite_a),
        (org_b, op_b, project_b, grant_b, invite_b),
    ] {
        sqlx::query(
            "INSERT INTO impersonation_grants \
             (id, support_operator_id, target_org_id, granted_by, expires_at) \
             VALUES ($1, $2, $3, $2, now() + interval '1 hour')",
        )
        .bind(grant)
        .bind(op)
        .bind(org)
        .execute(pool)
        .await
        .expect("seed impersonation grant");
        sqlx::query(
            "INSERT INTO operator_org_roles (operator_id, org_id, role) \
             VALUES ($1, $2, 'viewer')",
        )
        .bind(op)
        .bind(org)
        .execute(pool)
        .await
        .expect("seed membership");
        sqlx::query(
            "INSERT INTO brand_grants (operator_id, project_id, org_id) VALUES ($1, $2, $3)",
        )
        .bind(op)
        .bind(project)
        .bind(org)
        .execute(pool)
        .await
        .expect("seed brand grant");
        sqlx::query(
            "INSERT INTO org_invites (id, org_id, invited_email, token_hash) \
             VALUES ($1, $2, $3, 'seed-hash')",
        )
        .bind(invite)
        .bind(org)
        .bind(format!("{invite}@example.test"))
        .execute(pool)
        .await
        .expect("seed invite");
    }

    Fixture {
        org_a,
        org_b,
        op_a,
        op_b,
        op_spare,
        project_b,
        grant_b,
        invite_b,
    }
}

/// Prepare the actor for the table and return a dedicated connection running as it.
async fn connect_as(pool: &PgPool, table: Table, actor: Actor) -> PgConnection {
    if actor == Actor::Owner {
        pool.execute(format!("ALTER TABLE {} OWNER TO {OWNER_ROLE}", table.name()).as_str())
            .await
            .expect("transfer table ownership");
        let owner: String = sqlx::query_scalar(
            "SELECT pg_get_userbyid(relowner)::text FROM pg_class \
             WHERE relname = $1 AND relnamespace = 'public'::regnamespace",
        )
        .bind(table.name())
        .fetch_one(pool)
        .await
        .expect("read table owner");
        assert_eq!(owner, OWNER_ROLE);
    }
    let mut conn = PgConnection::connect_with(&pool.connect_options())
        .await
        .expect("dedicated connection");
    conn.execute(format!("SET ROLE {}", actor.role()).as_str())
        .await
        .expect("set role");
    let row = sqlx::query(
        "SELECT current_user::text, rolsuper, rolbypassrls FROM pg_roles WHERE rolname = current_user",
    )
    .fetch_one(&mut conn)
    .await
    .expect("read session role");
    assert_eq!(row.get::<String, _>(0), actor.role());
    assert!(
        !row.get::<bool, _>(1),
        "assertions must not run as a superuser"
    );
    assert!(
        !row.get::<bool, _>(2),
        "assertions must not run with BYPASSRLS"
    );
    conn
}

/// Run one statement in its own transaction, scoped to the given org with a
/// transaction-local app.org when one is given. Commits on success, rolls
/// back on error, and returns the affected row count.
async fn exec_in_org(
    conn: &mut PgConnection,
    org: Option<Uuid>,
    sql: &str,
) -> Result<u64, sqlx::Error> {
    let mut tx = conn.begin().await.expect("begin");
    if let Some(org) = org {
        sqlx::query("SELECT set_config('app.org', $1, true)")
            .bind(org.to_string())
            .execute(&mut *tx)
            .await
            .expect("set app.org");
    }
    match tx.execute(sql).await {
        Ok(done) => {
            tx.commit().await.expect("commit");
            Ok(done.rows_affected())
        }
        Err(e) => {
            tx.rollback().await.expect("rollback");
            Err(e)
        }
    }
}

/// Organisation column of every row visible in the table when scoped to org.
async fn visible_orgs(conn: &mut PgConnection, org: Option<Uuid>, table: Table) -> Vec<Uuid> {
    let mut tx = conn.begin().await.expect("begin");
    if let Some(org) = org {
        sqlx::query("SELECT set_config('app.org', $1, true)")
            .bind(org.to_string())
            .execute(&mut *tx)
            .await
            .expect("set app.org");
    }
    let rows: Vec<Uuid> = sqlx::query_scalar(&format!(
        "SELECT {} FROM {} ORDER BY 1",
        table.org_col(),
        table.name()
    ))
    .fetch_all(&mut *tx)
    .await
    .expect("select visible rows");
    tx.commit().await.expect("commit");
    rows
}

fn sqlstate(err: &sqlx::Error) -> Option<String> {
    match err {
        sqlx::Error::Database(db) => db.code().map(|c| c.into_owned()),
        _ => None,
    }
}

fn assert_rls_violation(result: Result<u64, sqlx::Error>, what: &str) {
    match result {
        Ok(n) => panic!("{what}: expected SQLSTATE 42501, statement succeeded ({n} rows)"),
        Err(e) => assert_eq!(
            sqlstate(&e).as_deref(),
            Some("42501"),
            "{what}: expected SQLSTATE 42501, got {e}"
        ),
    }
}

/// INSERT of a fresh row belonging to org.
fn insert_sql(table: Table, fx: &Fixture, org: Uuid) -> String {
    let op = fx.op_spare;
    match table {
        Table::ImpersonationGrants => format!(
            "INSERT INTO impersonation_grants \
             (support_operator_id, target_org_id, granted_by, expires_at) \
             VALUES ('{op}', '{org}', '{op}', now() + interval '1 hour')"
        ),
        Table::OperatorOrgRoles => format!(
            "INSERT INTO operator_org_roles (operator_id, org_id, role) \
             VALUES ('{op}', '{org}', 'viewer')"
        ),
        Table::BrandGrants => format!(
            "INSERT INTO brand_grants (operator_id, project_id, org_id) \
             VALUES ('{op}', gen_random_uuid(), '{org}')"
        ),
        Table::OrgInvites => format!(
            "INSERT INTO org_invites (org_id, invited_email, token_hash) \
             VALUES ('{org}', gen_random_uuid()::text || '@example.test', 'new-hash')"
        ),
    }
}

/// Upserts issued while scoped to org A that would move a row across
/// organisations: either taking over org B's row or pushing org A's row
/// into org B (operator_org_roles has the org in its primary key).
fn rehoming_upserts(table: Table, fx: &Fixture) -> Vec<String> {
    let (a, b) = (fx.org_a, fx.org_b);
    match table {
        Table::ImpersonationGrants => vec![format!(
            "INSERT INTO impersonation_grants \
             (id, support_operator_id, target_org_id, granted_by, expires_at) \
             VALUES ('{}', '{}', '{a}', '{}', now() + interval '1 hour') \
             ON CONFLICT (id) DO UPDATE SET target_org_id = EXCLUDED.target_org_id",
            fx.grant_b, fx.op_a, fx.op_a
        )],
        Table::OperatorOrgRoles => vec![format!(
            "INSERT INTO operator_org_roles (operator_id, org_id, role) \
             VALUES ('{}', '{a}', 'viewer') \
             ON CONFLICT (operator_id, org_id) DO UPDATE SET org_id = '{b}'",
            fx.op_a
        )],
        Table::BrandGrants => vec![format!(
            "INSERT INTO brand_grants (operator_id, project_id, org_id) \
             VALUES ('{}', '{}', '{a}') \
             ON CONFLICT (operator_id, project_id) DO UPDATE \
             SET org_id = EXCLUDED.org_id, granted_at = now()",
            fx.op_b, fx.project_b
        )],
        Table::OrgInvites => vec![format!(
            "INSERT INTO org_invites (id, org_id, invited_email, token_hash) \
             VALUES ('{}', '{a}', 'takeover@example.test', 'h') \
             ON CONFLICT (id) DO UPDATE SET org_id = EXCLUDED.org_id",
            fx.invite_b
        )],
    }
}

// ---------------------------------------------------------------------------
// Cases (each runs as the non-owner role, then as the owning role)
// ---------------------------------------------------------------------------

async fn case_own_org_rows_visible_and_writable(pool: &PgPool, table: Table) {
    ensure_roles(pool).await;
    for actor in [Actor::NonOwner, Actor::Owner] {
        let fx = seed(pool).await;
        let mut conn = connect_as(pool, table, actor).await;
        assert_eq!(
            visible_orgs(&mut conn, Some(fx.org_a), table).await,
            vec![fx.org_a],
            "{table:?}/{actor:?}: scoped to A must see exactly A's row"
        );
        let col = table.org_col();
        let n = exec_in_org(
            &mut conn,
            Some(fx.org_a),
            &format!(
                "UPDATE {} SET {} WHERE {col} = '{}'",
                table.name(),
                table.touch(),
                fx.org_a
            ),
        )
        .await
        .expect("update own row");
        assert_eq!(n, 1, "{table:?}/{actor:?}: own row must be updatable");
        let n = exec_in_org(&mut conn, Some(fx.org_a), &insert_sql(table, &fx, fx.org_a))
            .await
            .expect("insert own row");
        assert_eq!(n, 1, "{table:?}/{actor:?}: own-org insert must succeed");
        let n = exec_in_org(
            &mut conn,
            Some(fx.org_a),
            &format!("DELETE FROM {} WHERE {col} = '{}'", table.name(), fx.org_a),
        )
        .await
        .expect("delete own rows");
        assert_eq!(n, 2, "{table:?}/{actor:?}: own rows must be deletable");
    }
}

async fn case_other_org_rows_invisible_and_unwritable(pool: &PgPool, table: Table) {
    ensure_roles(pool).await;
    for actor in [Actor::NonOwner, Actor::Owner] {
        let fx = seed(pool).await;
        let mut conn = connect_as(pool, table, actor).await;
        let col = table.org_col();
        assert!(
            !visible_orgs(&mut conn, Some(fx.org_a), table)
                .await
                .contains(&fx.org_b),
            "{table:?}/{actor:?}: B's row must be invisible when scoped to A"
        );
        let n = exec_in_org(
            &mut conn,
            Some(fx.org_a),
            &format!(
                "UPDATE {} SET {} WHERE {col} = '{}'",
                table.name(),
                table.touch(),
                fx.org_b
            ),
        )
        .await
        .expect("update other org");
        assert_eq!(
            n, 0,
            "{table:?}/{actor:?}: UPDATE of B's row must affect 0 rows"
        );
        let n = exec_in_org(
            &mut conn,
            Some(fx.org_a),
            &format!("DELETE FROM {} WHERE {col} = '{}'", table.name(), fx.org_b),
        )
        .await
        .expect("delete other org");
        assert_eq!(
            n, 0,
            "{table:?}/{actor:?}: DELETE of B's row must affect 0 rows"
        );
        assert_eq!(
            visible_orgs(&mut conn, Some(fx.org_b), table).await,
            vec![fx.org_b],
            "{table:?}/{actor:?}: B's row must be intact"
        );
    }
}

async fn case_unset_scope_fails_closed(pool: &PgPool, table: Table) {
    ensure_roles(pool).await;
    for actor in [Actor::NonOwner, Actor::Owner] {
        let fx = seed(pool).await;
        let mut conn = connect_as(pool, table, actor).await;
        let setting: Option<String> = sqlx::query_scalar("SELECT current_setting('app.org', true)")
            .fetch_one(&mut conn)
            .await
            .expect("read app.org");
        assert!(
            setting.as_deref().unwrap_or("").is_empty(),
            "fresh connection must not carry app.org"
        );
        assert!(
            visible_orgs(&mut conn, None, table).await.is_empty(),
            "{table:?}/{actor:?}: unset app.org must see zero rows"
        );
        assert_rls_violation(
            exec_in_org(&mut conn, None, &insert_sql(table, &fx, fx.org_a)).await,
            &format!("{table:?}/{actor:?}: insert with unset app.org"),
        );
    }
}

async fn case_scope_reset_after_commit_fails_closed(pool: &PgPool, table: Table) {
    ensure_roles(pool).await;
    for actor in [Actor::NonOwner, Actor::Owner] {
        let fx = seed(pool).await;
        let mut conn = connect_as(pool, table, actor).await;
        let first = visible_orgs(&mut conn, Some(fx.org_a), table).await;
        assert!(
            first.contains(&fx.org_a),
            "{table:?}/{actor:?}: scoped read must see A"
        );
        // The transaction above committed; app.org is now defined as ''.
        let setting: Option<String> = sqlx::query_scalar("SELECT current_setting('app.org', true)")
            .fetch_one(&mut conn)
            .await
            .expect("read app.org");
        assert_eq!(
            setting.as_deref(),
            Some(""),
            "transaction-local app.org must reset to ''"
        );
        let count: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM {}", table.name()))
            .fetch_one(&mut conn)
            .await
            .expect("select after reset must not error");
        assert_eq!(
            count, 0,
            "{table:?}/{actor:?}: reset app.org must see zero rows"
        );
        assert_rls_violation(
            exec_in_org(&mut conn, None, &insert_sql(table, &fx, fx.org_a)).await,
            &format!("{table:?}/{actor:?}: insert after reset"),
        );
    }
}

async fn case_insert_for_other_org_rejected(pool: &PgPool, table: Table) {
    ensure_roles(pool).await;
    for actor in [Actor::NonOwner, Actor::Owner] {
        let fx = seed(pool).await;
        let mut conn = connect_as(pool, table, actor).await;
        assert_rls_violation(
            exec_in_org(&mut conn, Some(fx.org_a), &insert_sql(table, &fx, fx.org_b)).await,
            &format!("{table:?}/{actor:?}: insert for B while scoped to A"),
        );
        assert_eq!(
            visible_orgs(&mut conn, Some(fx.org_b), table).await,
            vec![fx.org_b],
            "{table:?}/{actor:?}: B must still have exactly its seeded row"
        );
    }
}

async fn case_update_moving_row_to_other_org_rejected(pool: &PgPool, table: Table) {
    ensure_roles(pool).await;
    for actor in [Actor::NonOwner, Actor::Owner] {
        let fx = seed(pool).await;
        let mut conn = connect_as(pool, table, actor).await;
        let col = table.org_col();
        assert_rls_violation(
            exec_in_org(
                &mut conn,
                Some(fx.org_a),
                &format!(
                    "UPDATE {} SET {col} = '{}' WHERE {col} = '{}'",
                    table.name(),
                    fx.org_b,
                    fx.org_a
                ),
            )
            .await,
            &format!("{table:?}/{actor:?}: update moving A's row to B"),
        );
        assert_eq!(
            visible_orgs(&mut conn, Some(fx.org_a), table).await,
            vec![fx.org_a]
        );
        assert_eq!(
            visible_orgs(&mut conn, Some(fx.org_b), table).await,
            vec![fx.org_b]
        );
    }
}

async fn case_rehoming_upsert_rejected(pool: &PgPool, table: Table) {
    ensure_roles(pool).await;
    for actor in [Actor::NonOwner, Actor::Owner] {
        let fx = seed(pool).await;
        let mut conn = connect_as(pool, table, actor).await;
        for sql in rehoming_upserts(table, &fx) {
            assert_rls_violation(
                exec_in_org(&mut conn, Some(fx.org_a), &sql).await,
                &format!("{table:?}/{actor:?}: re-homing upsert"),
            );
        }
        assert_eq!(
            visible_orgs(&mut conn, Some(fx.org_a), table).await,
            vec![fx.org_a],
            "{table:?}/{actor:?}: A must still have exactly its own row"
        );
        assert_eq!(
            visible_orgs(&mut conn, Some(fx.org_b), table).await,
            vec![fx.org_b],
            "{table:?}/{actor:?}: B's row must be unchanged"
        );
    }
}

macro_rules! table_cases {
    ($module:ident, $table:expr) => {
        mod $module {
            use super::*;

            #[sqlx::test(migrations = "./migrations")]
            async fn own_org_rows_visible_and_writable(pool: PgPool) {
                case_own_org_rows_visible_and_writable(&pool, $table).await;
            }

            #[sqlx::test(migrations = "./migrations")]
            async fn other_org_rows_invisible_and_unwritable(pool: PgPool) {
                case_other_org_rows_invisible_and_unwritable(&pool, $table).await;
            }

            #[sqlx::test(migrations = "./migrations")]
            async fn unset_scope_fails_closed(pool: PgPool) {
                case_unset_scope_fails_closed(&pool, $table).await;
            }

            #[sqlx::test(migrations = "./migrations")]
            async fn scope_reset_after_commit_fails_closed(pool: PgPool) {
                case_scope_reset_after_commit_fails_closed(&pool, $table).await;
            }

            #[sqlx::test(migrations = "./migrations")]
            async fn insert_for_other_org_rejected(pool: PgPool) {
                case_insert_for_other_org_rejected(&pool, $table).await;
            }

            #[sqlx::test(migrations = "./migrations")]
            async fn update_moving_row_to_other_org_rejected(pool: PgPool) {
                case_update_moving_row_to_other_org_rejected(&pool, $table).await;
            }

            #[sqlx::test(migrations = "./migrations")]
            async fn rehoming_upsert_rejected(pool: PgPool) {
                case_rehoming_upsert_rejected(&pool, $table).await;
            }
        }
    };
}

table_cases!(impersonation_grants, Table::ImpersonationGrants);
table_cases!(operator_org_roles, Table::OperatorOrgRoles);
table_cases!(brand_grants, Table::BrandGrants);
table_cases!(org_invites, Table::OrgInvites);

// ---------------------------------------------------------------------------
// Catalog and rollback
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn migration_enables_forces_and_adds_policies_on_all_four(pool: PgPool) {
    let applied: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM _sqlx_migrations WHERE version = $1 AND success)",
    )
    .bind(MIGRATION_VERSION)
    .fetch_one(&pool)
    .await
    .expect("read migration history");
    assert!(applied, "migration {MIGRATION_VERSION} must be applied");

    for table in Table::ALL {
        let row = sqlx::query(
            "SELECT relrowsecurity, relforcerowsecurity, obj_description(oid, 'pg_class') \
             FROM pg_class WHERE relname = $1 AND relnamespace = 'public'::regnamespace",
        )
        .bind(table.name())
        .fetch_one(&pool)
        .await
        .expect("read pg_class");
        assert!(
            row.get::<bool, _>(0),
            "{table:?}: row-level security must be enabled"
        );
        assert!(
            row.get::<bool, _>(1),
            "{table:?}: row-level security must be forced"
        );
        let comment: Option<String> = row.get(2);
        assert!(
            comment
                .unwrap_or_default()
                .contains(&MIGRATION_VERSION.to_string()),
            "{table:?}: table comment must name the enforcing migration"
        );

        let policies = sqlx::query(
            "SELECT policyname::text, cmd::text, permissive::text, roles::text[], qual, with_check \
             FROM pg_policies WHERE schemaname = 'public' AND tablename = $1",
        )
        .bind(table.name())
        .fetch_all(&pool)
        .await
        .expect("read pg_policies");
        assert_eq!(policies.len(), 1, "{table:?}: exactly one policy expected");
        let p = &policies[0];
        assert_eq!(p.get::<String, _>(0), format!("rls_org_{}", table.name()));
        assert_eq!(p.get::<String, _>(1), "ALL");
        assert_eq!(p.get::<String, _>(2), "PERMISSIVE");
        assert_eq!(p.get::<Vec<String>, _>(3), vec!["public".to_string()]);
        for (label, expr) in [
            ("USING", p.get::<Option<String>, _>(4)),
            ("WITH CHECK", p.get::<Option<String>, _>(5)),
        ] {
            let expr = expr.unwrap_or_else(|| panic!("{table:?}: {label} expression missing"));
            assert!(
                expr.contains(table.org_col())
                    && expr.contains("NULLIF")
                    && expr.contains("current_setting('app.org'::text, true)"),
                "{table:?}: unexpected {label} expression: {expr}"
            );
        }
    }

    let statements: String = MIGRATION_SQL
        .lines()
        .filter(|l| !l.trim_start().starts_with("--"))
        .collect::<Vec<_>>()
        .join("\n")
        .to_uppercase();
    for forbidden in [
        "BYPASSRLS",
        "SECURITY DEFINER",
        "CREATE ROLE",
        "ALTER ROLE",
        "GRANT ",
        "OWNER TO",
    ] {
        assert!(
            !statements.contains(forbidden),
            "migration must not contain {forbidden}"
        );
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn rollback_statements_restore_previous_state(pool: PgPool) {
    ensure_roles(&pool).await;
    let fx = seed(&pool).await;
    pool.execute(sqlx::raw_sql(ROLLBACK_SQL))
        .await
        .expect("apply rollback statements");
    for table in Table::ALL {
        let row = sqlx::query(
            "SELECT relrowsecurity, relforcerowsecurity, \
                    (SELECT count(*) FROM pg_policies WHERE schemaname = 'public' AND tablename = $1) \
             FROM pg_class WHERE relname = $1 AND relnamespace = 'public'::regnamespace",
        )
        .bind(table.name())
        .fetch_one(&pool)
        .await
        .expect("read pg_class");
        assert!(
            !row.get::<bool, _>(0),
            "{table:?}: rollback must disable row-level security"
        );
        assert!(
            !row.get::<bool, _>(1),
            "{table:?}: rollback must remove FORCE"
        );
        assert_eq!(
            row.get::<i64, _>(2),
            0,
            "{table:?}: rollback must drop the policy"
        );

        // Previous behaviour: an unscoped non-superuser sees both orgs again.
        let mut conn = connect_as(&pool, table, Actor::NonOwner).await;
        let orgs = visible_orgs(&mut conn, None, table).await;
        assert!(
            orgs.contains(&fx.org_a) && orgs.contains(&fx.org_b),
            "{table:?}: after rollback both organisations' rows are visible"
        );
    }
}
