//! Organisation-scoped repositories under row-level security.
//!
//! The repositories for impersonation_grants, operator_org_roles and
//! brand_grants are exercised through a pool whose every connection runs as
//! a NOSUPERUSER NOBYPASSRLS role (after_connect SET ROLE), so each call only
//! succeeds if it scopes its own transaction with app.org. Cross-organisation
//! cases are also run through the superuser pool, to show that the explicit
//! organisation predicates hold even where row-level security does not apply.

use anseo_core::ids::ProjectId;
use anseo_storage::{Error, Storage};
use chrono::{Duration, Utc};
use sqlx::postgres::PgPoolOptions;
use sqlx::{Executor, PgPool};
use ulid::Ulid;
use uuid::Uuid;

const APP_ROLE: &str = "rls_repo_app";

async fn app_role_storage(pool: &PgPool) -> Storage {
    pool.execute(
        format!(
            "DO $$ BEGIN \
                CREATE ROLE {APP_ROLE} NOLOGIN NOSUPERUSER NOBYPASSRLS; \
             EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; \
             END $$"
        )
        .as_str(),
    )
    .await
    .expect("create app role");
    pool.execute(
        format!(
            "GRANT USAGE ON SCHEMA public TO {APP_ROLE}; \
             GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {APP_ROLE}; \
             GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO {APP_ROLE}"
        )
        .as_str(),
    )
    .await
    .expect("grant app role privileges");

    let role_pool = PgPoolOptions::new()
        .max_connections(4)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                conn.execute(format!("SET ROLE {APP_ROLE}").as_str())
                    .await?;
                Ok(())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await
        .expect("connect app-role pool");

    let (user, superuser, bypass): (String, bool, bool) = sqlx::query_as(
        "SELECT current_user::text, rolsuper, rolbypassrls FROM pg_roles WHERE rolname = current_user",
    )
    .fetch_one(&role_pool)
    .await
    .expect("read app role attributes");
    assert_eq!(user, APP_ROLE);
    assert!(!superuser, "repository tests must not run as a superuser");
    assert!(!bypass, "repository tests must not run with BYPASSRLS");

    Storage::from_pool(role_pool)
}

fn pid(id: Uuid) -> ProjectId {
    ProjectId(Ulid::from_bytes(*id.as_bytes()))
}

async fn org(pool: &PgPool, slug: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ($1, $1) RETURNING id")
        .bind(format!("{slug}-{}", Uuid::new_v4().simple()))
        .fetch_one(pool)
        .await
        .expect("seed organisation")
}

async fn operator(pool: &PgPool, login: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO operators (login) VALUES ($1) RETURNING id")
        .bind(format!("{login}-{}", Uuid::new_v4().simple()))
        .fetch_one(pool)
        .await
        .expect("seed operator")
}

async fn project(pool: &PgPool, org_id: Uuid, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO projects (id, name, competitors, variants, org_id) \
         VALUES (gen_random_uuid(), $1, '[]'::jsonb, '{}'::text[], $2) RETURNING id",
    )
    .bind(name)
    .bind(org_id)
    .fetch_one(pool)
    .await
    .expect("seed project")
}

/// Seed a brand_grants row directly (superuser), e.g. one recorded under an
/// organisation other than the brand's own.
async fn raw_grant(pool: &PgPool, operator_id: Uuid, project_id: Uuid, org_id: Uuid, portal: bool) {
    sqlx::query(
        "INSERT INTO brand_grants (operator_id, project_id, org_id, is_portal) \
         VALUES ($1, $2, $3, $4)",
    )
    .bind(operator_id)
    .bind(project_id)
    .bind(org_id)
    .bind(portal)
    .execute(pool)
    .await
    .expect("seed brand grant");
}

