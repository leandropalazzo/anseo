//! DB-authoritative brand config + identity re-key on rename.

use anseo_core::{project_id_for_name, prompt_id_for, ProjectId, PromptId};
use anseo_storage::models::{ProjectRow, PromptRow};
use anseo_storage::{tenant::with_org, Storage};
use chrono::Utc;
use serde_json::json;
use sqlx::postgres::PgPoolOptions;
use sqlx::{Executor, PgPool};
use uuid::Uuid;

fn project(name: &str) -> ProjectRow {
    ProjectRow {
        id: project_id_for_name(name),
        name: name.into(),
        organization_id: None,
        tenant_id: None,
        created_at: Utc::now(),
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn brand_update_in_place_and_single_read(pool: PgPool) {
    let storage = Storage::from_pool(pool);
    let row = project("acme");
    let id = storage.projects().insert(&row).await.unwrap();

    let competitors = json!([{ "name": "globex", "variants": ["Globex Inc"] }]);
    storage
        .projects()
        .update_brand(id, "acme", &["Acme Co".into()], &competitors, None)
        .await
        .unwrap();

    let brand = storage.projects().get_brand(id).await.unwrap().unwrap();
    assert_eq!(brand.name, "acme");
    assert_eq!(brand.variants, vec!["Acme Co".to_string()]);
    assert_eq!(brand.competitors, competitors);

    // Exactly one project → get_single_brand resolves it.
    let single = storage
        .projects()
        .get_single_brand()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(single.id, id);
}

#[sqlx::test(migrations = "./migrations")]
async fn single_brand_none_when_multiple_projects(pool: PgPool) {
    let storage = Storage::from_pool(pool);
    storage.projects().insert(&project("acme")).await.unwrap();
    storage.projects().insert(&project("globex")).await.unwrap();
    assert!(storage
        .projects()
        .get_single_brand()
        .await
        .unwrap()
        .is_none());
}

#[sqlx::test(migrations = "./migrations")]
async fn rename_on_empty_rekeys_project_and_prompts(pool: PgPool) {
    let storage = Storage::from_pool(pool);
    let old_id = storage.projects().insert(&project("acme")).await.unwrap();

    // A prompt under the old brand identity.
    let prompt = PromptRow {
        id: prompt_id_for("acme", "headline"),
        project_id: old_id,
        name: "headline".into(),
        text: "Who makes the best widget?".into(),
        tags: Vec::new(),
        organization_id: None,
        tenant_id: None,
        created_at: Utc::now(),
    };
    storage.prompts().insert(&prompt).await.unwrap();

    assert_eq!(
        storage.projects().prompt_run_count(old_id).await.unwrap(),
        0
    );

    let new_name = "zenith";
    let new_id = project_id_for_name(new_name);
    let new_pid = prompt_id_for(new_name, "headline");
    let remap: Vec<(PromptId, PromptId)> = vec![(prompt.id, new_pid)];

    storage
        .projects()
        .rename_on_empty(
            old_id,
            new_id,
            new_name,
            &["Zenith".into()],
            &json!([]),
            None,
            &remap,
        )
        .await
        .unwrap();

    // Old identity gone, new identity present with re-keyed prompt.
    assert!(storage
        .projects()
        .get_brand(old_id)
        .await
        .unwrap()
        .is_none());
    let brand = storage.projects().get_brand(new_id).await.unwrap().unwrap();
    assert_eq!(brand.name, new_name);

    let prompts = storage.prompts().list_by_project(new_id).await.unwrap();
    assert_eq!(prompts.len(), 1);
    assert_eq!(prompts[0].id, new_pid);
    assert_eq!(prompts[0].project_id, new_id);
}

/// Story 44.1 autoreview fix: the identified-tier `contributions` table carries
/// an `ON DELETE RESTRICT` FK to `projects`. A re-key must re-point those rows
/// FIRST, otherwise the final `DELETE FROM projects` (old id) violates the
/// RESTRICT and the whole rename fails once any identified contribution exists.
#[sqlx::test(migrations = "./migrations")]
async fn rename_on_empty_repoints_identified_contributions(pool: PgPool) {
    use anseo_storage::repositories::benchmark_consent::ConsentTier;

    let storage = Storage::from_pool(pool);
    let old_id = storage.projects().insert(&project("acme")).await.unwrap();

    // An identified-tier consent row, then a contribution that references it and
    // the old project id (the RESTRICT FK).
    let repo = storage.benchmark_consent();
    repo.record_optin(old_id, "v1-2026-05-28", Some("op"), None)
        .await
        .unwrap();
    let consent_id = repo
        .record_optin_tier(
            old_id,
            ConsentTier::BrandVisibility,
            "v1-2026-05-28",
            Some("op"),
            None,
        )
        .await
        .unwrap();

    sqlx::query(
        r#"INSERT INTO contributions
           (project_id, project_hmac, consent_record_id, verification_token, terms_version)
           VALUES ($1, $2, $3, $4, $5)"#,
    )
    .bind(old_id)
    .bind("hmac-deadbeef")
    .bind(consent_id)
    .bind("vtok-43-2")
    .bind("v1-2026-05-28")
    .execute(storage.pool())
    .await
    .unwrap();

    // Re-key: must NOT fail on the RESTRICT FK.
    let new_name = "zenith";
    let new_id = project_id_for_name(new_name);
    storage
        .projects()
        .rename_on_empty(
            old_id,
            new_id,
            new_name,
            &["Zenith".into()],
            &json!([]),
            None,
            &[],
        )
        .await
        .expect("re-key must succeed with identified contributions present");

    // The contribution followed to the new project id.
    let moved: i64 = sqlx::query_scalar("SELECT count(*) FROM contributions WHERE project_id = $1")
        .bind(new_id)
        .fetch_one(storage.pool())
        .await
        .unwrap();
    assert_eq!(
        moved, 1,
        "contribution must be re-pointed at the new project id"
    );
    let stale: i64 = sqlx::query_scalar("SELECT count(*) FROM contributions WHERE project_id = $1")
        .bind(old_id)
        .fetch_one(storage.pool())
        .await
        .unwrap();
    assert_eq!(
        stale, 0,
        "no contribution may remain under the old project id"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn rename_preserves_id_when_name_unchanged(pool: PgPool) {
    // Sanity: identity is a pure function of the brand name.
    assert_eq!(project_id_for_name("acme"), project_id_for_name("acme"));
    assert_ne!(project_id_for_name("acme"), project_id_for_name("zenith"));
    let _ = ProjectId::new();
    let _ = pool;
}

#[sqlx::test(migrations = "./migrations")]
async fn rename_on_empty_hosted_rekeys_project_and_prompts(pool: PgPool) {
    let storage = Storage::from_pool(pool);
    let old_id = storage.projects().insert(&project("acme")).await.unwrap();
    let prompt = prompt_id_for("acme", "headline");
    storage
        .prompts()
        .insert(&PromptRow {
            id: prompt,
            project_id: old_id,
            name: "headline".into(),
            text: "q".into(),
            tags: Vec::new(),
            organization_id: None,
            tenant_id: None,
            created_at: Utc::now(),
        })
        .await
        .unwrap();
    let new_id = project_id_for_name("zenith");
    let new_prompt = prompt_id_for("zenith", "headline");
    storage
        .projects()
        .rename_on_empty_hosted(
            old_id,
            new_id,
            "zenith",
            &[],
            &json!([]),
            None,
            &[(prompt, new_prompt)],
        )
        .await
        .unwrap();
    let prompts = storage.prompts().list_by_project(new_id).await.unwrap();
    assert_eq!(prompts.len(), 1);
    assert_eq!(prompts[0].id, new_prompt);
}

#[sqlx::test(migrations = "./migrations")]
async fn rename_covers_every_table_scoped_by_project(pool: PgPool) {
    use anseo_storage::repositories::projects::RENAMED_PROJECT_TABLES;
    let scoped: Vec<String> = sqlx::query_scalar(
        "SELECT c.table_name::text FROM information_schema.columns c \
         JOIN information_schema.tables t USING (table_schema, table_name) \
         WHERE c.table_schema = 'public' AND t.table_type = 'BASE TABLE' \
           AND c.column_name = 'project_id' ORDER BY 1",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let mut covered: Vec<String> = RENAMED_PROJECT_TABLES
        .iter()
        .map(|t| t.to_string())
        .collect();
    // Append-only: a project with verdicts is refused instead.
    covered.push("accuracy_verdicts".into());
    covered.sort();
    assert_eq!(scoped, covered);
}

// ── Story 70.4: the rename keeps every row, or changes nothing ──────────────

const RUNTIME_ROLE: &str = "tenant704_runtime";

fn uuid_of(id: ProjectId) -> Uuid {
    Uuid::from_bytes(id.into_ulid().to_bytes())
}

struct Seeded {
    old: ProjectId,
    new: ProjectId,
    org: Uuid,
    operator: Uuid,
    remap: Vec<(PromptId, PromptId)>,
}

/// A default-organization project with a row in every table a rename updates,
/// except `anonymous_contributions`: its rows need a prompt run, and a project
/// with prompt runs cannot be renamed.
async fn seed_everything(pool: &PgPool) -> Seeded {
    use anseo_storage::repositories::benchmark_consent::ConsentTier;
    use anseo_storage::repositories::org_provider_keys::OrgProviderKeysRepo;
    std::env::set_var(
        "ANSEO_PROVIDER_KEY_MASTER_KEY",
        "QkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkI=",
    );
    let storage = Storage::from_pool(pool.clone());
    let old = storage.projects().insert(&project("acme")).await.unwrap();
    let old_uuid = uuid_of(old);
    let org: Uuid = sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default'")
        .fetch_one(pool)
        .await
        .unwrap();
    // Project-scoped provider keys require projects.organization_id = the key's
    // org (check_org_provider_keys_project_org). Self-host leaves it NULL, so
    // give this project its default organization explicitly to seed such a key.
    sqlx::query("UPDATE projects SET organization_id = $1 WHERE id = $2")
        .bind(org)
        .bind(old_uuid)
        .execute(pool)
        .await
        .unwrap();
    let prompt = prompt_id_for("acme", "headline");
    storage
        .prompts()
        .insert(&PromptRow {
            id: prompt,
            project_id: old,
            name: "headline".into(),
            text: "q".into(),
            tags: Vec::new(),
            organization_id: None,
            tenant_id: None,
            created_at: Utc::now(),
        })
        .await
        .unwrap();
    storage
        .api_keys()
        .insert(old, "k", "hash-704", "prefix")
        .await
        .unwrap();
    let consent = storage
        .benchmark_consent()
        .record_optin_tier(
            old,
            ConsentTier::BrandVisibility,
            "v1-2026-05-28",
            Some("op"),
            None,
        )
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO contributions \
         (project_id, project_hmac, consent_record_id, verification_token, terms_version) \
         VALUES ($1, 'h', $2, 't', 'v1-2026-05-28')",
    )
    .bind(old_uuid)
    .bind(consent)
    .execute(pool)
    .await
    .unwrap();
    OrgProviderKeysRepo::new(pool)
        .upsert(
            org,
            Some(old_uuid),
            "openai",
            &anseo_core::Secret::new("sk-rename-test-key".to_string()),
        )
        .await
        .unwrap();
    for sql in [
        "INSERT INTO schedules (id, project_id, name, cron, prompts, providers) \
         VALUES (gen_random_uuid(), $1, 's', '0 0 * * *', '[]', '[]')",
        "INSERT INTO webhooks (id, project_id, name, target_url, secret_ciphertext, event_kinds) \
         VALUES (gen_random_uuid(), $1, 'w', 'https://example.com', 'c', '[]')",
        "INSERT INTO notification_targets (id, project_id, name, channel, config, event_kinds) \
         VALUES (gen_random_uuid(), $1, 'n', 'slack', '{}', '[]')",
        "INSERT INTO contribution_resolutions (project_id, token_hash, decision) \
         VALUES ($1, 'h', 'resolved')",
        "INSERT INTO etl_jobs (project_id) VALUES ($1)",
        "INSERT INTO alert_rules (project_id, name, condition, target) VALUES ($1, 'a', 'c', 't')",
        "INSERT INTO analytics_migration_state (project_id, batch_size) VALUES ($1, 1)",
        "INSERT INTO audit_runs (id, project_id, target, overall_score, pages_crawled, report) \
         VALUES (gen_random_uuid(), $1, 'https://example.com', 50, 1, '{}')",
        "INSERT INTO crawler_events (project_id, ts, bot_id, path, status, source_adapter, \
         raw_event_id, privacy_mode) VALUES ($1, now(), 'bot', '/', 200, 'test', 'e1', 'raw')",
        "INSERT INTO brand_ground_truth_facts (id, project_id, entity, fact_key, fact_value) \
         VALUES (gen_random_uuid(), $1, 'acme', 'k', 'v')",
    ] {
        sqlx::query(sql)
            .bind(old_uuid)
            .execute(pool)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    sqlx::query(
        "INSERT INTO recommendations (id, project_id, kind, severity, confidence_band, state, \
         summary, payload, traceability, reproducibility_class, input_fingerprint, engine_version) \
         VALUES (gen_random_uuid(), $1, 'k', 's', 'c', 'generated', 's', \
         jsonb_build_object('affected_prompt_id', $2::text), '{}', 'r', 'f', '1')",
    )
    .bind(old_uuid)
    .bind(prompt.to_string())
    .execute(pool)
    .await
    .unwrap();
    let operator: Uuid =
        sqlx::query_scalar("INSERT INTO operators (login) VALUES ('op-704') RETURNING id")
            .fetch_one(pool)
            .await
            .unwrap();
    sqlx::query("INSERT INTO brand_grants (operator_id, project_id, org_id) VALUES ($1, $2, $3)")
        .bind(operator)
        .bind(old_uuid)
        .bind(org)
        .execute(pool)
        .await
        .unwrap();
    let dashboard: Uuid = sqlx::query_scalar(
        "INSERT INTO custom_dashboards (org_id, name) VALUES ($1, 'd') RETURNING id",
    )
    .bind(org)
    .fetch_one(pool)
    .await
    .unwrap();
    // A widget may name its brand as a UUID or as a ULID.
    for brand in [old_uuid.to_string(), old.to_string()] {
        sqlx::query(
            "INSERT INTO dashboard_widgets \
             (org_id, dashboard_id, recipe_id, recipe_version, params, widget_type, x, y, w, h) \
             VALUES ($1, $2, 'r', 1, jsonb_build_object('brand_id', $3::text), 'kpi', 0, 0, 1, 1)",
        )
        .bind(org)
        .bind(dashboard)
        .bind(brand)
        .execute(pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO dashboard_share_links (org_id, dashboard_id, token_hash, authorized_brand_ids) \
         VALUES ($1, $2, decode(repeat('ab', 32), 'hex'), ARRAY[$3::uuid])",
    )
    .bind(org)
    .bind(dashboard)
    .bind(old_uuid)
    .execute(pool)
    .await
    .unwrap();
    Seeded {
        old,
        new: project_id_for_name("zenith"),
        org,
        operator,
        remap: vec![(prompt, prompt_id_for("zenith", "headline"))],
    }
}

async fn rename(storage: &Storage, s: &Seeded) -> Result<(), anseo_storage::Error> {
    storage
        .projects()
        .rename_on_empty(s.old, s.new, "zenith", &[], &json!([]), None, &s.remap)
        .await
}

async fn rows_for(pool: &PgPool, table: &str, id: ProjectId) -> i64 {
    sqlx::query_scalar(&format!(
        "SELECT count(*) FROM {table} WHERE project_id = $1"
    ))
    .bind(uuid_of(id))
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn counts(pool: &PgPool, id: ProjectId) -> Vec<(&'static str, i64)> {
    use anseo_storage::repositories::projects::RENAMED_PROJECT_TABLES;
    let mut out = Vec::new();
    for table in RENAMED_PROJECT_TABLES {
        out.push((*table, rows_for(pool, table, id).await));
    }
    out
}

/// Every row of every table a rename may change.
async fn snapshot(pool: &PgPool) -> Vec<(&'static str, String)> {
    use anseo_storage::repositories::projects::RENAMED_PROJECT_TABLES;
    let mut out = Vec::new();
    for table in RENAMED_PROJECT_TABLES.iter().copied().chain([
        "projects",
        "dashboard_widgets",
        "dashboard_share_links",
    ]) {
        let rows: String = sqlx::query_scalar(&format!(
            "SELECT COALESCE(string_agg(to_jsonb(t)::text, '|' ORDER BY to_jsonb(t)::text), '') \
             FROM {table} t"
        ))
        .fetch_one(pool)
        .await
        .unwrap();
        out.push((table, rows));
    }
    out
}

async fn assert_moved(pool: &PgPool, s: &Seeded, before: &[(&'static str, i64)]) {
    use anseo_storage::repositories::org_provider_keys::OrgProviderKeysRepo;
    assert_eq!(counts(pool, s.new).await, before);
    assert!(counts(pool, s.old).await.iter().all(|(_, n)| *n == 0));

    let key = OrgProviderKeysRepo::new(pool)
        .decrypt_for_run(s.org, uuid_of(s.new), "openai")
        .await
        .unwrap();
    assert_eq!(key.unwrap().expose(), "sk-rename-test-key");

    let granted: Uuid =
        sqlx::query_scalar("SELECT project_id FROM brand_grants WHERE operator_id = $1")
            .bind(s.operator)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(granted, uuid_of(s.new));
    assert!(Storage::from_pool(pool.clone())
        .orgs()
        .has_brand_grant(s.org, s.operator, s.new)
        .await
        .unwrap());

    let widgets: Vec<String> =
        sqlx::query_scalar("SELECT params->>'brand_id' FROM dashboard_widgets")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(widgets, vec![uuid_of(s.new).to_string(); 2]);
    let shared: Vec<Uuid> =
        sqlx::query_scalar("SELECT unnest(authorized_brand_ids) FROM dashboard_share_links")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(shared, vec![uuid_of(s.new)]);
    let affected: String =
        sqlx::query_scalar("SELECT payload->>'affected_prompt_id' FROM recommendations")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(affected, s.remap[0].1.to_string());
    let prompts = Storage::from_pool(pool.clone())
        .prompts()
        .list_by_project(s.new)
        .await
        .unwrap();
    assert_eq!(prompts[0].id, s.remap[0].1);
}

/// A pool acting as a NOSUPERUSER NOBYPASSRLS role that owns nothing.
async fn restricted_pool(admin: &PgPool) -> PgPool {
    admin
        .execute(
            format!(
                "DO $$ BEGIN CREATE ROLE {RUNTIME_ROLE} NOLOGIN NOSUPERUSER NOBYPASSRLS; \
                 EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END $$; \
                 GRANT USAGE ON SCHEMA public TO {RUNTIME_ROLE}; \
                 GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {RUNTIME_ROLE}; \
                 GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO {RUNTIME_ROLE}"
            )
            .as_str(),
        )
        .await
        .unwrap();
    PgPoolOptions::new()
        .max_connections(2)
        .after_connect(|conn, _| {
            Box::pin(async move {
                conn.execute(format!("SET ROLE {RUNTIME_ROLE}").as_str())
                    .await
                    .map(|_| ())
            })
        })
        .connect_with((*admin.connect_options()).clone())
        .await
        .unwrap()
}

fn assert_refused(result: Result<(), anseo_storage::Error>, reason: &str) {
    match result {
        Err(anseo_storage::Error::Conflict(found)) => assert_eq!(found, reason),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn rename_keeps_every_row_and_reference(pool: PgPool) {
    let s = seed_everything(&pool).await;
    let before = counts(&pool, s.old).await;
    assert!(before
        .iter()
        .all(|(table, n)| *n > 0 || *table == "anonymous_contributions"));

    rename(&Storage::from_pool(pool.clone()), &s).await.unwrap();

    assert_moved(&pool, &s, &before).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn rename_keeps_every_row_under_a_restricted_role(pool: PgPool) {
    let s = seed_everything(&pool).await;
    // Row security shows this role only facts recorded under the organization
    // in scope, not facts without one.
    sqlx::query("UPDATE brand_ground_truth_facts SET organization_id = $1")
        .bind(s.org)
        .execute(&pool)
        .await
        .unwrap();
    let before = counts(&pool, s.old).await;
    let runtime = Storage::from_pool(restricted_pool(&pool).await);

    with_org(s.org, rename(&runtime, &s)).await.unwrap();

    assert_moved(&pool, &s, &before).await;
}

#[sqlx::test(migrations = "./migrations")]
async fn rename_refuses_default_org_facts_it_cannot_see(pool: PgPool) {
    use anseo_storage::repositories::projects::RENAME_BLOCKED_BY_UNMOVABLE_ROWS;
    let s = seed_everything(&pool).await;
    let before = snapshot(&pool).await;
    let runtime = Storage::from_pool(restricted_pool(&pool).await);

    assert_refused(
        with_org(s.org, rename(&runtime, &s)).await,
        RENAME_BLOCKED_BY_UNMOVABLE_ROWS,
    );

    assert_eq!(snapshot(&pool).await, before);
}

/// `tenant_org_parent_guard` rejects moving a row that belongs to another
/// organization than the project, in every table of the rename that it guards.
#[sqlx::test(migrations = "./migrations")]
async fn rename_refuses_rows_the_parent_guard_rejects(pool: PgPool) {
    use anseo_storage::repositories::projects::{
        RENAMED_PROJECT_TABLES, RENAME_BLOCKED_BY_UNMOVABLE_ROWS,
    };
    let s = seed_everything(&pool).await;
    let original = counts(&pool, s.old).await;
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO organizations (slug, name) VALUES ('other', 'other') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let guarded: Vec<String> = sqlx::query_scalar(
        "SELECT tgrelid::regclass::text FROM pg_trigger \
         WHERE tgname = 'zz_tenant_org_guard_update' \
           AND tgrelid::regclass::text = ANY ($1) \
           AND tgrelid <> 'anonymous_contributions'::regclass ORDER BY 1",
    )
    .bind(RENAMED_PROJECT_TABLES)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        guarded,
        [
            "alert_rules",
            "api_keys",
            "audit_runs",
            "benchmark_consent",
            "contributions",
            "notification_targets",
            "prompts",
            "recommendations",
            "schedules",
            "webhooks",
        ]
    );
    let storage = Storage::from_pool(pool.clone());

    for table in &guarded {
        // The guard refuses this change too, so make it without the guard.
        pool.execute(
            format!(
                "ALTER TABLE {table} DISABLE TRIGGER zz_tenant_org_guard_update; \
                 UPDATE {table} SET org_id = '{other}'; \
                 ALTER TABLE {table} ENABLE TRIGGER zz_tenant_org_guard_update"
            )
            .as_str(),
        )
        .await
        .unwrap();
        let before = snapshot(&pool).await;

        assert_refused(rename(&storage, &s).await, RENAME_BLOCKED_BY_UNMOVABLE_ROWS);

        assert_eq!(snapshot(&pool).await, before, "{table}");
        sqlx::query(&format!("UPDATE {table} SET org_id = $1"))
            .bind(s.org)
            .execute(&pool)
            .await
            .unwrap();
    }

    // With every row back in the project's organization the rename succeeds.
    rename(&storage, &s).await.unwrap();
    assert_moved(&pool, &s, &original).await;
}

/// A cascading foreign key would delete a row the role cannot see.
#[sqlx::test(migrations = "./migrations")]
async fn rename_refuses_to_cascade_delete_a_hidden_row(pool: PgPool) {
    use anseo_storage::repositories::projects::RENAME_BLOCKED_BY_UNMOVABLE_ROWS;
    let s = seed_everything(&pool).await;
    sqlx::query("UPDATE brand_ground_truth_facts SET organization_id = $1")
        .bind(s.org)
        .execute(&pool)
        .await
        .unwrap();
    // org_provider_keys refuses a key whose org differs from the project's, so
    // seed such a legacy row with that trigger disabled, as the table owner.
    sqlx::query("ALTER TABLE org_provider_keys DISABLE TRIGGER trig_org_provider_keys_project_org")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "WITH other AS (INSERT INTO organizations (slug, name) VALUES ('other', 'other') \
         RETURNING id) \
         INSERT INTO org_provider_keys (org_id, project_id, provider, ciphertext, nonce, key_hint) \
         SELECT id, $1, 'anthropic', decode(repeat('00', 16), 'hex'), \
         decode(repeat('00', 12), 'hex'), 'abcd' FROM other",
    )
    .bind(uuid_of(s.old))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("ALTER TABLE org_provider_keys ENABLE TRIGGER trig_org_provider_keys_project_org")
        .execute(&pool)
        .await
        .unwrap();
    let before = snapshot(&pool).await;
    let runtime = Storage::from_pool(restricted_pool(&pool).await);

    assert_refused(
        with_org(s.org, rename(&runtime, &s)).await,
        RENAME_BLOCKED_BY_UNMOVABLE_ROWS,
    );

    assert_eq!(snapshot(&pool).await, before);
}

#[sqlx::test(migrations = "./migrations")]
async fn rename_refuses_a_project_with_verdicts(pool: PgPool) {
    use anseo_storage::repositories::projects::RENAME_BLOCKED_BY_VERDICTS;
    let s = seed_everything(&pool).await;
    sqlx::query(
        "INSERT INTO accuracy_verdicts (claim_id, entity, status, rationale, org_id, project_id) \
         VALUES (gen_random_uuid(), 'e', 'accurate', 'r', $1, $2)",
    )
    .bind(s.org)
    .bind(uuid_of(s.old))
    .execute(&pool)
    .await
    .unwrap();
    let before = snapshot(&pool).await;

    assert_refused(
        rename(&Storage::from_pool(pool.clone()), &s).await,
        RENAME_BLOCKED_BY_VERDICTS,
    );

    assert_eq!(snapshot(&pool).await, before);
    assert_eq!(rows_for(&pool, "accuracy_verdicts", s.old).await, 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn rename_rolls_back_when_any_step_fails(pool: PgPool) {
    use anseo_storage::repositories::projects::RENAMED_PROJECT_TABLES;
    let s = seed_everything(&pool).await;
    let storage = Storage::from_pool(pool.clone());
    let before = snapshot(&pool).await;
    pool.execute(
        "CREATE FUNCTION fail_704() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE EXCEPTION 'injected failure'; END $$",
    )
    .await
    .unwrap();

    // Statement triggers fire even where a step matches no row. The key move
    // is the `org_provider_keys` entry.
    let mut steps: Vec<(&str, &str)> = RENAMED_PROJECT_TABLES
        .iter()
        .map(|table| (*table, "UPDATE"))
        .collect();
    steps.extend([
        ("dashboard_widgets", "UPDATE"),
        ("dashboard_share_links", "UPDATE"),
        ("recommendations", "UPDATE OF payload"),
        ("prompts", "UPDATE OF id"),
        ("projects", "DELETE"),
    ]);
    for (table, event) in steps {
        pool.execute(
            format!(
                "CREATE TRIGGER fail_704 BEFORE {event} ON {table} \
                 FOR EACH STATEMENT EXECUTE FUNCTION fail_704()"
            )
            .as_str(),
        )
        .await
        .unwrap();
        let error = rename(&storage, &s).await.expect_err(table);
        assert!(
            error.to_string().contains("injected failure"),
            "{table} {event}: {error}"
        );
        pool.execute(format!("DROP TRIGGER fail_704 ON {table}").as_str())
            .await
            .unwrap();
        assert_eq!(snapshot(&pool).await, before, "{table} {event}");
    }

    // The verdict check is a read, so take its table away instead.
    pool.execute("ALTER TABLE accuracy_verdicts RENAME TO verdicts_704")
        .await
        .unwrap();
    rename(&storage, &s).await.expect_err("verdict check");
    assert_eq!(snapshot(&pool).await, before, "verdict check");
}
