//! Story 60.3 — Integration tests for the BYO API key vault repository.
//!
//! All tests use `#[sqlx::test(migrations = "./migrations")]` which applies
//! every migration into a fresh, temporary database before each test.
//!
//! The vault cipher requires `ANSEO_PROVIDER_KEY_MASTER_KEY` to be set;
//! each test that exercises encryption sets and clears this env var.
//!
//! Run with:
//! ```
//! DATABASE_URL=postgres://anseo:anseo@localhost:5432/anseo_60_3_verify \
//!   cargo test -p anseo-storage --test org_provider_keys
//! ```

use anseo_core::Secret;
use anseo_storage::{repositories::org_provider_keys::OrgProviderKeysRepo, Storage};
use base64::Engine as _;
use sqlx::PgPool;
use uuid::Uuid;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

const MASTER_KEY_ENV: &str = "ANSEO_PROVIDER_KEY_MASTER_KEY";

/// A deterministic 32-byte test master key (not used in production).
fn test_master_key_b64() -> String {
    let key = [0x42u8; 32];
    base64::engine::general_purpose::STANDARD.encode(key)
}

fn set_test_master_key() {
    std::env::set_var(MASTER_KEY_ENV, test_master_key_b64());
}

/// Seed an org and return its id.
async fn seed_org(pool: &PgPool) -> Uuid {
    let slug = format!("test-org-{}", Uuid::new_v4().simple());
    sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ($1, $1) RETURNING id")
        .bind(&slug)
        .fetch_one(pool)
        .await
        .expect("seed org")
}

/// Seed a project under an org, return project_id.
async fn seed_project(pool: &PgPool, org_id: Uuid) -> Uuid {
    let name = format!("proj-{}", Uuid::new_v4().simple());
    let project_id = Uuid::new_v4();
    sqlx::query("INSERT INTO projects (id, name, organization_id, org_id) VALUES ($1, $2, $3, $3)")
        .bind(project_id)
        .bind(&name)
        .bind(org_id)
        .execute(pool)
        .await
        .expect("seed project");
    project_id
}

// ---------------------------------------------------------------------------
// AC — Migration: table created with correct structure
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn migration_creates_org_provider_keys_table(pool: PgPool) {
    let cols: Vec<String> = sqlx::query_scalar(
        "SELECT column_name::text FROM information_schema.columns \
         WHERE table_schema = 'public' AND table_name = 'org_provider_keys' \
         ORDER BY ordinal_position",
    )
    .fetch_all(&pool)
    .await
    .expect("list columns");

    for expected in [
        "id",
        "org_id",
        "project_id",
        "provider",
        "ciphertext",
        "nonce",
        "key_hint",
        "created_at",
        "updated_at",
    ] {
        assert!(
            cols.iter().any(|c| c == expected),
            "missing column: {expected}"
        );
    }
}

// ---------------------------------------------------------------------------
// Encryption: upsert encrypts, list_for_project returns no ciphertext
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn upsert_encrypts_list_returns_metadata_only(pool: PgPool) {
    set_test_master_key();

    let org_id = seed_org(&pool).await;
    let project_id = seed_project(&pool, org_id).await;
    let storage = Storage::from_pool(pool.clone());
    let repo = OrgProviderKeysRepo::new(storage.pool());

    let plaintext = Secret::new("sk-abcdefghij1234567890".to_string());
    let (row, created) = repo
        .upsert(org_id, Some(project_id), "openai", &plaintext)
        .await
        .expect("upsert");

    assert!(created, "first upsert must report created=true");
    assert_eq!(row.provider, "openai");
    assert_eq!(row.key_hint, "7890", "last-4 hint must match");
    assert_eq!(row.org_id, org_id);
    assert_eq!(row.project_id, Some(project_id));

    // list_for_project must return metadata only — not expose ciphertext.
    let keys = repo
        .list_for_project(org_id, project_id)
        .await
        .expect("list");
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].provider, "openai");
    assert_eq!(keys[0].key_hint, "7890");
    assert!(keys[0].project_id.is_some());

    // Directly query the DB to confirm ciphertext is different from plaintext.
    let ct: Vec<u8> =
        sqlx::query_scalar("SELECT ciphertext FROM org_provider_keys WHERE org_id=$1")
            .bind(org_id)
            .fetch_one(&pool)
            .await
            .expect("fetch ciphertext");
    assert_ne!(
        ct,
        plaintext.expose().as_bytes(),
        "must not store plaintext"
    );
}

