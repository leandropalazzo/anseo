//! Story 70.4 — self-host renames. `PUT /v1/setup/brand` moves the project's
//! rows to the new id, or fails and changes nothing; `PUT /v1/prompts/:id`
//! updates the prompt id held by recommendations.

use std::sync::Arc;

use anseo_api::{router, AppState};
use anseo_core::api_key::API_KEY_HEADER;
use anseo_core::secret_store::{AgeFileStore, ChainedStore};
use anseo_core::{
    project_id_for_name, prompt_id_for, provider_secret_key, InMemoryStore, ProjectId, PromptId,
    Secret, SecretStore, SecretStoreError,
};
use anseo_storage::models::{ProjectRow, PromptRow};
use anseo_storage::repositories::org_provider_keys::OrgProviderKeysRepo;
use anseo_storage::repositories::projects::{
    RENAMED_PROJECT_TABLES, RENAME_BLOCKED_BY_UNMOVABLE_ROWS,
};
use anseo_storage::Storage;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use serde_json::{json, Value};
use sqlx::{Executor, PgPool};
use tower::ServiceExt;
use uuid::Uuid;

const URI: &str = "/v1/setup/brand";

fn uuid_of(id: ProjectId) -> Uuid {
    Uuid::from_bytes(id.into_ulid().to_bytes())
}

struct SelfHost {
    api: Router,
    brand: String,
    project: ProjectId,
    prompt: PromptId,
    org: Uuid,
    key: String,
    store: Arc<InMemoryStore>,
    state: AppState,
}

/// A self-host deployment with one default-organization project, which has one
/// prompt and one API key.
async fn self_host(pool: &PgPool, brand: &str) -> SelfHost {
    anseo_core::forbid_keyring();
    std::env::set_var(
        "ANSEO_PROVIDER_KEY_MASTER_KEY",
        "QkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkI=",
    );
    let storage = Storage::from_pool(pool.clone());
    let project = project_id_for_name(brand);
    storage
        .projects()
        .insert(&ProjectRow {
            id: project,
            name: brand.into(),
            organization_id: None,
            tenant_id: None,
            created_at: chrono::Utc::now(),
        })
        .await
        .unwrap();
    let prompt = prompt_id_for(brand, "first");
    storage
        .prompts()
        .insert(&PromptRow {
            id: prompt,
            project_id: project,
            name: "first".into(),
            text: "q".into(),
            tags: Vec::new(),
            organization_id: None,
            tenant_id: None,
            created_at: chrono::Utc::now(),
        })
        .await
        .unwrap();
    let key = anseo_core::api_key::generate();
    storage
        .api_keys()
        .insert(project, "test", &key.sha256_hash, &key.display_prefix)
        .await
        .unwrap();
    let org = sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default'")
        .fetch_one(pool)
        .await
        .unwrap();
    let store = Arc::new(InMemoryStore::new());
    let (events, _) = tokio::sync::broadcast::channel(8);
    let state = AppState::new(
        Arc::new(storage),
        project,
        events,
        Arc::new(brand.to_string()),
    );
    SelfHost {
        api: router(state.clone().with_secret_store(store.clone())),
        brand: brand.into(),
        project,
        prompt,
        org,
        key: key.plaintext,
        store,
        state,
    }
}

