//! Story 69.2 — row-level security, parent-organization consistency, grid
//! constraints and share-link resolution for the custom dashboard tables.
//!
//! Visibility assertions run on a dedicated connection after `SET ROLE` to a
//! NOSUPERUSER NOBYPASSRLS role that owns the tables and the resolver function,
//! which also proves `FORCE ROW LEVEL SECURITY`.

use sqlx::{Connection, Executor, PgConnection, PgPool};
use uuid::Uuid;

const ROLE: &str = "rls_dashboards_owner";
const TABLES: [&str; 3] = [
    "custom_dashboards",
    "dashboard_widgets",
    "dashboard_share_links",
];

struct Org {
    id: Uuid,
    dashboard: Uuid,
    hash: Vec<u8>,
}

async fn seed_org(pool: &PgPool, byte: u8) -> Org {
    let id: Uuid =
        sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ($1, $1) RETURNING id")
            .bind(format!("dash-{}", Uuid::new_v4().simple()))
            .fetch_one(pool)
            .await
            .expect("org");
    let dashboard: Uuid = sqlx::query_scalar(
        "INSERT INTO custom_dashboards (org_id, name) VALUES ($1, 'd') RETURNING id",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .expect("dashboard");
    insert_widget(pool, id, dashboard, (0, 0, 1, 1))
        .await
        .expect("widget");
    let hash = vec![byte; 32];
    sqlx::query(
        "INSERT INTO dashboard_share_links (org_id, dashboard_id, token_hash) VALUES ($1, $2, $3)",
    )
    .bind(id)
    .bind(dashboard)
    .bind(&hash)
    .execute(pool)
    .await
    .expect("share link");
    Org {
        id,
        dashboard,
        hash,
    }
}

async fn insert_widget<'e>(
    db: impl Executor<'e, Database = sqlx::Postgres>,
    org: Uuid,
    dashboard: Uuid,
    (x, y, w, h): (i32, i32, i32, i32),
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO dashboard_widgets \
         (org_id, dashboard_id, recipe_id, recipe_version, widget_type, x, y, w, h) \
         VALUES ($1, $2, 'r', 1, 'kpi', $3, $4, $5, $6)",
    )
    .bind(org)
    .bind(dashboard)
    .bind(x)
    .bind(y)
    .bind(w)
    .bind(h)
    .execute(db)
    .await
    .map(|_| ())
}

/// A connection running as the restricted role, which owns the objects.
async fn restricted(pool: &PgPool) -> PgConnection {
    pool.execute(
        format!(
            "DO $$ BEGIN CREATE ROLE {ROLE} NOLOGIN NOSUPERUSER NOBYPASSRLS; \
             EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END $$"
        )
        .as_str(),
    )
    .await
    .expect("role");
    pool.execute(format!("GRANT USAGE, CREATE ON SCHEMA public TO {ROLE}").as_str())
        .await
        .expect("schema grant");
    for table in TABLES {
        pool.execute(format!("ALTER TABLE {table} OWNER TO {ROLE}").as_str())
            .await
            .expect("table owner");
    }
    pool.execute(
        format!("ALTER FUNCTION resolve_dashboard_share_link(bytea) OWNER TO {ROLE}").as_str(),
    )
    .await
    .expect("function owner");
    let mut conn = PgConnection::connect_with(&pool.connect_options())
        .await
        .expect("connect");
    conn.execute(format!("SET ROLE {ROLE}").as_str())
        .await
        .expect("set role");
    conn
}

async fn scope(conn: &mut PgConnection, org: Uuid) {
    sqlx::query("SELECT set_config('app.org', $1, true)")
        .bind(org.to_string())
        .execute(conn)
        .await
        .expect("scope");
}

async fn count(conn: &mut PgConnection, table: &str) -> i64 {
    sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
        .fetch_one(conn)
        .await
        .expect("count")
}

