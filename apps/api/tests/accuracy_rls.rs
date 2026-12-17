//! Brand-accuracy verdict reads under row-level security (34-2 merge blocker).
//!
//! `accuracy_verdicts` has `FORCE ROW LEVEL SECURITY` keyed on the `app.org`
//! GUC. A superuser (the CI service user, the local dev cluster owner) or a
//! `BYPASSRLS` role never sees RLS, so the other live tests cannot catch a
//! handler that forgets to set the GUC. This test connects as a freshly
//! created `NOSUPERUSER NOBYPASSRLS` login role holding the app-level table
//! grants and drives the exact query path both list handlers use
//! (`anseo_api::routes::claims::read_verdicts_in_org`).
//!
//!   DATABASE_URL=postgres://… cargo test -p anseo-api --test accuracy_rls -- --include-ignored
//!
//! The connecting user in DATABASE_URL must be able to CREATE ROLE.

#[path = "accuracy_support/mod.rs"]
mod support;

use std::str::FromStr;

use anseo_api::routes::claims::read_verdicts_in_org;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;
use support::{create_org, insert_verdict, seed_project_in_org, uuid_of, VerdictSeed};
use uuid::Uuid;

fn seed<'a>(entity: &'a str, age_minutes: i32, org: Option<Uuid>) -> VerdictSeed<'a> {
    VerdictSeed {
        entity,
        status: "unverifiable",
        matched_fact: None,
        provider: None,
        severity: "low",
        age_minutes,
        org,
    }
}

/// Create a login role that is subject to RLS, with the same grants the RLS
/// suites give the application role (`rls_tester` in anseo-storage tests).
async fn create_rls_subject_role(admin: &PgPool) -> (String, String) {
    let role = format!("acc_rls_{}", Uuid::new_v4().simple());
    let password = Uuid::new_v4().simple().to_string();
    // Identifiers/literals are generated hex — no injection surface.
    for stmt in [
        format!(
            "CREATE ROLE {role} LOGIN PASSWORD '{password}' \
             NOSUPERUSER NOBYPASSRLS NOCREATEDB NOCREATEROLE NOINHERIT"
        ),
        format!("GRANT USAGE ON SCHEMA public TO {role}"),
        format!("GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {role}"),
        format!("GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO {role}"),
    ] {
        sqlx::query(&stmt).execute(admin).await.expect("role setup");
    }
    let (superuser, bypass): (bool, bool) =
        sqlx::query_as("SELECT rolsuper, rolbypassrls FROM pg_roles WHERE rolname = $1")
            .bind(&role)
            .fetch_one(admin)
            .await
            .expect("role attributes");
    assert!(!superuser && !bypass, "test role must be subject to RLS");
    (role, password)
}

async fn drop_role(admin: &PgPool, role: &str) {
    for stmt in [format!("DROP OWNED BY {role}"), format!("DROP ROLE {role}")] {
        sqlx::query(&stmt)
            .execute(admin)
            .await
            .expect("role teardown");
    }
}

#[tokio::test]
#[ignore = "requires DATABASE_URL"]
async fn verdict_reads_are_confined_to_the_org_for_an_rls_subject_role() {
    let url =
        std::env::var("DATABASE_URL").expect("DATABASE_URL must be exported for live-DB tests");
    let admin = PgPool::connect(&url).await.expect("connect");
    anseo_storage::Storage::from_pool(admin.clone())
        .migrate()
        .await
        .expect("migrate");

    // Two orgs, one brand each. Brand A also carries a row stamped with org B
    // (a mis-attributed / cross-org row) that must stay invisible under org A.
    let org_a = create_org(&admin).await;
    let org_b = create_org(&admin).await;
    let brand_a = seed_project_in_org(&admin, org_a).await;
    let brand_b = seed_project_in_org(&admin, org_b).await;
    insert_verdict(&admin, brand_a, &seed("A-older", 30, None)).await;
    insert_verdict(&admin, brand_a, &seed("A-newer", 5, None)).await;
    insert_verdict(&admin, brand_a, &seed("smuggled-org-b", 1, Some(org_b))).await;
    insert_verdict(&admin, brand_b, &seed("B-only", 2, None)).await;

    let (role, password) = create_rls_subject_role(&admin).await;
    let opts = PgConnectOptions::from_str(&url)
        .expect("parse DATABASE_URL")
        .username(&role)
        .password(&password);
    let app = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .expect("connect as the RLS-subject role");

    let who: String = sqlx::query_scalar("SELECT current_user::text")
        .fetch_one(&app)
        .await
        .unwrap();
    assert_eq!(who, role);

    // Baseline: without the GUC the policy is fail-closed for this role.
    let unscoped: i64 =
        sqlx::query_scalar("SELECT count(*) FROM accuracy_verdicts WHERE project_id = $1")
            .bind(uuid_of(brand_a))
            .fetch_one(&app)
            .await
            .unwrap();
    assert_eq!(unscoped, 0, "RLS must hide every row when app.org is unset");

    let entities = |v: &[anseo_api::routes::claims::VerdictItem]| {
        v.iter().map(|i| i.entity.clone()).collect::<Vec<_>>()
    };

    // Own org: own rows come back, newest first; the org-B row on brand A does not.
    let own = read_verdicts_in_org(&app, org_a, uuid_of(brand_a))
        .await
        .expect("own-org read");
    assert_eq!(
        entities(&own),
        ["A-newer", "A-older"],
        "own-org rows must be returned"
    );

    // Cross org: org A's scope cannot read brand B's rows even by id.
    let cross = read_verdicts_in_org(&app, org_a, uuid_of(brand_b))
        .await
        .expect("cross-org read");
    assert!(
        cross.is_empty(),
        "cross-org rows leaked: {:?}",
        entities(&cross)
    );

    // Org B sees its own brand, and on brand A only the row stamped org B.
    let b = read_verdicts_in_org(&app, org_b, uuid_of(brand_b))
        .await
        .unwrap();
    assert_eq!(entities(&b), ["B-only"]);
    let b_on_a = read_verdicts_in_org(&app, org_b, uuid_of(brand_a))
        .await
        .unwrap();
    assert_eq!(entities(&b_on_a), ["smuggled-org-b"]);

    // The GUC is transaction-local: the next checkout of the same (single)
    // connection starts unscoped again.
    let after: Option<String> = sqlx::query_scalar("SELECT current_setting('app.org', true)")
        .fetch_one(&app)
        .await
        .unwrap();
    assert!(
        after.as_deref().unwrap_or("").is_empty(),
        "app.org leaked past the transaction: {after:?}"
    );

    app.close().await;
    drop_role(&admin, &role).await;
}