impl SelfHost {
    async fn call(
        &self,
        api: &Router,
        method: &str,
        uri: &str,
        brand: &str,
        body: Value,
    ) -> (StatusCode, String) {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header(API_KEY_HEADER, &self.key)
            .header("x-anseo-project", brand)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = api.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn rename(&self, to: &str) -> (StatusCode, String) {
        self.call(&self.api, "PUT", URI, &self.brand, json!({ "name": to }))
            .await
    }
}

/// One row under the project in each `HISTORY` table. Returns the operator that
/// holds the grant.
async fn seed_history(pool: &PgPool, host: &SelfHost) -> Uuid {
    let project = uuid_of(host.project);
    sqlx::query("UPDATE projects SET organization_id = $1 WHERE id = $2")
        .bind(host.org)
        .bind(project)
        .execute(pool)
        .await
        .unwrap();
    OrgProviderKeysRepo::new(pool)
        .upsert(
            host.org,
            Some(project),
            "openai",
            &Secret::new("sk-rename-test-key".to_string()),
        )
        .await
        .unwrap();
    for sql in [
        "INSERT INTO audit_runs (id, project_id, target, overall_score, pages_crawled, report) \
         VALUES (gen_random_uuid(), $1, 'https://example.com', 50, 1, '{}')",
        "INSERT INTO crawler_events (project_id, ts, bot_id, path, status, source_adapter, \
         raw_event_id, privacy_mode) VALUES ($1, now(), 'bot', '/', 200, 'test', 'e1', 'raw')",
        "INSERT INTO brand_ground_truth_facts (id, project_id, entity, fact_key, fact_value) \
         VALUES (gen_random_uuid(), $1, 'e', 'k', 'v')",
        "INSERT INTO contribution_resolutions (project_id, token_hash, decision) \
         VALUES ($1, 'h', 'resolved')",
    ] {
        sqlx::query(sql).bind(project).execute(pool).await.unwrap();
    }
    let operator: Uuid =
        sqlx::query_scalar("INSERT INTO operators (login) VALUES ('op') RETURNING id")
            .fetch_one(pool)
            .await
            .unwrap();
    sqlx::query("INSERT INTO brand_grants (operator_id, project_id, org_id) VALUES ($1, $2, $3)")
        .bind(operator)
        .bind(project)
        .bind(host.org)
        .execute(pool)
        .await
        .unwrap();
    operator
}

const HISTORY: [&str; 6] = [
    "org_provider_keys",
    "audit_runs",
    "crawler_events",
    "brand_ground_truth_facts",
    "contribution_resolutions",
    "brand_grants",
];

/// The project of each row in the `HISTORY` tables, `prompts` and `api_keys`,
/// and the id of every project row.
async fn owners(pool: &PgPool) -> Vec<(String, Vec<Uuid>)> {
    let mut out = Vec::new();
    for table in HISTORY.into_iter().chain(["prompts", "api_keys"]) {
        let ids = sqlx::query_scalar(&format!("SELECT project_id FROM {table}"))
            .fetch_all(pool)
            .await
            .unwrap();
        out.push((table.to_string(), ids));
    }
    let projects = sqlx::query_scalar("SELECT id FROM projects ORDER BY id")
        .fetch_all(pool)
        .await
        .unwrap();
    out.push(("projects".into(), projects));
    out
}

fn assert_no_database_text(text: &str) {
    let lower = text.to_lowercase();
    for leak in [
        "duplicate key",
        "constraint",
        "violates",
        "database error",
        "select ",
        "insert ",
        "delete from",
        "injected",
        "_pkey",
        "_fkey",
    ] {
        assert!(!lower.contains(leak), "{leak}: {text}");
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn rename_keeps_history_keys_grants_and_references(pool: PgPool) {
    let host = self_host(&pool, "keep-before").await;
    let operator = seed_history(&pool, &host).await;
    let dashboard: Uuid = sqlx::query_scalar(
        "INSERT INTO custom_dashboards (org_id, name) VALUES ($1, 'd') RETURNING id",
    )
    .bind(host.org)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO dashboard_widgets \
         (org_id, dashboard_id, recipe_id, recipe_version, params, widget_type, x, y, w, h) \
         VALUES ($1, $2, 'r', 1, jsonb_build_object('brand_id', $3::text), 'kpi', 0, 0, 1, 1)",
    )
    .bind(host.org)
    .bind(dashboard)
    .bind(uuid_of(host.project).to_string())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO dashboard_share_links (org_id, dashboard_id, token_hash, authorized_brand_ids) \
         VALUES ($1, $2, decode(repeat('cd', 32), 'hex'), ARRAY[$3::uuid])",
    )
    .bind(host.org)
    .bind(dashboard)
    .bind(uuid_of(host.project))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO recommendations (id, project_id, kind, severity, confidence_band, state, \
         summary, payload, traceability, reproducibility_class, input_fingerprint, engine_version) \
         VALUES (gen_random_uuid(), $1, 'k', 's', 'c', 'generated', 's', \
         jsonb_build_object('affected_prompt_id', $2::text), '{}', 'r', 'f', '1')",
    )
    .bind(uuid_of(host.project))
    .bind(host.prompt.to_string())
    .execute(&pool)
    .await
    .unwrap();