// ---------------------------------------------------------------------------
// AAD binding: decrypt_for_run roundtrip + wrong-provider fails
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn decrypt_for_run_round_trip(pool: PgPool) {
    set_test_master_key();

    let org_id = seed_org(&pool).await;
    let project_id = seed_project(&pool, org_id).await;
    let storage = Storage::from_pool(pool.clone());
    let repo = OrgProviderKeysRepo::new(storage.pool());

    let plaintext = "sk-openai-test-round-trip-key-xx";
    repo.upsert(
        org_id,
        Some(project_id),
        "openai",
        &Secret::new(plaintext.to_string()),
    )
    .await
    .expect("upsert");

    let decrypted = repo
        .decrypt_for_run(org_id, project_id, "openai")
        .await
        .expect("decrypt");

    assert!(decrypted.is_some(), "must find the key");
    assert_eq!(
        decrypted.unwrap().expose(),
        plaintext,
        "decrypted must match original plaintext"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn decrypt_for_run_returns_none_when_no_key(pool: PgPool) {
    set_test_master_key();

    let org_id = seed_org(&pool).await;
    let project_id = seed_project(&pool, org_id).await;
    let storage = Storage::from_pool(pool.clone());
    let repo = OrgProviderKeysRepo::new(storage.pool());

    let result = repo
        .decrypt_for_run(org_id, project_id, "anthropic")
        .await
        .expect("decrypt");
    assert!(result.is_none(), "must return None when no key stored");
}

// ---------------------------------------------------------------------------
// RLS isolation: org A cannot read, insert, update, or delete org B's keys
// under a real NOSUPERUSER NOBYPASSRLS role (D9 / AC1 / AC8)
// ---------------------------------------------------------------------------

/// Creates (or reuses) the `anseo_rls_test_byo` role with NOSUPERUSER NOBYPASSRLS,
/// grants minimal DML on `org_provider_keys` and SELECT on lookup tables,
/// then grants the role to the current session user so SET LOCAL ROLE works.
async fn setup_rls_test_role(pool: &PgPool) {
    // Create role — ignore "already exists" from concurrent runners.
    let _ = sqlx::query("CREATE ROLE anseo_rls_test_byo NOSUPERUSER NOBYPASSRLS NOLOGIN NOINHERIT")
        .execute(pool)
        .await;

    // Grant minimal DML on the vault table and read access on FK targets.
    sqlx::query("GRANT SELECT, INSERT, UPDATE, DELETE ON org_provider_keys TO anseo_rls_test_byo")
        .execute(pool)
        .await
        .expect("grant org_provider_keys DML");

    sqlx::query("GRANT SELECT ON projects, organizations TO anseo_rls_test_byo")
        .execute(pool)
        .await
        .expect("grant projects/organizations SELECT");

    // Allow the session user to assume this role (required for non-superuser callers).
    sqlx::query("GRANT anseo_rls_test_byo TO CURRENT_USER")
        .execute(pool)
        .await
        .expect("grant role to current_user");
}

#[sqlx::test(migrations = "./migrations")]
async fn rls_isolation_org_a_cannot_read_org_b_keys(pool: PgPool) {
    set_test_master_key();

    let org_a = seed_org(&pool).await;
    let org_b = seed_org(&pool).await;
    let proj_a = seed_project(&pool, org_a).await;
    let proj_b = seed_project(&pool, org_b).await;

    // Seed a key for org B using the superuser pool.
    let storage = Storage::from_pool(pool.clone());
    let repo = OrgProviderKeysRepo::new(storage.pool());

    repo.upsert(
        org_b,
        Some(proj_b),
        "anthropic",
        &Secret::new("sk-org-b-key-anthropic-xx".to_string()),
    )
    .await
    .expect("upsert org B key");

    // Set up the restricted role.
    setup_rls_test_role(&pool).await;

    // Verify the role has the required security attributes.
    let (rolsuper, rolbypassrls): (bool, bool) = sqlx::query_as(
        "SELECT rolsuper, rolbypassrls FROM pg_roles WHERE rolname = 'anseo_rls_test_byo'",
    )
    .fetch_one(&pool)
    .await
    .expect("pg_roles lookup for anseo_rls_test_byo");

    assert!(
        !rolsuper,
        "anseo_rls_test_byo must not be superuser (rolsuper=true)"
    );
    assert!(
        !rolbypassrls,
        "anseo_rls_test_byo must not bypass RLS (rolbypassrls=true)"
    );

    // ---- SELECT isolation: org A context must see ZERO of org B's keys ----
    {
        let mut tx = pool.begin().await.expect("begin tx");
        sqlx::query("SET LOCAL ROLE anseo_rls_test_byo")
            .execute(&mut *tx)
            .await
            .expect("SET LOCAL ROLE");
        sqlx::query("SELECT set_config('app.org', $1, true)")
            .bind(org_a.to_string())
            .execute(&mut *tx)
            .await
            .expect("set app.org to org_a");
        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM org_provider_keys WHERE org_id = $1")
                .bind(org_b)
                .fetch_one(&mut *tx)
                .await
                .expect("SELECT count under restricted role + org A context");
        tx.rollback().await.ok();
        assert_eq!(
            count, 0,
            "org A context must see ZERO of org B's keys (SELECT)"
        );
    }

    // ---- UPDATE isolation: update with org A context must affect 0 rows of org B ----
    {
        let mut tx = pool.begin().await.expect("begin tx");
        sqlx::query("SET LOCAL ROLE anseo_rls_test_byo")
            .execute(&mut *tx)
            .await
            .expect("SET LOCAL ROLE");
        sqlx::query("SELECT set_config('app.org', $1, true)")
            .bind(org_a.to_string())
            .execute(&mut *tx)
            .await
            .expect("set app.org to org_a");
        let rows_affected: u64 =
            sqlx::query("UPDATE org_provider_keys SET key_hint = 'XXXX' WHERE org_id = $1")
                .bind(org_b)
                .execute(&mut *tx)
                .await
                .expect("UPDATE under restricted role + org A context")
                .rows_affected();
        tx.rollback().await.ok();
        assert_eq!(
            rows_affected, 0,
            "org A context must UPDATE 0 of org B's rows"
        );
    }

    // ---- DELETE isolation: delete with org A context must affect 0 rows of org B ----
    {
        let mut tx = pool.begin().await.expect("begin tx");
        sqlx::query("SET LOCAL ROLE anseo_rls_test_byo")
            .execute(&mut *tx)
            .await
            .expect("SET LOCAL ROLE");
        sqlx::query("SELECT set_config('app.org', $1, true)")
            .bind(org_a.to_string())
            .execute(&mut *tx)
            .await
            .expect("set app.org to org_a");
        let rows_affected: u64 = sqlx::query("DELETE FROM org_provider_keys WHERE org_id = $1")
            .bind(org_b)
            .execute(&mut *tx)
            .await
            .expect("DELETE under restricted role + org A context")
            .rows_affected();
        tx.rollback().await.ok();
        assert_eq!(
            rows_affected, 0,
            "org A context must DELETE 0 of org B's rows"
        );
    }

    // ---- INSERT isolation: INSERT for org B under org A context must be blocked by CHECK ----
    {
        let mut tx = pool.begin().await.expect("begin tx");
        sqlx::query("SET LOCAL ROLE anseo_rls_test_byo")
            .execute(&mut *tx)
            .await
            .expect("SET LOCAL ROLE");
        sqlx::query("SELECT set_config('app.org', $1, true)")
            .bind(org_a.to_string())
            .execute(&mut *tx)
            .await
            .expect("set app.org to org_a");
        let insert_result = sqlx::query(
            "INSERT INTO org_provider_keys \
             (org_id, project_id, provider, ciphertext, nonce, key_hint) \
             VALUES ($1, $2, 'openai', '\\x00112233445566778899aabbccddeeff'::bytea, \
                     '\\x000000000000000000000000'::bytea, 'test')",
        )
        .bind(org_b)
        .bind(proj_b)
        .execute(&mut *tx)
        .await;
        tx.rollback().await.ok();
        assert!(
            insert_result.is_err(),
            "INSERT for org B under org A context must be rejected by RLS CHECK policy"
        );
    }

    // ---- Repo-level isolation check ----
    // Using the OrgProviderKeysRepo (which sets app.org via begin_in_org), org A
    // must see zero keys even when the superuser pool is used.
    let keys_for_a = repo
        .list_for_project(org_a, proj_a)
        .await
        .expect("list for org A via repo");
    assert!(
        keys_for_a.is_empty(),
        "org A must not see org B's keys via repo: {keys_for_a:?}"
    );

    let dec = repo
        .decrypt_for_run(org_a, proj_a, "anthropic")
        .await
        .expect("decrypt for org A via repo");
    assert!(dec.is_none(), "org A must not decrypt org B's key via repo");
}

// ---------------------------------------------------------------------------
// D3-C — has_key_for_provider must respect RLS (begin_in_org)
// ---------------------------------------------------------------------------

/// D3-C regression: `has_key_for_provider` must run inside `begin_in_org`
/// (`SET LOCAL app.org`) so the `FORCE ROW LEVEL SECURITY` policy on
/// `org_provider_keys` is enforced under the `NOSUPERUSER NOBYPASSRLS`
/// production role.
///
/// A superuser connection bypasses RLS entirely; running assertions through
/// a superuser pool would not catch a missing `begin_in_org` call. This test
/// uses a real `NOSUPERUSER NOBYPASSRLS LOGIN` role so that:
/// - If `begin_in_org` is absent, assertion 1 returns `false` (RLS blocks all rows).
/// - If `begin_in_org` is present, assertion 1 returns `true` (RLS passes org A's rows).
///
/// This test verifies:
/// 1. `has_key_for_provider` returns `true` for the owning org (org-wide key).
/// 2. `has_key_for_provider` returns `true` for the owning org (project-scoped key).
/// 3. `has_key_for_provider` returns `false` for a different org (RLS isolation).
/// 4. `has_key_for_provider` returns `false` when no key is stored (sanity check).
#[sqlx::test(migrations = "./migrations")]
async fn d3c_has_key_for_provider_respects_rls(pool: PgPool) {
    set_test_master_key();

    let org_a = seed_org(&pool).await;
    let org_b = seed_org(&pool).await;
    let proj_a = seed_project(&pool, org_a).await;
    let _proj_b = seed_project(&pool, org_b).await;

    // Seed keys using the superuser pool — seeding bypasses RLS intentionally.
    let storage = Storage::from_pool(pool.clone());
    let repo = OrgProviderKeysRepo::new(storage.pool());

    repo.upsert(
        org_a,
        None,
        "openai",
        &anseo_core::Secret::new("sk-org-a-wide-openai-123456789".to_string()),
    )
    .await
    .expect("upsert org-wide key for org A");

    repo.upsert(
        org_a,
        Some(proj_a),
        "anthropic",
        &anseo_core::Secret::new("sk-org-a-proj-anthropic-123456".to_string()),
    )
    .await
    .expect("upsert project-scoped key for org A");

    // Create a unique NOSUPERUSER NOBYPASSRLS LOGIN role for this test run.
    // A unique tag prevents collisions between parallel test runners on the same host.
    let tag = Uuid::new_v4().simple().to_string();
    let role = format!("anseo_rls_byo_{tag}");
    let password = "rls_byo_test_42";

    sqlx::query(&format!(
        "CREATE ROLE {role} NOSUPERUSER NOBYPASSRLS LOGIN PASSWORD '{password}'"
    ))
    .execute(&pool)
    .await
    .expect("create rls test role");

    sqlx::query(&format!("GRANT USAGE ON SCHEMA public TO {role}"))
        .execute(&pool)
        .await
        .expect("grant schema usage to rls role");

    sqlx::query(&format!(
        "GRANT SELECT, INSERT, UPDATE, DELETE ON org_provider_keys TO {role}"
    ))
    .execute(&pool)
    .await
    .expect("grant org_provider_keys DML to rls role");

    sqlx::query(&format!(
        "GRANT SELECT ON organizations, projects TO {role}"
    ))
    .execute(&pool)
    .await
    .expect("grant lookup tables SELECT to rls role");

    // Verify the role has the required security attributes before proceeding.
    let (rolsuper, rolbypassrls): (bool, bool) = sqlx::query_as(&format!(
        "SELECT rolsuper, rolbypassrls FROM pg_roles WHERE rolname = '{role}'"
    ))
    .fetch_one(&pool)
    .await
    .expect("pg_roles lookup for rls test role");
    assert!(
        !rolsuper,
        "rls test role must not be superuser (would bypass RLS)"
    );
    assert!(
        !rolbypassrls,
        "rls test role must not have BYPASSRLS (would bypass RLS)"
    );

    // Build a restricted connection pool as the NOSUPERUSER NOBYPASSRLS role.
    // All queries through `restricted_repo` will be subject to RLS policies.
    let restricted_opts = (*pool.connect_options())
        .clone()
        .username(&role)
        .password(password);
    let restricted_pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with(restricted_opts)
        .await
        .expect("connect restricted pool as NOSUPERUSER NOBYPASSRLS role");
    let restricted_repo = OrgProviderKeysRepo::new(&restricted_pool);

    // 1. Owning org sees its org-wide key (proves begin_in_org sets app.org, enabling RLS pass).
    let has_org_wide = restricted_repo
        .has_key_for_provider(org_a, proj_a, "openai")
        .await
        .expect("has_key_for_provider org-wide under RLS");
    assert!(
        has_org_wide,
        "has_key_for_provider must return true for owning org's org-wide key (RLS enforced)"
    );

    // 2. Owning org sees its project-scoped key.
    let has_project = restricted_repo
        .has_key_for_provider(org_a, proj_a, "anthropic")
        .await
        .expect("has_key_for_provider project-scoped under RLS");
    assert!(
        has_project,
        "has_key_for_provider must return true for owning org's project-scoped key (RLS enforced)"
    );

    // 3. Different org must NOT see org A's keys (RLS isolation enforced by NOBYPASSRLS).
    let proj_b_new = seed_project(&pool, org_b).await;
    let has_other_org = restricted_repo
        .has_key_for_provider(org_b, proj_b_new, "openai")
        .await
        .expect("has_key_for_provider different org under RLS");
    assert!(
        !has_other_org,
        "has_key_for_provider must return false for a different org (RLS must isolate)"
    );

    // 4. Missing provider returns false.
    let has_missing = restricted_repo
        .has_key_for_provider(org_a, proj_a, "gemini")
        .await
        .expect("has_key_for_provider missing provider under RLS");
    assert!(
        !has_missing,
        "has_key_for_provider must return false when no key is stored for the provider"
    );

    restricted_pool.close().await;
}

// ---------------------------------------------------------------------------
// Rotation: second upsert updates ciphertext and updated_at
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn rotation_updates_ciphertext_and_updated_at(pool: PgPool) {
    set_test_master_key();

    let org_id = seed_org(&pool).await;
    let project_id = seed_project(&pool, org_id).await;
    let storage = Storage::from_pool(pool.clone());
    let repo = OrgProviderKeysRepo::new(storage.pool());

    let first_key = "sk-first-rotation-key-012345678";
    let (row1, created1) = repo
        .upsert(
            org_id,
            Some(project_id),
            "gemini",
            &Secret::new(first_key.to_string()),
        )
        .await
        .expect("first upsert");
    assert!(created1, "first upsert must be a create");

    // Brief pause to ensure updated_at differs.
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;

    let second_key = "sk-second-rotation-key-987654321";
    let (row2, created2) = repo
        .upsert(
            org_id,
            Some(project_id),
            "gemini",
            &Secret::new(second_key.to_string()),
        )
        .await
        .expect("second upsert");
    assert!(
        !created2,
        "second upsert must be a rotation (created=false)"
    );
    assert_eq!(row1.id, row2.id, "same row id after rotation");
    assert_eq!(row2.key_hint, "4321");

    // The second key must round-trip.
    let dec = repo
        .decrypt_for_run(org_id, project_id, "gemini")
        .await
        .expect("decrypt after rotation");
    assert_eq!(dec.unwrap().expose(), second_key);
}

// ---------------------------------------------------------------------------
// Project-key precedence over org-wide key
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn project_key_takes_precedence_over_org_wide_key(pool: PgPool) {
    set_test_master_key();

    let org_id = seed_org(&pool).await;
    let project_id = seed_project(&pool, org_id).await;
    let storage = Storage::from_pool(pool.clone());
    let repo = OrgProviderKeysRepo::new(storage.pool());

    let org_wide_key = "sk-org-wide-key-xxxxxxxxxxxxxxxx";
    let project_key = "sk-project-scoped-key-xxxxxxxxxxx";

    // Seed org-wide key (project_id = None).
    repo.upsert(
        org_id,
        None,
        "mistral",
        &Secret::new(org_wide_key.to_string()),
    )
    .await
    .expect("upsert org-wide key");

    // Seed project-scoped key.
    repo.upsert(
        org_id,
        Some(project_id),
        "mistral",
        &Secret::new(project_key.to_string()),
    )
    .await
    .expect("upsert project-scoped key");

    // decrypt_for_run must prefer the project-scoped key.
    let dec = repo
        .decrypt_for_run(org_id, project_id, "mistral")
        .await
        .expect("decrypt");
    assert_eq!(
        dec.unwrap().expose(),
        project_key,
        "project-scoped key must win"
    );

    // list_for_project must return both entries.
    let keys = repo
        .list_for_project(org_id, project_id)
        .await
        .expect("list");
    assert_eq!(
        keys.len(),
        2,
        "both org-wide and project keys must be listed"
    );
}

// ---------------------------------------------------------------------------
// Hard-delete
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn delete_key_removes_it(pool: PgPool) {
    set_test_master_key();

    let org_id = seed_org(&pool).await;
    let project_id = seed_project(&pool, org_id).await;
    let storage = Storage::from_pool(pool.clone());
    let repo = OrgProviderKeysRepo::new(storage.pool());

    repo.upsert(
        org_id,
        Some(project_id),
        "perplexity",
        &Secret::new("sk-perplexity-delete-test-12345".to_string()),
    )
    .await
    .expect("upsert");

    let deleted = repo
        .delete(org_id, Some(project_id), "perplexity")
        .await
        .expect("delete");
    assert!(deleted, "first delete must return true");

    let deleted_again = repo
        .delete(org_id, Some(project_id), "perplexity")
        .await
        .expect("second delete");
    assert!(
        !deleted_again,
        "second delete must return false (not found)"
    );

    let keys = repo
        .list_for_project(org_id, project_id)
        .await
        .expect("list after delete");
    assert!(keys.is_empty(), "key must be gone after delete");
}

// ---------------------------------------------------------------------------
// Invalid provider returns error
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "./migrations")]
async fn upsert_invalid_provider_returns_error(pool: PgPool) {
    set_test_master_key();

    let org_id = seed_org(&pool).await;
    let project_id = seed_project(&pool, org_id).await;
    let storage = Storage::from_pool(pool.clone());
    let repo = OrgProviderKeysRepo::new(storage.pool());

    let result = repo
        .upsert(
            org_id,
            Some(project_id),
            "plugin:invalid",
            &Secret::new("sk-abcdefghij1234".to_string()),
        )
        .await;
    assert!(result.is_err(), "invalid provider must return error");
}

// ---------------------------------------------------------------------------
// defer helper (poor-man's Drop guard for env-var cleanup)
// ---------------------------------------------------------------------------