// ---------------------------------------------------------------------------
// operator_org_roles
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn signup_add_member_succeeds(pool: PgPool) {
    let app = app_role_storage(&pool).await;
    // The signup sequence: create the org, create the operator, add the owner.
    let org_row = app
        .orgs()
        .create(
            &format!("signup-{}", Uuid::new_v4().simple()),
            "Signup Org",
            None,
        )
        .await
        .expect("create org");
    let op = app
        .orgs()
        .create_operator("owner@example.test", "owner@example.test", "hash")
        .await
        .expect("create operator");
    app.orgs()
        .add_member(org_row.id, op, "owner")
        .await
        .expect("add owner as app role");
    // Idempotent.
    app.orgs()
        .add_member(org_row.id, op, "owner")
        .await
        .expect("repeat add_member");

    assert_eq!(
        app.orgs()
            .member_role(org_row.id, op)
            .await
            .unwrap()
            .as_deref(),
        Some("owner")
    );
    assert_eq!(
        app.org_entitlements()
            .count_active_members(org_row.id)
            .await
            .unwrap(),
        1
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn member_role_is_scoped_to_org(pool: PgPool) {
    let app = app_role_storage(&pool).await;
    let (a, b) = (org(&pool, "a").await, org(&pool, "b").await);
    let op = operator(&pool, "member").await;
    app.orgs().add_member(a, op, "admin").await.unwrap();

    assert_eq!(
        app.orgs().member_role(a, op).await.unwrap().as_deref(),
        Some("admin")
    );
    assert_eq!(app.orgs().member_role(b, op).await.unwrap(), None);
    assert_eq!(
        app.org_entitlements()
            .count_active_members(b)
            .await
            .unwrap(),
        0
    );
}

// ---------------------------------------------------------------------------
// brand_grants
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn brand_grant_flow_succeeds(pool: PgPool) {
    let app = app_role_storage(&pool).await;
    let a = org(&pool, "a").await;
    let op = operator(&pool, "viewer").await;
    let p = project(&pool, a, "brand-a").await;

    app.orgs()
        .grant_brand(a, op, pid(p), None)
        .await
        .expect("grant");
    app.orgs()
        .grant_brand(a, op, pid(p), Some(op))
        .await
        .expect("repeat grant is idempotent");
    assert!(app.orgs().has_brand_grant(a, op, pid(p)).await.unwrap());
    let listed = app.orgs().list_brands_granted_to(a, op).await.unwrap();
    assert_eq!(
        listed.iter().map(|b| b.brand_id).collect::<Vec<_>>(),
        vec![p]
    );
    assert_eq!(
        app.org_entitlements().count_active_brands(a).await.unwrap(),
        1
    );

    assert!(app.orgs().revoke_brand_grant(a, op, pid(p)).await.unwrap());
    assert!(!app.orgs().has_brand_grant(a, op, pid(p)).await.unwrap());
    assert!(!app.orgs().revoke_brand_grant(a, op, pid(p)).await.unwrap());
}

#[sqlx::test(migrations = "./migrations")]
async fn grant_rejects_brand_outside_org(pool: PgPool) {
    let app = app_role_storage(&pool).await;
    let superuser = Storage::from_pool(pool.clone());
    let (a, b) = (org(&pool, "a").await, org(&pool, "b").await);
    let op = operator(&pool, "viewer").await;
    let p_b = project(&pool, b, "brand-b").await;

    for storage in [&app, &superuser] {
        assert!(matches!(
            storage.orgs().grant_brand(a, op, pid(p_b), None).await,
            Err(Error::NotFound)
        ));
        assert!(matches!(
            storage
                .orgs()
                .grant_portal_brand(a, op, pid(p_b), None)
                .await,
            Err(Error::NotFound)
        ));
    }
    assert!(!app.orgs().has_brand_grant(a, op, pid(p_b)).await.unwrap());
    assert!(!app.orgs().has_brand_grant(b, op, pid(p_b)).await.unwrap());
}

#[sqlx::test(migrations = "./migrations")]
async fn upsert_rehoming_rejected(pool: PgPool) {
    let app = app_role_storage(&pool).await;
    let superuser = Storage::from_pool(pool.clone());
    let (a, b) = (org(&pool, "a").await, org(&pool, "b").await);
    let op = operator(&pool, "viewer").await;
    let p_a = project(&pool, a, "brand-a").await;
    // A grant for A's brand recorded under org B (possible in existing data:
    // brand_grants.project_id has no foreign key).
    raw_grant(&pool, op, p_a, b, false).await;

    for storage in [&app, &superuser] {
        assert!(matches!(
            storage.orgs().grant_brand(a, op, pid(p_a), None).await,
            Err(Error::Conflict(_))
        ));
        assert!(matches!(
            storage
                .orgs()
                .grant_portal_brand(a, op, pid(p_a), None)
                .await,
            Err(Error::Conflict(_))
        ));
    }
    // The row stayed in org B and nothing was created in org A.
    assert!(app.orgs().has_brand_grant(b, op, pid(p_a)).await.unwrap());
    assert!(!app.orgs().has_brand_grant(a, op, pid(p_a)).await.unwrap());
    assert_eq!(app.orgs().portal_brand_for(a, op).await.unwrap(), None);
}

#[sqlx::test(migrations = "./migrations")]
async fn portal_grant_flow_succeeds(pool: PgPool) {
    let app = app_role_storage(&pool).await;
    let a = org(&pool, "a").await;
    let op = operator(&pool, "portal").await;
    let p1 = project(&pool, a, "brand-1").await;
    let p2 = project(&pool, a, "brand-2").await;
    app.orgs().add_member(a, op, "viewer").await.unwrap();

    app.orgs()
        .grant_portal_brand(a, op, pid(p1), None)
        .await
        .expect("portal grant");
    assert_eq!(
        app.orgs().portal_brand_for(a, op).await.unwrap(),
        Some(pid(p1))
    );
    assert!(app.orgs().has_brand_grant(a, op, pid(p1)).await.unwrap());

    // Re-granting moves the single portal brand within the org.
    app.orgs()
        .grant_portal_brand(a, op, pid(p2), None)
        .await
        .expect("replace portal grant");
    assert_eq!(
        app.orgs().portal_brand_for(a, op).await.unwrap(),
        Some(pid(p2))
    );
    assert!(!app.orgs().has_brand_grant(a, op, pid(p1)).await.unwrap());

    assert!(app
        .orgs()
        .revoke_portal_brand(a, op, pid(p2))
        .await
        .unwrap());
    assert_eq!(app.orgs().portal_brand_for(a, op).await.unwrap(), None);
    assert!(!app
        .orgs()
        .revoke_portal_brand(a, op, pid(p2))
        .await
        .unwrap());
}

#[sqlx::test(migrations = "./migrations")]
async fn portal_delete_scoped_to_org(pool: PgPool) {
    let app = app_role_storage(&pool).await;
    let superuser = Storage::from_pool(pool.clone());
    let (a, b) = (org(&pool, "a").await, org(&pool, "b").await);
    let op = operator(&pool, "portal").await;
    let p_a = project(&pool, a, "brand-a").await;
    let p_b = project(&pool, b, "brand-b").await;
    app.orgs()
        .grant_portal_brand(b, op, pid(p_b), None)
        .await
        .expect("portal grant in B");

    // A portal grant in A must not wipe the operator's portal grant in B; the
    // one-portal-brand rule therefore refuses the grant in A.
    for storage in [&app, &superuser] {
        assert!(matches!(
            storage
                .orgs()
                .grant_portal_brand(a, op, pid(p_a), None)
                .await,
            Err(Error::Conflict(_))
        ));
    }
    assert_eq!(
        app.orgs().portal_brand_for(b, op).await.unwrap(),
        Some(pid(p_b))
    );
    assert_eq!(app.orgs().portal_brand_for(a, op).await.unwrap(), None);
    assert!(!app.orgs().has_brand_grant(a, op, pid(p_a)).await.unwrap());
}

#[sqlx::test(migrations = "./migrations")]
async fn revokes_scoped_to_org(pool: PgPool) {
    let app = app_role_storage(&pool).await;
    let superuser = Storage::from_pool(pool.clone());
    let (a, b) = (org(&pool, "a").await, org(&pool, "b").await);
    let op = operator(&pool, "viewer").await;
    let p_b = project(&pool, b, "brand-b").await;
    let p_b2 = project(&pool, b, "brand-b2").await;
    app.orgs().grant_brand(b, op, pid(p_b), None).await.unwrap();
    app.orgs()
        .grant_portal_brand(b, op, pid(p_b2), None)
        .await
        .unwrap();

    for storage in [&app, &superuser] {
        assert!(!storage
            .orgs()
            .revoke_brand_grant(a, op, pid(p_b))
            .await
            .unwrap());
        assert!(!storage
            .orgs()
            .revoke_portal_brand(a, op, pid(p_b2))
            .await
            .unwrap());
        assert_eq!(storage.orgs().portal_brand_for(a, op).await.unwrap(), None);
        assert!(!storage
            .orgs()
            .has_brand_grant(a, op, pid(p_b))
            .await
            .unwrap());
    }
    assert!(app.orgs().has_brand_grant(b, op, pid(p_b)).await.unwrap());
    assert_eq!(
        app.orgs().portal_brand_for(b, op).await.unwrap(),
        Some(pid(p_b2))
    );
}

// ---------------------------------------------------------------------------
// impersonation_grants
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn impersonation_grant_use_revoke_flow(pool: PgPool) {
    let app = app_role_storage(&pool).await;
    let superuser = Storage::from_pool(pool.clone());
    let (a, b) = (org(&pool, "a").await, org(&pool, "b").await);
    let op = operator(&pool, "support").await;
    let expires = Utc::now() + Duration::minutes(30);

    let grant = app
        .impersonation()
        .create(op, a, op, expires, "ticket")
        .await
        .expect("create grant as app role");
    assert_eq!(grant.target_org_id, a);

    let listed = app.impersonation().list_for_org(a, 50).await.unwrap();
    assert_eq!(
        listed.iter().map(|g| g.id).collect::<Vec<_>>(),
        vec![grant.id]
    );
    assert!(app
        .impersonation()
        .list_for_org(b, 50)
        .await
        .unwrap()
        .is_empty());
    assert!(superuser
        .impersonation()
        .list_for_org(b, 50)
        .await
        .unwrap()
        .is_empty());

    let active = app
        .impersonation()
        .find_active(grant.id, op, a)
        .await
        .unwrap();
    assert_eq!(active.map(|g| g.id), Some(grant.id));

    for storage in [&app, &superuser] {
        assert!(storage
            .impersonation()
            .find_active(grant.id, op, b)
            .await
            .unwrap()
            .is_none());
        assert!(!storage
            .impersonation()
            .revoke(grant.id, op, b)
            .await
            .unwrap());
    }
    assert!(app
        .impersonation()
        .find_active(grant.id, op, a)
        .await
        .unwrap()
        .is_some());

    assert!(app.impersonation().revoke(grant.id, op, a).await.unwrap());
    assert!(app
        .impersonation()
        .find_active(grant.id, op, a)
        .await
        .unwrap()
        .is_none());
    assert!(!app.impersonation().revoke(grant.id, op, a).await.unwrap());
}

#[sqlx::test(migrations = "./migrations")]
async fn impersonation_expired_grant_not_active(pool: PgPool) {
    let app = app_role_storage(&pool).await;
    let a = org(&pool, "a").await;
    let op = operator(&pool, "support").await;
    let grant = app
        .impersonation()
        .create(op, a, op, Utc::now() - Duration::minutes(1), "expired")
        .await
        .expect("create expired grant");
    assert!(app
        .impersonation()
        .find_active(grant.id, op, a)
        .await
        .unwrap()
        .is_none());
    assert_eq!(
        app.impersonation().list_for_org(a, 50).await.unwrap().len(),
        1
    );
}