    let (status, text) = host.rename("keep-after").await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let new = project_id_for_name("keep-after");
    let new_uuid = uuid_of(new);
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["project_id"], new.to_string());
    assert_eq!(body["restart_required"], true);

    for (table, ids) in owners(&pool).await {
        assert_eq!(ids, vec![new_uuid], "{table}");
    }
    let moved = OrgProviderKeysRepo::new(&pool)
        .decrypt_for_run(host.org, new_uuid, "openai")
        .await
        .unwrap();
    assert_eq!(moved.unwrap().expose(), "sk-rename-test-key");
    assert!(Storage::from_pool(pool.clone())
        .orgs()
        .has_brand_grant(host.org, operator, new)
        .await
        .unwrap());
    let widget: String = sqlx::query_scalar("SELECT params->>'brand_id' FROM dashboard_widgets")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(widget, new_uuid.to_string());
    let shared: Vec<Uuid> =
        sqlx::query_scalar("SELECT authorized_brand_ids FROM dashboard_share_links")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(shared, vec![new_uuid]);
    let recommendation: (Uuid, String) =
        sqlx::query_as("SELECT project_id, payload->>'affected_prompt_id' FROM recommendations")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        recommendation,
        (new_uuid, prompt_id_for("keep-after", "first").to_string())
    );
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn single_prompt_rename_updates_its_recommendations(pool: PgPool) {
    let host = self_host(&pool, "one-prompt").await;
    sqlx::query(
        "INSERT INTO recommendations (id, project_id, kind, severity, confidence_band, state, \
         summary, payload, traceability, reproducibility_class, input_fingerprint, engine_version) \
         VALUES (gen_random_uuid(), $1, 'k', 's', 'c', 'generated', 's', \
         jsonb_build_object('affected_prompt_id', $2::text), '{}', 'r', 'f', '1')",
    )
    .bind(uuid_of(host.project))
    .bind(host.prompt.to_string())
    .execute(&pool)
    .await
    .unwrap();

    let (status, text) = host
        .call(
            &host.api,
            "PUT",
            &format!("/v1/prompts/{}", host.prompt),
            &host.brand,
            json!({"name": "second", "text": "q"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{text}");

    let affected: String =
        sqlx::query_scalar("SELECT payload->>'affected_prompt_id' FROM recommendations")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(affected, prompt_id_for("one-prompt", "second").to_string());
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn rename_with_prompt_runs_or_verdicts_is_refused(pool: PgPool) {
    let host = self_host(&pool, "judged").await;
    seed_history(&pool, &host).await;
    sqlx::query(
        "INSERT INTO accuracy_verdicts (claim_id, entity, status, rationale, org_id, project_id) \
         VALUES (gen_random_uuid(), 'e', 'accurate', 'r', $1, $2)",
    )
    .bind(host.org)
    .bind(uuid_of(host.project))
    .execute(&pool)
    .await
    .unwrap();
    let before = owners(&pool).await;

    let (status, text) = host.rename("judged-after").await;
    assert_eq!(status, StatusCode::CONFLICT, "{text}");
    assert!(text.contains("rename_blocked_has_verdicts"), "{text}");
    assert_eq!(owners(&pool).await, before);

    sqlx::query(
        "INSERT INTO prompt_runs (id, prompt_id, provider, provider_model_version, started_at, \
         status) VALUES (gen_random_uuid(), $1, 'openai', 'm', now(), 'ok')",
    )
    .bind(Uuid::from_bytes(host.prompt.into_ulid().to_bytes()))
    .execute(&pool)
    .await
    .unwrap();
    let (status, text) = host.rename("judged-after").await;
    assert_eq!(status, StatusCode::CONFLICT, "{text}");
    assert!(text.contains("rename_blocked_has_runs"), "{text}");
    assert_eq!(owners(&pool).await, before);
}

/// A secret store that cannot be read.
struct BrokenStore;

impl SecretStore for BrokenStore {
    fn get(&self, _: &str) -> Result<Secret, SecretStoreError> {
        Err(SecretStoreError::InvalidPassphrase)
    }
    fn set(&self, _: &str, _: Secret) -> Result<(), SecretStoreError> {
        Err(SecretStoreError::InvalidPassphrase)
    }
    fn remove(&self, _: &str) -> Result<(), SecretStoreError> {
        Err(SecretStoreError::InvalidPassphrase)
    }
    fn backend_name(&self) -> &'static str {
        "broken"
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn rename_is_refused_while_the_secret_store_holds_project_secrets(pool: PgPool) {
    let host = self_host(&pool, "secretive").await;
    let before = owners(&pool).await;
    for key in [
        provider_secret_key(&host.project.to_string(), "openai"),
        anseo_benchmark::kek_secret_key(&host.project.to_string()),
        anseo_benchmark::kek_secret_key(&uuid_of(host.project).to_string()),
    ] {
        host.store.set(&key, Secret::new("sk-held-secret")).unwrap();
        let (status, text) = host.rename("secretive-after").await;
        assert_eq!(status, StatusCode::CONFLICT, "{key}: {text}");
        assert!(text.contains("rename_blocked_has_secrets"), "{text}");
        assert!(text.contains("remove them"), "{text}");
        assert!(!text.contains("sk-held-secret"), "{text}");
        assert_eq!(owners(&pool).await, before);
        assert_eq!(host.store.get(&key).unwrap().expose(), "sk-held-secret");
        host.store.remove(&key).unwrap();
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn rename_is_refused_when_the_secret_store_cannot_be_read(pool: PgPool) {
    let host = self_host(&pool, "locked").await;
    let before = owners(&pool).await;
    // A damaged secrets file beside a leg that answers "not found", as in the
    // default chain.
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("secrets.age");
    std::fs::write(&file, b"not an age file").unwrap();
    let chain = ChainedStore::new(vec![
        Box::new(AgeFileStore::at(file)),
        Box::new(InMemoryStore::new()),
    ]);
    let stores: [Arc<dyn SecretStore>; 2] = [Arc::new(BrokenStore), Arc::new(chain)];
    for store in stores {
        let api = router(host.state.clone().with_secret_store(store));
        let body = json!({"name": "locked-after"});
        let (status, text) = host.call(&api, "PUT", URI, &host.brand, body).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{text}");
        assert!(text.contains("secret_store_unavailable"), "{text}");
        assert_eq!(owners(&pool).await, before);
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn rename_carries_the_ingest_rate_limit_window(pool: PgPool) {
    let host = self_host(&pool, "throttled").await;
    let ingest = || json!({"prompt_slug": "undeclared", "provider": "openai", "model": "m", "response_text": "x"});
    let uri = "/v1/ingest/run";
    for _ in 0..59 {
        let (status, text) = host
            .call(&host.api, "POST", uri, "throttled", ingest())
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{text}");
    }
    let (status, text) = host.rename("throttled-after").await;
    assert_eq!(status, StatusCode::OK, "{text}");

    // Exactly one request of the window is left.
    for expected in [
        StatusCode::UNPROCESSABLE_ENTITY,
        StatusCode::TOO_MANY_REQUESTS,
    ] {
        let (status, text) = host
            .call(&host.api, "POST", uri, "throttled-after", ingest())
            .await;
        assert_eq!(status, expected, "{text}");
    }
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn rename_to_a_taken_name_is_a_clean_conflict(pool: PgPool) {
    let host = self_host(&pool, "mine").await;
    Storage::from_pool(pool.clone())
        .projects()
        .insert(&ProjectRow {
            id: project_id_for_name("theirs"),
            name: "theirs".into(),
            organization_id: None,
            tenant_id: None,
            created_at: chrono::Utc::now(),
        })
        .await
        .unwrap();
    let before = owners(&pool).await;

    let (status, text) = host.rename("theirs").await;

    assert_eq!(status, StatusCode::CONFLICT, "{text}");
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["error"], "project_exists");
    assert_eq!(
        body["message"],
        "the project name `theirs` is not available"
    );
    assert_no_database_text(&text);
    assert_eq!(owners(&pool).await, before);
}

/// Every row of `projects` and of every table that carries `project_id`, except
/// `api_keys.last_used_at`, which authentication updates in the background.
async fn snapshot(pool: &PgPool) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    for table in RENAMED_PROJECT_TABLES
        .iter()
        .copied()
        .chain(["accuracy_verdicts", "projects"])
    {
        let rows = sqlx::query_scalar(&format!(
            "SELECT COALESCE(string_agg(r, '|' ORDER BY r), '') \
             FROM (SELECT (to_jsonb(t) - 'last_used_at')::text AS r FROM {table} t) rows"
        ))
        .fetch_one(pool)
        .await
        .unwrap();
        out.push((table, rows));
    }
    out
}

/// `tenant_org_parent_guard` rejects moving a row whose `org_id` differs from
/// the project's. The rename answers 409 `rename_blocked_unmovable_rows` and
/// rolls back.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn rename_rejected_by_the_parent_guard_rolls_back(pool: PgPool) {
    let host = self_host(&pool, "guarded").await;
    seed_history(&pool, &host).await;
    let other: Uuid = sqlx::query_scalar(
        "INSERT INTO organizations (slug, name) VALUES ('other', 'other') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();

    for (table, insert) in [
        (
            "recommendations",
            "INSERT INTO recommendations (id, project_id, org_id, kind, severity, \
             confidence_band, state, summary, payload, traceability, reproducibility_class, \
             input_fingerprint, engine_version) VALUES (gen_random_uuid(), $1, $2, 'k', 's', \
             'c', 'generated', 's', '{}', '{}', 'r', 'f', '1')",
        ),
        (
            "audit_runs",
            "INSERT INTO audit_runs (id, project_id, org_id, target, overall_score, \
             pages_crawled, report) \
             VALUES (gen_random_uuid(), $1, $2, 'https://example.com', 50, 1, '{}')",
        ),
    ] {
        // The guard refuses this insert too, so seed the row without it.
        let trigger = format!("ALTER TABLE {table} DISABLE TRIGGER zz_tenant_org_guard_insert");
        pool.execute(trigger.as_str()).await.unwrap();
        sqlx::query(insert)
            .bind(uuid_of(host.project))
            .bind(other)
            .execute(&pool)
            .await
            .unwrap();
        pool.execute(trigger.replace("DISABLE", "ENABLE").as_str())
            .await
            .unwrap();
        let before = snapshot(&pool).await;

        // The guard, not another constraint, is what rejects the move.
        let new = project_id_for_name("guarded-after");
        let mut tx = pool.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO projects (id, name, organization_id, org_id) \
             SELECT $1, 'guarded-after', organization_id, org_id FROM projects WHERE id = $2",
        )
        .bind(uuid_of(new))
        .bind(uuid_of(host.project))
        .execute(&mut *tx)
        .await
        .unwrap();
        let error = sqlx::query(&format!(
            "UPDATE {table} SET project_id = $1 WHERE project_id = $2"
        ))
        .bind(uuid_of(new))
        .bind(uuid_of(host.project))
        .execute(&mut *tx)
        .await
        .unwrap_err();
        tx.rollback().await.unwrap();
        let error = error.as_database_error().unwrap();
        assert_eq!(error.code().as_deref(), Some("23514"), "{table}");
        assert_eq!(error.constraint(), Some("tenant_org_parent_guard"));

        let error = Storage::from_pool(pool.clone())
            .projects()
            .rename_on_empty(
                host.project,
                new,
                "guarded-after",
                &[],
                &json!([]),
                None,
                &[(host.prompt, prompt_id_for("guarded-after", "first"))],
            )
            .await
            .unwrap_err();
        assert!(
            matches!(
                error,
                anseo_storage::Error::Conflict(RENAME_BLOCKED_BY_UNMOVABLE_ROWS)
            ),
            "{table}: {error:?}"
        );
        assert_eq!(snapshot(&pool).await, before, "{table}");

        let (status, text) = host.rename("guarded-after").await;
        assert_eq!(status, StatusCode::CONFLICT, "{text}");
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap(),
            json!({
                "error": "rename_blocked_unmovable_rows",
                "message": "some of this project's records cannot be moved, \
                            so the brand was not renamed",
            }),
            "{table}"
        );
        assert_no_database_text(&text);
        assert_eq!(snapshot(&pool).await, before, "{table}");

        // The source project still accepts a save under its own name.
        let save = json!({"name": "guarded", "variants": [table]});
        let (status, text) = host.call(&host.api, "PUT", URI, "guarded", save).await;
        assert_eq!(status, StatusCode::OK, "{text}");
        let (status, text) = host
            .call(&host.api, "GET", URI, "guarded", Value::Null)
            .await;
        assert_eq!(status, StatusCode::OK, "{text}");
        let brand: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(brand["project_id"], host.project.to_string());
        assert_eq!(brand["variants"], json!([table]));

        sqlx::query(&format!("DELETE FROM {table} WHERE org_id = $1"))
            .bind(other)
            .execute(&pool)
            .await
            .unwrap();
    }

    // Without those rows the same rename succeeds.
    let (status, text) = host.rename("guarded-after").await;
    assert_eq!(status, StatusCode::OK, "{text}");
}

/// Only the guard's refusal to move a row is a 409. The same SQLSTATE from
/// another constraint, the guard's name with another SQLSTATE, and the guard
/// rejecting the new project row itself still answer 500 `rename_failed`.
#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn other_database_rejections_still_answer_rename_failed(pool: PgPool) {
    let host = self_host(&pool, "rejected").await;
    seed_history(&pool, &host).await;
    let assert_rename_failed = || async {
        let before = snapshot(&pool).await;
        let (status, text) = host.rename("rejected-after").await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{text}");
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap(),
            json!({"error": "rename_failed", "message": "failed to rename the brand"})
        );
        assert_eq!(snapshot(&pool).await, before);
    };

    for (errcode, constraint) in [
        ("check_violation", "another_check"),
        ("raise_exception", "tenant_org_parent_guard"),
    ] {
        pool.execute(
            format!(
                "CREATE OR REPLACE FUNCTION fail_move() RETURNS trigger LANGUAGE plpgsql AS \
                 $$ BEGIN RAISE EXCEPTION 'injected' \
                 USING ERRCODE = '{errcode}', CONSTRAINT = '{constraint}'; END $$; \
                 DROP TRIGGER IF EXISTS fail_move ON audit_runs; \
                 CREATE TRIGGER fail_move AFTER UPDATE ON audit_runs \
                 FOR EACH ROW EXECUTE FUNCTION fail_move()"
            )
            .as_str(),
        )
        .await
        .unwrap();
        assert_rename_failed().await;
    }
    pool.execute("DROP TRIGGER fail_move ON audit_runs")
        .await
        .unwrap();

    // A project whose organization_id and org_id name different organizations.
    // The guard refuses this update too, so make it without the guard.
    pool.execute(
        "ALTER TABLE projects DISABLE TRIGGER zz_tenant_org_guard_update; \
         WITH other AS (INSERT INTO organizations (slug, name) VALUES ('other', 'other') \
         RETURNING id) UPDATE projects SET organization_id = other.id FROM other; \
         ALTER TABLE projects ENABLE TRIGGER zz_tenant_org_guard_update",
    )
    .await
    .unwrap();
    assert_rename_failed().await;

    // With the two organizations equal again, the same rename succeeds.
    pool.execute("UPDATE projects SET organization_id = org_id")
        .await
        .unwrap();
    let (status, text) = host.rename("rejected-after").await;
    assert_eq!(status, StatusCode::OK, "{text}");
}

#[sqlx::test(migrations = "../../crates/storage/migrations")]
async fn failed_renames_answer_without_database_text_and_change_nothing(pool: PgPool) {
    let host = self_host(&pool, "faulty").await;
    seed_history(&pool, &host).await;
    let before = owners(&pool).await;

    // A provider key that cannot be decrypted.
    let broken: Uuid = sqlx::query_scalar(
        "INSERT INTO org_provider_keys (org_id, project_id, provider, ciphertext, nonce, key_hint) \
         VALUES ($1, $2, 'anthropic', decode(repeat('00', 16), 'hex'), \
         decode(repeat('00', 12), 'hex'), 'abcd') RETURNING id",
    )
    .bind(host.org)
    .bind(uuid_of(host.project))
    .fetch_one(&pool)
    .await
    .unwrap();
    let with_broken = owners(&pool).await;
    let (status, text) = host.rename("faulty-after").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{text}");
    assert!(text.contains("vault_unavailable"), "{text}");
    assert_eq!(owners(&pool).await, with_broken);
    sqlx::query("DELETE FROM org_provider_keys WHERE id = $1")
        .bind(broken)
        .execute(&pool)
        .await
        .unwrap();

    // Injected on the final delete: the error a blocking reference raises, then
    // another database error.
    for (errcode, expected, code) in [
        (
            "foreign_key_violation",
            StatusCode::CONFLICT,
            "rename_blocked_unmovable_rows",
        ),
        (
            "raise_exception",
            StatusCode::INTERNAL_SERVER_ERROR,
            "rename_failed",
        ),
    ] {
        pool.execute(
            format!(
                "CREATE OR REPLACE FUNCTION fail_delete() RETURNS trigger LANGUAGE plpgsql AS \
                 $$ BEGIN RAISE EXCEPTION 'injected' USING ERRCODE = '{errcode}'; END $$; \
                 DROP TRIGGER IF EXISTS fail_delete ON projects; \
                 CREATE TRIGGER fail_delete BEFORE DELETE ON projects \
                 FOR EACH ROW EXECUTE FUNCTION fail_delete()"
            )
            .as_str(),
        )
        .await
        .unwrap();
        let (status, text) = host.rename("faulty-after").await;
        assert_eq!(status, expected, "{text}");
        assert!(text.contains(code), "{text}");
        assert_no_database_text(&text);
        assert_eq!(owners(&pool).await, before);
    }
}