#[sqlx::test(migrations = "./migrations")]
async fn cross_org_access_is_denied_including_after_reuse(pool: PgPool) {
    let a = seed_org(&pool, 1).await;
    let b = seed_org(&pool, 2).await;
    let mut conn = restricted(&pool).await;

    // Unscoped, fresh connection.
    for table in TABLES {
        assert_eq!(count(&mut conn, table).await, 0, "{table}");
    }

    conn.execute("BEGIN").await.expect("begin");
    scope(&mut conn, a.id).await;
    for table in TABLES {
        assert_eq!(count(&mut conn, table).await, 1, "{table}");
        for statement in [
            format!("UPDATE {table} SET org_id = org_id WHERE org_id = $1"),
            format!("DELETE FROM {table} WHERE org_id = $1"),
        ] {
            let done = sqlx::query(&statement)
                .bind(b.id)
                .execute(&mut conn)
                .await
                .expect("statement");
            assert_eq!(done.rows_affected(), 0, "{statement}");
        }
    }
    conn.execute("COMMIT").await.expect("commit");

    let inserts = [
        "INSERT INTO custom_dashboards (org_id, name) VALUES ($1, 'x')",
        "INSERT INTO dashboard_widgets \
         (org_id, dashboard_id, recipe_id, recipe_version, widget_type, x, y, w, h) \
         VALUES ($1, $2, 'r', 1, 'kpi', 0, 0, 1, 1)",
        "INSERT INTO dashboard_share_links (org_id, dashboard_id, token_hash) \
         VALUES ($1, $2, sha256('x'))",
    ];
    for insert in inserts {
        conn.execute("BEGIN").await.expect("begin");
        scope(&mut conn, a.id).await;
        let mut query = sqlx::query(insert).bind(b.id);
        if insert.contains("$2") {
            query = query.bind(b.dashboard);
        }
        let err = query.execute(&mut conn).await.expect_err(insert);
        assert!(err.to_string().contains("row-level security"), "{err}");
        conn.execute("ROLLBACK").await.expect("rollback");
    }

    // The same pooled connection after a committed scope fails closed.
    for table in TABLES {
        assert_eq!(count(&mut conn, table).await, 0, "{table}");
    }
    for table in TABLES {
        let total: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
            .fetch_one(&pool)
            .await
            .expect("superuser count");
        assert_eq!(total, 2, "{table}: nothing was added or removed");
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn share_links_resolve_under_forced_rls(pool: PgPool) {
    let a = seed_org(&pool, 1).await;
    let b = seed_org(&pool, 2).await;
    let mut conn = restricted(&pool).await;

    type Resolved = (Uuid, Uuid, Vec<String>);
    async fn resolve(conn: &mut PgConnection, hash: &[u8]) -> Option<Resolved> {
        sqlx::query_as(
            "SELECT org_id, dashboard_id, authorized_capabilities \
             FROM resolve_dashboard_share_link($1)",
        )
        .bind(hash)
        .fetch_optional(conn)
        .await
        .expect("resolve")
    }

    // A link made without capabilities holds none; stored ones come back.
    assert_eq!(
        resolve(&mut conn, &b.hash).await,
        Some((b.id, b.dashboard, vec![]))
    );
    sqlx::query(
        "UPDATE dashboard_share_links SET authorized_capabilities = '{billing:read}' \
         WHERE org_id = $1",
    )
    .bind(b.id)
    .execute(&pool)
    .await
    .expect("capabilities");
    assert_eq!(
        resolve(&mut conn, &b.hash).await,
        Some((b.id, b.dashboard, vec!["billing:read".to_string()]))
    );
    assert_eq!(resolve(&mut conn, &[9; 32]).await, None);

    // It leaves the caller's scope exactly as it found it.
    conn.execute("BEGIN").await.expect("begin");
    scope(&mut conn, a.id).await;
    assert!(resolve(&mut conn, &b.hash).await.is_some());
    for table in TABLES {
        assert_eq!(count(&mut conn, table).await, 1, "{table}");
    }
    let visible: Uuid = sqlx::query_scalar("SELECT org_id FROM dashboard_share_links")
        .fetch_one(&mut conn)
        .await
        .expect("own link");
    assert_eq!(visible, a.id);
    conn.execute("COMMIT").await.expect("commit");

    for (statement, org) in [
        (
            "UPDATE dashboard_share_links SET expires_at = now() - interval '1 second' \
             WHERE org_id = $1",
            &a,
        ),
        (
            "UPDATE custom_dashboards SET deleted_at = now() WHERE org_id = $1",
            &b,
        ),
    ] {
        sqlx::query(statement)
            .bind(org.id)
            .execute(&pool)
            .await
            .expect("update");
        assert_eq!(resolve(&mut conn, &org.hash).await, None, "{statement}");
    }

    let c = seed_org(&pool, 3).await;
    sqlx::query("UPDATE dashboard_share_links SET revoked_at = now() WHERE org_id = $1")
        .bind(c.id)
        .execute(&pool)
        .await
        .expect("revoke");
    assert_eq!(resolve(&mut conn, &c.hash).await, None);
}

#[sqlx::test(migrations = "./migrations")]
async fn constraints_reject_foreign_parents_and_bad_grids(pool: PgPool) {
    let a = seed_org(&pool, 1).await;
    let b = seed_org(&pool, 2).await;

    // Even a superuser cannot attach a child to another organization's parent.
    let err = insert_widget(&pool, a.id, b.dashboard, (0, 0, 1, 1))
        .await
        .expect_err("foreign widget");
    assert!(
        err.to_string().contains("dashboard_widgets_parent_fk"),
        "{err}"
    );
    let err = sqlx::query(
        "INSERT INTO dashboard_share_links (org_id, dashboard_id, token_hash) \
         VALUES ($1, $2, sha256('y'))",
    )
    .bind(a.id)
    .bind(b.dashboard)
    .execute(&pool)
    .await
    .expect_err("foreign link");
    assert!(
        err.to_string().contains("dashboard_share_links_parent_fk"),
        "{err}"
    );

    for position in [
        (-1, 0, 1, 1),
        (0, 0, 0, 1),
        (7, 0, 6, 1),
        (0, -1, 1, 1),
        (0, 0, 1, 0),
        (0, 0, 1, 25),
    ] {
        assert!(
            insert_widget(&pool, a.id, a.dashboard, position)
                .await
                .is_err(),
            "{position:?}"
        );
    }
    for name in ["   ".to_string(), "n".repeat(121)] {
        assert!(sqlx::query("UPDATE custom_dashboards SET name = $1")
            .bind(name)
            .execute(&pool)
            .await
            .is_err());
    }
    assert!(sqlx::query(
        "UPDATE dashboard_share_links SET expires_at = created_at + interval '31 days'"
    )
    .execute(&pool)
    .await
    .is_err());
}
