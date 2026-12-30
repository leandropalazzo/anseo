//! Story 70.2 — a tenant row's `org_id` is its owning organization.
//!
//! Covers the write paths in this crate, the backfill, the parent guard,
//! cross-organization discovery, ownership lookups and the Stripe resolver
//! grant. Visibility assertions run after `SET ROLE` to a NOSUPERUSER
//! NOBYPASSRLS role.

use anseo_core::{BrandConfig, CitationId, ClaimId, GroundTruthFactId, MentionId, ProjectId};
use anseo_core::{PromptId, PromptRunId};
use anseo_storage::models::{
    CitationRow, ExtractedClaimRow, GroundTruthFactRow, MentionRow, ProjectRow, PromptRow,
    PromptRunRow,
};
use anseo_storage::repositories::{
    alert_rules::AlertRulesRepo,
    analytics_agent::AnalyticsAgentRepo,
    anonymous_contributions::AnonymousContributionToStore,
    api_keys::ApiKeyRepo,
    audit::AuditRepo,
    benchmark_consent::BenchmarkConsentRepo,
    billing::BillingRepo,
    brand_accuracy::BrandAccuracyRepo,
    citations::CitationRepo,
    contributions::IdentifiedContribution,
    dashboards::DashboardsRepo,
    identity::IdentityRepo,
    mentions::MentionRepo,
    plugin_installs::{NewPluginInstall, PluginInstallsRepo},
    projects::ProjectRepo,
    prompt_runs::PromptRunRepo,
    prompts::PromptRepo,
    recommendations::{NewRecommendation, RecommendationsRepo},
    webhook_deliveries::WebhookDeliveryRepo,
    webhooks::WebhookRepo,
};
use anseo_storage::tenant::{discover_background_work, lookup_project_org, with_org, WorkKind};
use anseo_storage::Storage;
use chrono::{Duration, Utc};
use sqlx::migrate::Migrator;
use sqlx::postgres::PgPoolOptions;
use sqlx::{Executor, PgPool, Row};
use uuid::Uuid;

const RUNTIME_ROLE: &str = "tenant702_runtime";
const MIGRATOR_ROLE: &str = "tenant702_migrator";
const READER_ROLE: &str = "tenant702_reader";
const LAST_PRE_STORY_VERSION: i64 = 20261229030000;
const BACKFILL: &str = include_str!("../migrations/20261229031000_tenant_org_id_backfill.sql");
const VERIFICATION: &str = include_str!("../verification/tenant_org_ambiguous_rows.sql");

/// Tenant tables carrying `org_id` that have a parent the guard checks.
const GUARDED: [&str; 16] = [
    "prompts",
    "prompt_runs",
    "mentions",
    "citations",
    "schedules",
    "schedule_ticks",
    "webhooks",
    "webhook_deliveries",
    "api_keys",
    "notification_targets",
    "benchmark_consent",
    "recommendations",
    "audit_runs",
    "alert_rules",
    "contributions",
    "anonymous_contributions",
];
/// No `org_id` column; policies read `COALESCE(organization_id, tenant_id)`.
const BY_ORGANIZATION_ID: [&str; 2] = ["extracted_claims", "brand_ground_truth_facts"];

async fn default_org(pool: &PgPool) -> Uuid {
    sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default'")
        .fetch_one(pool)
        .await
        .expect("default org")
}

async fn new_org(pool: &PgPool, label: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ($1, $1) RETURNING id")
        .bind(format!("{label}-{}", Uuid::new_v4().simple()))
        .fetch_one(pool)
        .await
        .expect("org")
}

/// One project with a row in every project-scoped table.
struct Chain {
    project: Uuid,
    prompt: Uuid,
    run: Uuid,
    schedule: Uuid,
    webhook: Uuid,
    delivery: Uuid,
    tick: Uuid,
    key_hash: String,
}

/// Seed with explicit values: `org` is the stored `org_id`, `organization` the
/// stored `organization_id` wherever the table has one.
async fn seed_chain(pool: &PgPool, org: Uuid, organization: Option<Uuid>) -> Chain {
    let c = Chain {
        project: Uuid::new_v4(),
        prompt: Uuid::new_v4(),
        run: Uuid::new_v4(),
        schedule: Uuid::new_v4(),
        webhook: Uuid::new_v4(),
        delivery: Uuid::new_v4(),
        tick: Uuid::new_v4(),
        key_hash: format!("hash-{}", Uuid::new_v4().simple()),
    };
    let name = c.project.simple().to_string();
    let exec = |sql: &'static str, id: Uuid, parent: Uuid| {
        let name = name.clone();
        let hash = c.key_hash.clone();
        async move {
            sqlx::query(sql)
                .bind(id)
                .bind(parent)
                .bind(org)
                .bind(organization)
                .bind(name)
                .bind(hash)
                .execute(pool)
                .await
                .unwrap_or_else(|e| panic!("{sql}: {e}"));
        }
    };
    exec(
        "INSERT INTO projects (id, name, org_id, organization_id) VALUES ($1, $5, $3, $4)",
        c.project,
        c.project,
    )
    .await;
    exec(
        "INSERT INTO prompts (id, project_id, name, text, org_id, organization_id) \
         VALUES ($1, $2, $5, 't', $3, $4)",
        c.prompt,
        c.project,
    )
    .await;
    exec(
        "INSERT INTO prompt_runs (id, prompt_id, provider, provider_model_version, started_at, \
         status, org_id, organization_id) VALUES ($1, $2, 'openai', 'm', now(), 'ok', $3, $4)",
        c.run,
        c.prompt,
    )
    .await;
    exec(
        "INSERT INTO mentions (id, prompt_run_id, entity, char_offset, rank, matched_text, \
         org_id, organization_id) VALUES ($1, $2, 'e', 0, 1, 'e', $3, $4)",
        Uuid::new_v4(),
        c.run,
    )
    .await;
    exec(
        "INSERT INTO citations (id, prompt_run_id, domain, org_id, organization_id) \
         VALUES ($1, $2, 'example.com', $3, $4)",
        Uuid::new_v4(),
        c.run,
    )
    .await;
    exec(
        "INSERT INTO extracted_claims (id, prompt_run_id, entity, claim_text, claim_kind, \
         confidence, extractor_lane, organization_id) \
         VALUES ($1, $2, 'e', 'c', 'factual_statement', 50, 'deterministic_sentence', $4)",
        Uuid::new_v4(),
        c.run,
    )
    .await;
    exec(
        "INSERT INTO brand_ground_truth_facts (id, project_id, entity, fact_key, fact_value, \
         organization_id) VALUES ($1, $2, 'e', 'k', 'v', $4)",
        Uuid::new_v4(),
        c.project,
    )
    .await;
    exec(
        "INSERT INTO schedules (id, project_id, name, cron, prompts, providers, org_id, \
         organization_id) VALUES ($1, $2, $5, '* * * * *', '[]', '[]', $3, $4)",
        c.schedule,
        c.project,
    )
    .await;
    exec(
        "INSERT INTO schedule_ticks (id, schedule_id, tick_ts, status, claimed_at, org_id, \
         organization_id) VALUES ($1, $2, now() - interval '2 days', 'claimed', \
         now() - interval '2 days', $3, $4)",
        c.tick,
        c.schedule,
    )
    .await;
    exec(
        "INSERT INTO webhooks (id, project_id, name, target_url, secret_ciphertext, \
         event_kinds, org_id, organization_id) \
         VALUES ($1, $2, $5, 'https://example.com', 's', '[]', $3, $4)",
        c.webhook,
        c.project,
    )
    .await;
    exec(
        "INSERT INTO webhook_deliveries (id, webhook_id, event_id, event_kind, attempt, status, \
         org_id, organization_id) VALUES ($1, $2, gen_random_uuid(), 'k', 1, 'pending', $3, $4)",
        c.delivery,
        c.webhook,
    )
    .await;
    exec(
        "INSERT INTO api_keys (id, project_id, name, sha256_hash, prefix, org_id, \
         organization_id) VALUES ($1, $2, $5, $6, 'p', $3, $4)",
        Uuid::new_v4(),
        c.project,
    )
    .await;
    exec(
        "INSERT INTO notification_targets (id, project_id, name, channel, config, event_kinds, \
         org_id, organization_id) VALUES ($1, $2, $5, 'slack', '{}', '[]', $3, $4)",
        Uuid::new_v4(),
        c.project,
    )
    .await;
    exec(
        "INSERT INTO benchmark_consent (id, project_id, event, terms_version, org_id, \
         organization_id) VALUES ($1, $2, 'optin', 'v1', $3, $4)",
        Uuid::new_v4(),
        c.project,
    )
    .await;
    exec(
        "INSERT INTO recommendations (id, project_id, kind, severity, confidence_band, state, \
         summary, payload, traceability, reproducibility_class, input_fingerprint, \
         engine_version, org_id) \
         VALUES ($1, $2, 'k', 's', 'c', 'generated', 's', '{}', '{}', 'r', $5, '1', $3)",
        Uuid::new_v4(),
        c.project,
    )
    .await;
    exec(
        "INSERT INTO audit_runs (id, project_id, target, overall_score, pages_crawled, report, \
         org_id) VALUES ($1, $2, 't', 1, 1, '{}', $3)",
        Uuid::new_v4(),
        c.project,
    )
    .await;
    exec(
        "INSERT INTO alert_rules (project_id, name, condition, target, org_id) \
         VALUES ($2, $5, 'c', 't', $3)",
        Uuid::new_v4(),
        c.project,
    )
    .await;
    exec(
        "INSERT INTO contributions (id, project_id, project_hmac, consent_record_id, \
         verification_token, terms_version, org_id) VALUES ($1, $2, 'h', \
         (SELECT id FROM benchmark_consent WHERE project_id = $2), 't', 'v1', $3)",
        Uuid::new_v4(),
        c.project,
    )
    .await;
    exec(
        "INSERT INTO anonymous_contributions (id, prompt_run_id, project_id, project_hmac, \
         consent_record_id, terms_version, sealed_payload, org_id) VALUES ($1, \
         (SELECT r.id FROM prompt_runs r JOIN prompts p ON p.id = r.prompt_id \
          WHERE p.project_id = $2), $2, 'h', \
         (SELECT id FROM benchmark_consent WHERE project_id = $2), 'v1', '{}', $3)",
        Uuid::new_v4(),
        c.project,
    )
    .await;
    c
}

/// Every row's owning-organization column and row version, per table.
async fn snapshot(pool: &PgPool) -> Vec<(String, Uuid, Option<Uuid>, String)> {
    let tables = std::iter::once("projects")
        .chain(GUARDED)
        .map(|t| (t, "org_id"))
        .chain(BY_ORGANIZATION_ID.map(|t| (t, "organization_id")));
    let mut all = Vec::new();
    for (table, column) in tables {
        let rows: Vec<(Uuid, Option<Uuid>, String)> = sqlx::query_as(&format!(
            "SELECT id, {column}, xmin::text FROM {table} ORDER BY id"
        ))
        .fetch_all(pool)
        .await
        .expect("snapshot");
        all.extend(
            rows.into_iter()
                .map(|(id, org, xmin)| (table.to_string(), id, org, xmin)),
        );
    }
    all
}

/// The owning organizations stored under one project's chain, per table.
async fn owners(pool: &PgPool, chain: &Chain) -> Vec<(&'static str, Option<Uuid>)> {
    let p = "$1";
    let prompts = format!("SELECT id FROM prompts WHERE project_id = {p}");
    let runs = format!("SELECT id FROM prompt_runs WHERE prompt_id IN ({prompts})");
    let mut out = Vec::new();
    for table in std::iter::once("projects")
        .chain(GUARDED)
        .chain(BY_ORGANIZATION_ID)
    {
        let filter = match table {
            "projects" => format!("id = {p}"),
            "prompt_runs" => format!("prompt_id IN ({prompts})"),
            "mentions" | "citations" | "extracted_claims" => {
                format!("prompt_run_id IN ({runs})")
            }
            "schedule_ticks" => {
                format!("schedule_id IN (SELECT id FROM schedules WHERE project_id = {p})")
            }
            "webhook_deliveries" => {
                format!("webhook_id IN (SELECT id FROM webhooks WHERE project_id = {p})")
            }
            _ => format!("project_id = {p}"),
        };
        let column = if BY_ORGANIZATION_ID.contains(&table) {
            "organization_id"
        } else {
            "org_id"
        };
        let values: Vec<Option<Uuid>> =
            sqlx::query_scalar(&format!("SELECT {column} FROM {table} WHERE {filter}"))
                .bind(chain.project)
                .fetch_all(pool)
                .await
                .expect("owners");
        assert_eq!(values.len(), 1, "{table}");
        out.push((table, values[0]));
    }
    out
}

async fn ensure_role(pool: &PgPool, role: &str) {
    pool.execute(
        format!(
            "DO $$ BEGIN CREATE ROLE {role} NOLOGIN NOSUPERUSER NOBYPASSRLS; \
             EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END $$"
        )
        .as_str(),
    )
    .await
    .expect("role");
}

/// A pool whose connections run as `role`.
async fn pool_as(pool: &PgPool, role: &'static str) -> PgPool {
    PgPoolOptions::new()
        .max_connections(2)
        .after_connect(move |conn, _| {
            Box::pin(async move {
                conn.execute(format!("SET ROLE {role}").as_str())
                    .await
                    .map(|_| ())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await
        .expect("role pool")
}

/// The runtime role of the runbook: DML grants, owns nothing.
async fn runtime_pool(pool: &PgPool) -> PgPool {
    ensure_role(pool, RUNTIME_ROLE).await;
    pool.execute(
        format!(
            "GRANT USAGE ON SCHEMA public TO {RUNTIME_ROLE}; \
             GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {RUNTIME_ROLE}; \
             GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO {RUNTIME_ROLE}"
        )
        .as_str(),
    )
    .await
    .expect("grants");
    pool_as(pool, RUNTIME_ROLE).await
}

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

/// Hand every relation and function to a NOSUPERUSER NOBYPASSRLS role.
async fn transfer_ownership(pool: &PgPool) {
    ensure_role(pool, MIGRATOR_ROLE).await;
    pool.execute(
        format!(
            "GRANT USAGE, CREATE ON SCHEMA public TO {MIGRATOR_ROLE}; \
             DO $$ DECLARE r record; BEGIN \
               FOR r IN SELECT tablename FROM pg_tables WHERE schemaname = 'public' LOOP \
                 EXECUTE format('ALTER TABLE public.%I OWNER TO {MIGRATOR_ROLE}', r.tablename); \
               END LOOP; \
               FOR r IN SELECT viewname FROM pg_views WHERE schemaname = 'public' LOOP \
                 EXECUTE format('ALTER VIEW public.%I OWNER TO {MIGRATOR_ROLE}', r.viewname); \
               END LOOP; \
               FOR r IN SELECT p.oid::regprocedure AS f FROM pg_proc p \
                 WHERE p.pronamespace = 'public'::regnamespace AND NOT EXISTS \
                   (SELECT 1 FROM pg_depend d WHERE d.objid = p.oid AND d.deptype = 'e') LOOP \
                 EXECUTE format('ALTER ROUTINE %s OWNER TO {MIGRATOR_ROLE}', r.f); \
               END LOOP; \
             END $$"
        )
        .as_str(),
    )
    .await
    .expect("ownership");
}

#[sqlx::test(migrations = false)]
async fn backfill_moves_hosted_rows_under_a_non_superuser_owner(pool: PgPool) {
    migrator_through(LAST_PRE_STORY_VERSION)
        .run(&pool)
        .await
        .expect("pre-story migrations");
    let dflt = default_org(&pool).await;
    let a = new_org(&pool, "a").await;
    let b = new_org(&pool, "b").await;

    // Hosted rows as written before this story: organization_id set, org_id default.
    let hosted_a = seed_chain(&pool, dflt, Some(a)).await;
    let hosted_b = seed_chain(&pool, dflt, Some(b)).await;
    let self_host = seed_chain(&pool, dflt, None).await;
    // organization_id along the chain disagrees with the project's.
    let ambiguous = seed_chain(&pool, dflt, Some(a)).await;
    sqlx::query("UPDATE prompts SET organization_id = $1 WHERE id = $2")
        .bind(b)
        .bind(ambiguous.prompt)
        .execute(&pool)
        .await
        .expect("conflict");
    let unknown = seed_chain(&pool, dflt, Some(Uuid::new_v4())).await;
    // Claims and facts were written without an organization_id at all.
    for statement in [
        "UPDATE extracted_claims SET organization_id = NULL WHERE prompt_run_id = $1",
        "UPDATE brand_ground_truth_facts SET organization_id = NULL \
         WHERE project_id = (SELECT p.project_id FROM prompts p \
         JOIN prompt_runs r ON r.prompt_id = p.id WHERE r.id = $1)",
    ] {
        let done = sqlx::query(statement)
            .bind(hosted_a.run)
            .execute(&pool)
            .await
            .expect("legacy claim shape");
        assert_eq!(done.rows_affected(), 1);
    }

    let legacy_rows = snapshot(&pool).await;
    let under_conflicting_prompt = [
        "prompts",
        "prompt_runs",
        "mentions",
        "citations",
        "extracted_claims",
        "anonymous_contributions",
    ];
    transfer_ownership(&pool).await;
    let owner = pool_as(&pool, MIGRATOR_ROLE).await;
    let (superuser, bypass): (bool, bool) =
        sqlx::query_as("SELECT rolsuper, rolbypassrls FROM pg_roles WHERE rolname = current_user")
            .fetch_one(&owner)
            .await
            .expect("role flags");
    assert!(!superuser && !bypass);
    let unscoped: i64 = sqlx::query_scalar("SELECT count(*) FROM projects")
        .fetch_one(&owner)
        .await
        .expect("forced rls");
    assert_eq!(unscoped, 0, "forced row security applies to the owner");

    sqlx::migrate!("./migrations")
        .run(&owner)
        .await
        .expect("story migrations under the owner");

    for (chain, expected) in [(&hosted_a, a), (&hosted_b, b)] {
        for (table, org) in owners(&pool, chain).await {
            assert_eq!(org, Some(expected), "{table}");
        }
    }
    for (table, org) in owners(&pool, &self_host).await {
        let expected = (!BY_ORGANIZATION_ID.contains(&table)).then_some(dflt);
        assert_eq!(org, expected, "self-host {table}");
    }
    for (table, org) in owners(&pool, &unknown).await {
        let untouched = BY_ORGANIZATION_ID.contains(&table) && org.is_some();
        assert!(
            untouched || org == Some(dflt) || org.is_none(),
            "{table}: {org:?}"
        );
    }
    for (table, org) in owners(&pool, &ambiguous).await {
        if under_conflicting_prompt.contains(&table) {
            // Claims keep the organization_id they were written with.
            let expected = if table == "extracted_claims" { a } else { dflt };
            assert_eq!(org, Some(expected), "ambiguous {table}");
        } else {
            assert_eq!(org, Some(a), "unambiguous sibling {table}");
        }
    }

    // Rows moved, per table: hosted A, hosted B and the unambiguous rows of the
    // conflicting chain. Claims and facts of B already named B.
    let mut updated = std::collections::BTreeMap::new();
    for (table, id, org, _) in snapshot(&pool).await {
        let before = legacy_rows
            .iter()
            .find(|row| row.0 == table && row.1 == id)
            .expect("same rows");
        *updated.entry(table).or_insert(0) += i64::from(before.2 != org);
    }
    let expected: std::collections::BTreeMap<String, i64> = std::iter::once("projects")
        .chain(GUARDED)
        .chain(BY_ORGANIZATION_ID)
        .map(|table| {
            let moved = match table {
                "extracted_claims" | "brand_ground_truth_facts" => 1,
                t if under_conflicting_prompt.contains(&t) => 2,
                _ => 3,
            };
            (table.to_string(), moved)
        })
        .collect();
    assert_eq!(updated, expected);

    // The verification query reports the rows left alone: the chain under the
    // conflicting prompt, and everything under the unknown organization.
    let report: Vec<(String, i64)> = sqlx::raw_sql(VERIFICATION)
        .fetch_all(&owner)
        .await
        .expect("verification query")
        .iter()
        .map(|row| (row.get("table_name"), row.get("ambiguous_rows")))
        .collect();
    let expected: std::collections::BTreeMap<String, i64> = std::iter::once("projects")
        .chain(GUARDED)
        .chain(BY_ORGANIZATION_ID)
        .map(|table| {
            let both = under_conflicting_prompt.contains(&table);
            (table.to_string(), 1 + i64::from(both))
        })
        .collect();
    assert_eq!(
        report
            .into_iter()
            .collect::<std::collections::BTreeMap<_, _>>(),
        expected
    );
    let leftovers: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pg_policy WHERE polname = 'tenant_verify_70_2'")
            .fetch_one(&pool)
            .await
            .expect("policies");
    assert_eq!(leftovers, 0, "the verification query leaves nothing behind");

    // A moved key authenticates into the owning organization.
    let runtime = runtime_pool(&pool).await;

    // A project naming no existing organization has no owner: the worker is
    // told to report and skip it, never to run it.
    for (kind, listed) in [(WorkKind::Project, false), (WorkKind::UnownedProject, true)] {
        let found = discover_background_work(&runtime, kind, Utc::now(), None)
            .await
            .expect("discover");
        assert_eq!(
            found.iter().any(|w| w.work_id == unknown.project),
            listed,
            "{kind:?}"
        );
    }
    assert_eq!(
        lookup_project_org(&runtime, unknown.project)
            .await
            .expect("lookup"),
        None
    );
    for (chain, expected) in [(&hosted_a, a), (&self_host, dflt)] {
        let (org, project): (Uuid, Uuid) =
            sqlx::query_as("SELECT org_id, project_id FROM lookup_api_key_by_hash($1)")
                .bind(&chain.key_hash)
                .fetch_one(&runtime)
                .await
                .expect("key");
        assert_eq!((org, project), (expected, chain.project));
    }

    let index: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_indexes \
         WHERE tablename = 'projects' AND indexname = 'projects_organization_id_idx')",
    )
    .fetch_one(&pool)
    .await
    .expect("index");
    assert!(index);
    let leftovers: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pg_policy WHERE polname = 'tenant_backfill_70_2'")
            .fetch_one(&pool)
            .await
            .expect("policies");
    assert_eq!(leftovers, 0);

    // Running it again changes nothing, not even a row version.
    let before = snapshot(&pool).await;
    sqlx::raw_sql(BACKFILL)
        .execute(&owner)
        .await
        .expect("second run");
    assert_eq!(snapshot(&pool).await, before);
}

#[sqlx::test(migrations = false)]
async fn backfill_fails_loudly_and_changes_nothing(pool: PgPool) {
    migrator_through(LAST_PRE_STORY_VERSION)
        .run(&pool)
        .await
        .expect("pre-story migrations");
    let dflt = default_org(&pool).await;
    let a = new_org(&pool, "a").await;
    seed_chain(&pool, dflt, Some(a)).await;
    let before = snapshot(&pool).await;

    async fn failure(pool: &PgPool) -> String {
        sqlx::raw_sql(BACKFILL)
            .execute(pool)
            .await
            .expect_err("the backfill must fail")
            .to_string()
    }

    // A role that can write the tables but cannot see across organizations.
    let runtime = runtime_pool(&pool).await;
    let error = failure(&runtime).await;
    assert!(error.contains("must be owner"), "{error}");
    assert_eq!(snapshot(&pool).await, before);

    transfer_ownership(&pool).await;
    let owner = pool_as(&pool, MIGRATOR_ROLE).await;

    pool.execute("CREATE POLICY hide ON prompts AS RESTRICTIVE USING (true)")
        .await
        .expect("restrictive");
    let error = failure(&owner).await;
    assert!(error.contains("restrictive"), "{error}");
    pool.execute("DROP POLICY hide ON prompts")
        .await
        .expect("drop");
    assert_eq!(snapshot(&pool).await, before);

    // An attributable row that is not updated rolls back the earlier tables too.
    pool.execute(
        "CREATE FUNCTION skip_row() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RETURN NULL; END $$; \
         CREATE TRIGGER skip_row BEFORE UPDATE ON prompts \
         FOR EACH ROW EXECUTE FUNCTION skip_row()",
    )
    .await
    .expect("trigger");
    let error = failure(&owner).await;
    assert!(error.contains("attributable rows"), "{error}");
    assert_eq!(snapshot(&pool).await, before);
}

/// A hosted project as `POST /v1/projects` wrote it before this story: the
/// hosted organization in `org_id`, no `organization_id`, and every child and
/// key still on the default organization.
async fn api_created_project(pool: &PgPool, org: Uuid) -> Chain {
    let chain = seed_chain(pool, default_org(pool).await, None).await;
    sqlx::query("UPDATE projects SET org_id = $1 WHERE id = $2")
        .bind(org)
        .bind(chain.project)
        .execute(pool)
        .await
        .expect("hosted org_id");
    chain
}

async fn organizations_of(pool: &PgPool, project: Uuid) -> (Uuid, Option<Uuid>) {
    sqlx::query_as("SELECT org_id, organization_id FROM projects WHERE id = $1")
        .bind(project)
        .fetch_one(pool)
        .await
        .expect("project")
}

async fn key_owner(pool: &PgPool, hash: &str) -> (Uuid, Uuid) {
    sqlx::query_as("SELECT org_id, project_id FROM lookup_api_key_by_hash($1)")
        .bind(hash)
        .fetch_one(pool)
        .await
        .expect("key")
}

#[sqlx::test(migrations = false)]
async fn backfill_adopts_hosted_projects_without_organization_id(pool: PgPool) {
    migrator_through(LAST_PRE_STORY_VERSION)
        .run(&pool)
        .await
        .expect("pre-story migrations");
    let dflt = default_org(&pool).await;
    let a = new_org(&pool, "a").await;
    let b = new_org(&pool, "b").await;
    let full = api_created_project(&pool, a).await;
    let self_host = seed_chain(&pool, dflt, None).await;
    let contested = api_created_project(&pool, a).await;
    sqlx::query("UPDATE prompts SET organization_id = $1 WHERE id = $2")
        .bind(b)
        .bind(contested.prompt)
        .execute(&pool)
        .await
        .expect("conflict");
    // `rename_on_empty` is for a brand without runs, and it does not move
    // ground-truth facts.
    let renamable = api_created_project(&pool, a).await;
    for sql in [
        "DELETE FROM anonymous_contributions WHERE prompt_run_id = $1",
        "DELETE FROM extracted_claims WHERE prompt_run_id = $1",
        "DELETE FROM mentions WHERE prompt_run_id = $1",
        "DELETE FROM citations WHERE prompt_run_id = $1",
        "DELETE FROM prompt_runs WHERE id = $1",
    ] {
        sqlx::query(sql)
            .bind(renamable.run)
            .execute(&pool)
            .await
            .expect("no runs");
    }
    sqlx::query("DELETE FROM brand_ground_truth_facts WHERE project_id = $1")
        .bind(renamable.project)
        .execute(&pool)
        .await
        .expect("no facts");

    transfer_ownership(&pool).await;
    let owner = pool_as(&pool, MIGRATOR_ROLE).await;

    // A project whose organization_id is not set rolls the whole run back.
    pool.execute(
        "CREATE FUNCTION skip_row() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RETURN NULL; END $$; \
         CREATE TRIGGER skip_row BEFORE UPDATE OF organization_id ON projects \
         FOR EACH ROW EXECUTE FUNCTION skip_row()",
    )
    .await
    .expect("trigger");
    let before = snapshot(&pool).await;
    let error = sqlx::raw_sql(BACKFILL)
        .execute(&owner)
        .await
        .expect_err("the backfill must fail")
        .to_string();
    assert!(
        error.contains("organization_id was set on 0 of 3"),
        "{error}"
    );
    assert_eq!(snapshot(&pool).await, before);
    pool.execute("DROP TRIGGER skip_row ON projects; DROP FUNCTION skip_row()")
        .await
        .expect("drop");

    sqlx::migrate!("./migrations")
        .run(&owner)
        .await
        .expect("story migrations under the owner");

    for (table, org) in owners(&pool, &full).await {
        assert_eq!(org, Some(a), "{table}");
    }
    for chain in [&full, &renamable, &contested] {
        assert_eq!(organizations_of(&pool, chain.project).await, (a, Some(a)));
    }
    assert_eq!(
        organizations_of(&pool, self_host.project).await,
        (dflt, None)
    );
    for (table, org) in owners(&pool, &self_host).await {
        let expected = (!BY_ORGANIZATION_ID.contains(&table)).then_some(dflt);
        assert_eq!(org, expected, "self-host {table}");
    }
    // Same conflict rules as other hosted rows.
    let contested_prompt: Uuid = sqlx::query_scalar("SELECT org_id FROM prompts WHERE id = $1")
        .bind(contested.prompt)
        .fetch_one(&pool)
        .await
        .expect("prompt");
    assert_eq!(contested_prompt, dflt);
    let report: std::collections::BTreeMap<String, i64> = sqlx::raw_sql(VERIFICATION)
        .fetch_all(&owner)
        .await
        .expect("verification query")
        .iter()
        .map(|row| (row.get("table_name"), row.get("ambiguous_rows")))
        .collect();
    assert_eq!(report.get("prompts"), Some(&1), "{report:?}");
    assert_eq!(report.get("projects"), None, "{report:?}");

    let runtime = runtime_pool(&pool).await;
    for (chain, org) in [(&full, a), (&renamable, a), (&self_host, dflt)] {
        assert_eq!(
            key_owner(&runtime, &chain.key_hash).await,
            (org, chain.project)
        );
    }

    // Running it again, now with the guard in place, changes nothing.
    let before = snapshot(&pool).await;
    sqlx::raw_sql(BACKFILL)
        .execute(&owner)
        .await
        .expect("second run");
    assert_eq!(snapshot(&pool).await, before);

    // A brand rename succeeds in the organization's own scope.
    let new_id = anseo_core::project_id_for_name("adopted-renamed");
    let new_prompt = Uuid::new_v4();
    let prompt_id = |id: Uuid| PromptId(ulid::Ulid::from_bytes(id.into_bytes()));
    with_org(a, async {
        ProjectRepo::new(&runtime)
            .rename_on_empty(
                project_id(renamable.project),
                new_id,
                "adopted-renamed",
                &[],
                &serde_json::json!([]),
                None,
                &[(prompt_id(renamable.prompt), prompt_id(new_prompt))],
            )
            .await
    })
    .await
    .expect("rename");
    let renamed = Uuid::from_bytes(new_id.0.to_bytes());
    assert_eq!(organizations_of(&pool, renamed).await, (a, Some(a)));
    let prompt: (Uuid, Uuid) =
        sqlx::query_as("SELECT org_id, project_id FROM prompts WHERE id = $1")
            .bind(new_prompt)
            .fetch_one(&pool)
            .await
            .expect("re-keyed prompt");
    assert_eq!(prompt, (a, renamed));
    assert_eq!(key_owner(&runtime, &renamable.key_hash).await, (a, renamed));

    // A rename never copies a missing organization_id forward.
    let unset = Uuid::new_v4();
    sqlx::query("INSERT INTO projects (id, name, org_id) VALUES ($1, 'unset', $2)")
        .bind(unset)
        .bind(a)
        .execute(&pool)
        .await
        .expect("unset organization_id");
    let new_id = anseo_core::project_id_for_name("stamped-on-rename");
    with_org(a, async {
        ProjectRepo::new(&runtime)
            .rename_on_empty(
                project_id(unset),
                new_id,
                "stamped-on-rename",
                &[],
                &serde_json::json!([]),
                None,
                &[],
            )
            .await
    })
    .await
    .expect("rename");
    assert_eq!(
        organizations_of(&pool, Uuid::from_bytes(new_id.0.to_bytes())).await,
        (a, Some(a))
    );
}

fn rejected_by_guard(result: Result<sqlx::postgres::PgQueryResult, sqlx::Error>, what: &str) {
    let error = result.expect_err(what);
    assert_eq!(
        error
            .as_database_error()
            .and_then(|e| e.constraint().map(str::to_string)),
        Some("tenant_org_parent_guard".to_string()),
        "{what}: {error}"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn guard_rejects_rows_under_another_organizations_parent(pool: PgPool) {
    let dflt = default_org(&pool).await;
    let a = new_org(&pool, "a").await;
    let b = new_org(&pool, "b").await;
    let hosted = seed_chain(&pool, a, Some(a)).await;
    let self_host = seed_chain(&pool, dflt, None).await;

    // The fallback: no tenant scope and no org_id, under a hosted parent.
    let insert = "INSERT INTO prompts (id, project_id, name, text) VALUES ($1, $2, $3, 't')";
    let unscoped = sqlx::query(insert)
        .bind(Uuid::new_v4())
        .bind(hosted.project)
        .bind("fallback")
        .execute(&pool)
        .await;
    rejected_by_guard(unscoped, "default-org fallback");
    sqlx::query(insert)
        .bind(Uuid::new_v4())
        .bind(self_host.project)
        .bind("self-host")
        .execute(&pool)
        .await
        .expect("self-host insert without org_id");

    // Re-attribution of any guarded row is refused, to default or to another org.
    for table in GUARDED {
        for wrong in [dflt, b] {
            let update = sqlx::query(&format!("UPDATE {table} SET org_id = $1 WHERE org_id = $2"))
                .bind(wrong)
                .bind(a)
                .execute(&pool)
                .await;
            rejected_by_guard(update, table);
        }
    }

    let project =
        sqlx::query("INSERT INTO projects (id, name, organization_id) VALUES ($1, 'p', $2)")
            .bind(Uuid::new_v4())
            .bind(a)
            .execute(&pool)
            .await;
    rejected_by_guard(project, "hosted project left in the default organization");

    // Under forced row security, in scope.
    let runtime = runtime_pool(&pool).await;
    let recommendation = "INSERT INTO recommendations (id, project_id, kind, severity, \
        confidence_band, state, summary, payload, traceability, reproducibility_class, \
        input_fingerprint, engine_version, org_id) \
        VALUES ($1, $2, 'k', 's', 'c', 'generated', 's', '{}', '{}', 'r', $3, '1', $4)";
    let as_b = |sql: &'static str, parent: Uuid, org: Uuid| {
        let runtime = runtime.clone();
        async move {
            let mut tx = runtime.begin().await.expect("begin");
            sqlx::query("SELECT set_config('app.org', $1, true)")
                .bind(org.to_string())
                .execute(&mut *tx)
                .await
                .expect("scope");
            let result = sqlx::query(sql)
                .bind(Uuid::new_v4())
                .bind(parent)
                .bind(Uuid::new_v4().to_string())
                .bind(org)
                .execute(&mut *tx)
                .await;
            let scope: String = if result.is_ok() {
                sqlx::query_scalar("SELECT current_setting('app.org', true)")
                    .fetch_one(&mut *tx)
                    .await
                    .expect("scope")
            } else {
                org.to_string()
            };
            assert_eq!(scope, org.to_string(), "the guard restores the scope");
            tx.rollback().await.expect("rollback");
            result
        }
    };
    rejected_by_guard(
        as_b(recommendation, hosted.project, b).await,
        "another organization's project",
    );
    as_b(recommendation, hosted.project, a)
        .await
        .expect("own project");
    // recommendations.project_id has no foreign key.
    as_b(recommendation, Uuid::new_v4(), b)
        .await
        .expect("orphan recommendation");
}

#[sqlx::test(migrations = "./migrations")]
async fn discovery_returns_only_identifiers_per_organization(pool: PgPool) {
    let a = new_org(&pool, "a").await;
    let b = new_org(&pool, "b").await;
    let chain_a = seed_chain(&pool, a, Some(a)).await;
    let chain_b = seed_chain(&pool, b, Some(b)).await;
    let runtime = runtime_pool(&pool).await;

    let visible: i64 = sqlx::query_scalar("SELECT count(*) FROM projects")
        .fetch_one(&runtime)
        .await
        .expect("unscoped");
    assert_eq!(visible, 0);

    let cutoff = Utc::now() - Duration::hours(1);
    for (kind, before, ids) in [
        (
            WorkKind::Project,
            Utc::now(),
            [chain_a.project, chain_b.project],
        ),
        (
            WorkKind::ScheduleProject,
            Utc::now(),
            [chain_a.project, chain_b.project],
        ),
        (
            WorkKind::WebhookDelivery,
            Utc::now(),
            [chain_a.delivery, chain_b.delivery],
        ),
        (WorkKind::StaleTick, cutoff, [chain_a.tick, chain_b.tick]),
    ] {
        let found = discover_background_work(&runtime, kind, before, None)
            .await
            .expect("discover");
        for (id, org) in ids.into_iter().zip([a, b]) {
            assert!(
                found.iter().any(|w| w.work_id == id && w.org_id == org),
                "{kind:?}"
            );
        }
        assert_eq!(found.len(), 2, "{kind:?}");
        let scoped = with_org(a, discover_background_work(&runtime, kind, before, None))
            .await
            .expect("scoped");
        assert_eq!(scoped.len(), 1, "{kind:?}");
        assert_eq!(scoped[0].org_id, a);
    }

    for (project, org) in [(chain_a.project, a), (chain_b.project, b)] {
        assert_eq!(
            lookup_project_org(&runtime, project).await.expect("lookup"),
            Some(org)
        );
    }
    assert_eq!(
        lookup_project_org(&runtime, Uuid::new_v4())
            .await
            .expect("unknown"),
        None
    );

    // Neither function elevates privilege or leaves a scope behind.
    let definer: bool = sqlx::query_scalar(
        "SELECT bool_or(prosecdef) FROM pg_proc \
         WHERE proname IN ('lookup_project_org', 'discover_background_work')",
    )
    .fetch_one(&pool)
    .await
    .expect("functions");
    assert!(!definer);
    let mut tx = runtime.begin().await.expect("begin");
    sqlx::query("SELECT set_config('app.org', $1, true)")
        .bind(a.to_string())
        .execute(&mut *tx)
        .await
        .expect("scope");
    sqlx::query("SELECT count(*) FROM discover_background_work('project', now(), NULL)")
        .execute(&mut *tx)
        .await
        .expect("discover");
    sqlx::query("SELECT lookup_project_org($1)")
        .bind(chain_b.project)
        .execute(&mut *tx)
        .await
        .expect("lookup");
    let seen: Vec<Uuid> = sqlx::query_scalar("SELECT org_id FROM projects")
        .fetch_all(&mut *tx)
        .await
        .expect("projects");
    assert_eq!(seen, [a]);
}

#[sqlx::test(migrations = "./migrations")]
async fn ownership_lookups_agree_under_a_restricted_role(pool: PgPool) {
    let dflt = default_org(&pool).await;
    let a = new_org(&pool, "a").await;
    let b = new_org(&pool, "b").await;
    let hosted = seed_chain(&pool, a, Some(a)).await;
    // Created inside a tenant scope before organization_id was stamped.
    let scoped_only = seed_chain(&pool, a, None).await;
    let self_host = seed_chain(&pool, dflt, None).await;
    let runtime = runtime_pool(&pool).await;

    let billing = BillingRepo::new(&runtime);
    let identity = IdentityRepo::new(&runtime);
    let agent = AnalyticsAgentRepo::new(&runtime);
    for chain in [&hosted, &scoped_only] {
        assert_eq!(
            agent.project_org(chain.project).await.expect("resolve"),
            Some(a)
        );
        let id = anseo_core::ProjectId(ulid::Ulid::from_bytes(*chain.project.as_bytes()));
        for (org, owns) in [(a, true), (b, false), (dflt, false)] {
            assert_eq!(
                billing
                    .verify_project_org(chain.project, org)
                    .await
                    .expect("verify"),
                owns
            );
            assert_eq!(
                identity.project_in_org(org, id).await.expect("in org"),
                owns
            );
        }
    }
    assert_eq!(
        agent.project_org(self_host.project).await.expect("resolve"),
        Some(dflt)
    );
    // Billing never treats the default organization as a hosted owner.
    assert!(!billing
        .verify_project_org(self_host.project, dflt)
        .await
        .expect("verify"));
}

#[sqlx::test(migrations = "./migrations")]
async fn stripe_resolver_is_executable_by_write_roles_only(pool: PgPool) {
    const GRANT_MIGRATION: &str =
        include_str!("../migrations/20261229035000_stripe_resolver_execute_grant.sql");
    const RUNBOOK: &str = include_str!("../../../docs/runbooks/workos-legacy-auth-migration.md");
    const RESOLVER: &str = "resolve_org_by_stripe_customer(text)";
    let may_execute = |role: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, bool>("SELECT has_function_privilege($1, $2, 'EXECUTE')")
                .bind(role)
                .bind(RESOLVER)
                .fetch_one(&pool)
                .await
                .expect("privilege")
        }
    };
    ensure_role(&pool, READER_ROLE).await;
    pool.execute(
        format!(
            "GRANT USAGE ON SCHEMA public TO {READER_ROLE}; \
             GRANT SELECT ON ALL TABLES IN SCHEMA public TO {READER_ROLE}"
        )
        .as_str(),
    )
    .await
    .expect("read-only grants");
    assert!(!may_execute(READER_ROLE).await, "PUBLIC is revoked");
    let (returns, public): (String, bool) = sqlx::query_as(
        "SELECT p.prorettype::regtype::text, \
         EXISTS (SELECT 1 FROM aclexplode(COALESCE(p.proacl, acldefault('f', p.proowner))) a \
                 WHERE a.grantee = 0 AND a.privilege_type = 'EXECUTE') \
         FROM pg_proc p WHERE p.oid = $1::regprocedure",
    )
    .bind(RESOLVER)
    .fetch_one(&pool)
    .await
    .expect("function");
    assert_eq!((returns.as_str(), public), ("uuid", false));

    // Role created after the migration: the runbook statement grants it.
    let provisioning = RUNBOOK
        .lines()
        .find(|line| line.starts_with("GRANT EXECUTE ON FUNCTION resolve_org_by_stripe_customer"))
        .expect("runbook grant")
        .replace("anseo_app", RUNTIME_ROLE);
    let runtime = runtime_pool(&pool).await;
    let denied = sqlx::query("SELECT resolve_org_by_stripe_customer('cus_x')")
        .execute(&runtime)
        .await
        .expect_err("not yet provisioned");
    assert!(denied.to_string().contains("permission denied"), "{denied}");
    pool.execute(provisioning.as_str())
        .await
        .expect("runbook grant");

    let org = new_org(&pool, "stripe").await;
    sqlx::query("INSERT INTO stripe_customer_orgs (stripe_customer_id, org_id) VALUES ($1, $2)")
        .bind("cus_702")
        .bind(org)
        .execute(&pool)
        .await
        .expect("binding");
    assert_eq!(
        BillingRepo::new(&runtime)
            .lookup_org_for_customer("cus_702")
            .await
            .expect("resolve"),
        Some(org)
    );

    // Role that already exists when the migration runs.
    pool.execute(format!("REVOKE EXECUTE ON FUNCTION {RESOLVER} FROM {RUNTIME_ROLE}").as_str())
        .await
        .expect("revoke");
    sqlx::raw_sql(GRANT_MIGRATION)
        .execute(&pool)
        .await
        .expect("grant migration");
    assert!(may_execute(RUNTIME_ROLE).await);
    assert!(!may_execute(READER_ROLE).await, "read-only role denied");

    let config: Vec<String> =
        sqlx::query_scalar("SELECT proconfig FROM pg_proc WHERE oid = $1::regprocedure")
            .bind(RESOLVER)
            .fetch_one(&pool)
            .await
            .expect("config");
    assert_eq!(config, ["search_path=pg_catalog, public"]);
}

/// Tables this crate's repositories insert into with an owning organization.
/// `schedules` and `schedule_ticks` are written by the API and scheduler, and
/// nothing inserts `notification_targets` in production.
fn repository_tables() -> impl Iterator<Item = &'static str> {
    std::iter::once("projects")
        .chain(GUARDED)
        .chain(BY_ORGANIZATION_ID)
        .filter(|t| !matches!(*t, "schedules" | "schedule_ticks" | "notification_targets"))
        .chain(["plugin_installs"])
}

/// Rows per table owned by `org`, and rows owned by anyone else.
async fn ownership_counts(pool: &PgPool, org: Uuid) -> Vec<(&'static str, i64, i64)> {
    let mut out = Vec::new();
    for table in repository_tables() {
        let column = if BY_ORGANIZATION_ID.contains(&table) {
            "organization_id"
        } else {
            "org_id"
        };
        let (owned, other): (i64, i64) = sqlx::query_as(&format!(
            "SELECT count(*) FILTER (WHERE {column} = $1), \
             count(*) FILTER (WHERE {column} IS DISTINCT FROM $1) FROM {table}"
        ))
        .bind(org)
        .fetch_one(pool)
        .await
        .expect("counts");
        out.push((table, owned, other));
    }
    out
}

/// Write through every repository insert path under a new project of `org`;
/// each table must gain rows owned by `org` and none owned by anyone else.
async fn write_through_repositories(db: &PgPool, check: &PgPool, org: Uuid) {
    let now = Utc::now();
    let before = ownership_counts(check, org).await;
    let project = ProjectId::new();
    let projects = ProjectRepo::new(db);
    projects
        .insert(&ProjectRow {
            id: project,
            name: format!("p-{project}"),
            organization_id: Some(org),
            tenant_id: None,
            created_at: now,
        })
        .await
        .expect("project");
    let prompt = PromptId::new();
    PromptRepo::new(db)
        .insert(&PromptRow {
            id: prompt,
            project_id: project,
            name: "n".into(),
            text: "t".into(),
            tags: vec![],
            organization_id: None,
            tenant_id: None,
            created_at: now,
        })
        .await
        .expect("prompt");
    let run = PromptRunId::new();
    PromptRunRepo::new(db)
        .insert(&PromptRunRow {
            id: run,
            prompt_id: prompt,
            provider: "openai".into(),
            provider_model_version: "m".into(),
            provider_region: None,
            started_at: now,
            finished_at: None,
            raw_response: serde_json::json!({}),
            request_parameters: serde_json::json!({}),
            status: "ok".into(),
            error_kind: None,
            organization_id: None,
            tenant_id: None,
            created_at: now,
        })
        .await
        .expect("run");
    MentionRepo::new(db)
        .insert(&MentionRow {
            id: MentionId::new(),
            prompt_run_id: run,
            entity: "e".into(),
            char_offset: 0,
            rank: 1,
            matched_text: "e".into(),
            sentiment_label: None,
            sentiment_score: None,
            sentiment_lane: None,
            organization_id: None,
            tenant_id: None,
            created_at: now,
        })
        .await
        .expect("mention");
    CitationRepo::new(db)
        .insert(&CitationRow {
            id: CitationId::new(),
            prompt_run_id: run,
            url: None,
            domain: "example.com".into(),
            frequency: 1,
            source_type: None,
            organization_id: None,
            tenant_id: None,
            created_at: now,
        })
        .await
        .expect("citation");
    let accuracy = BrandAccuracyRepo::new(db);
    accuracy
        .insert_claim(&ExtractedClaimRow {
            id: ClaimId::new(),
            prompt_run_id: run,
            entity: "e".into(),
            claim_text: "c".into(),
            claim_kind: "factual_statement".into(),
            char_offset: None,
            confidence: 50,
            extractor_lane: "deterministic_sentence".into(),
            organization_id: None,
            tenant_id: None,
            created_at: now,
        })
        .await
        .expect("claim");
    accuracy
        .upsert_ground_truth_fact(&GroundTruthFactRow {
            id: GroundTruthFactId::new(),
            project_id: project,
            entity: "e".into(),
            fact_key: "k".into(),
            fact_value: "v".into(),
            source_url: None,
            source_label: None,
            source_type: None,
            valid_from: None,
            valid_to: None,
            organization_id: None,
            tenant_id: None,
            created_at: now,
        })
        .await
        .expect("fact");
    ApiKeyRepo::new(db)
        .insert(project, "k", &format!("hash-{project}"), "p")
        .await
        .expect("key");
    let webhook = WebhookRepo::new(db)
        .insert(
            project,
            "w",
            "https://example.com",
            "s",
            &serde_json::json!([]),
        )
        .await
        .expect("webhook");
    WebhookDeliveryRepo::new(db)
        .insert_pending(
            webhook,
            Uuid::new_v4(),
            "k",
            1,
            None,
            &serde_json::json!({}),
        )
        .await
        .expect("delivery");
    let consent = BenchmarkConsentRepo::new(db)
        .record_optin(project, "v1", None, None)
        .await
        .expect("consent");
    let storage = Storage::from_pool(db.clone());
    let domain = format!("{}.example", Uuid::new_v4().simple());
    storage
        .entities()
        .upsert(&domain, "Acme", "brand")
        .await
        .expect("entity");
    storage
        .contributions()
        .insert(&IdentifiedContribution {
            project_id: project,
            project_hmac: "h".into(),
            consent_record_id: consent,
            verification_token: "t".into(),
            terms_version: "v1".into(),
            entity_domain: domain,
        })
        .await
        .expect("contribution");
    storage
        .anonymous_contributions()
        .insert(&AnonymousContributionToStore {
            prompt_run_id: run,
            project_id: project,
            project_hmac: "h".into(),
            consent_record_id: consent,
            terms_version: "v1".into(),
            sealed_payload: serde_json::json!({}),
        })
        .await
        .expect("anonymous contribution");
    let project_uuid = Uuid::from_bytes(project.0.to_bytes());
    RecommendationsRepo::new(db)
        .insert(NewRecommendation {
            id: Uuid::new_v4(),
            project_id: project_uuid,
            kind: "k".into(),
            severity: "s".into(),
            confidence_band: "c".into(),
            state: "generated".into(),
            summary: "s".into(),
            payload: serde_json::json!({}),
            traceability: serde_json::json!({}),
            reproducibility_class: "r".into(),
            reproducibility_note: None,
            tags: vec![],
            input_fingerprint: project.to_string(),
            engine_version: "1".into(),
            plugin_source: None,
        })
        .await
        .expect("recommendation");
    AuditRepo::new(db)
        .insert_run(
            Uuid::new_v4(),
            project,
            "t",
            1,
            1,
            None,
            &serde_json::json!({}),
        )
        .await
        .expect("audit");
    AlertRulesRepo::new(db)
        .create(project, "a", "c", "t", &[])
        .await
        .expect("alert");

    PluginInstallsRepo::new(db)
        .insert(NewPluginInstall {
            plugin_name: &format!("plugin-{project}"),
            plugin_version: "1.0.0",
            publisher_pubkey_fingerprint: "f",
            installed_by_actor: "a",
            capability_set: serde_json::json!([]),
            signature_verified: true,
            signing_trust_root: "r",
        })
        .await
        .expect("plugin");

    for ((table, owned, other), (_, owned_before, other_before)) in
        ownership_counts(check, org).await.into_iter().zip(before)
    {
        // Plugin installs have no parent row: only a tenant scope names them.
        if table == "plugin_installs" && anseo_storage::tenant::current_org().is_none() {
            continue;
        }
        assert!(
            owned > owned_before,
            "{table}: no row owned by the organization"
        );
        assert_eq!(other, other_before, "{table}: a row was misattributed");
    }

    // Renaming an empty brand copies the project row under its new id.
    let empty = ProjectId::new();
    projects
        .insert(&ProjectRow {
            id: empty,
            name: format!("empty-{empty}"),
            organization_id: Some(org),
            tenant_id: None,
            created_at: now,
        })
        .await
        .expect("empty project");
    ApiKeyRepo::new(db)
        .insert(empty, "k", &format!("hash-{empty}"), "p")
        .await
        .expect("key");
    let before_rename = ownership_counts(check, org).await;
    let renamed = ProjectId::new();
    projects
        .rename_on_empty(
            empty,
            renamed,
            &format!("renamed-{renamed}"),
            &[],
            &serde_json::json!([]),
            None,
            &[],
        )
        .await
        .expect("rename");
    let stored: (Uuid, Option<Uuid>) =
        sqlx::query_as("SELECT org_id, organization_id FROM projects WHERE id = $1")
            .bind(Uuid::from_bytes(renamed.0.to_bytes()))
            .fetch_one(check)
            .await
            .expect("renamed project");
    assert_eq!(stored, (org, Some(org)), "the copy keeps its organization");
    let after = ownership_counts(check, org).await;
    for ((table, _, other), (_, _, other_before)) in after.into_iter().zip(before_rename) {
        assert_eq!(
            other, other_before,
            "{table}: the rename misattributed a row"
        );
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn every_repository_insert_stamps_the_owning_organization(pool: PgPool) {
    let a = new_org(&pool, "a").await;
    let b = new_org(&pool, "b").await;

    // No tenant scope: the owner comes from the parent row alone.
    write_through_repositories(&pool, &pool, a).await;

    // In scope, under forced row security.
    let runtime = runtime_pool(&pool).await;
    with_org(b, write_through_repositories(&runtime, &pool, b)).await;

    // The brand-creation path takes the scope's organization.
    let brand = |name: &str| BrandConfig {
        name: name.into(),
        variants: vec![],
        site_url: None,
    };
    let scoped = with_org(b, ProjectRepo::new(&runtime).create_project(&brand("Acme")))
        .await
        .expect("create");
    let self_host = ProjectRepo::new(&pool)
        .create_project(&brand("Self"))
        .await
        .expect("self-host create");
    for (id, expected) in [
        (scoped, (b, Some(b))),
        (self_host, (default_org(&pool).await, None)),
    ] {
        let stored: (Uuid, Option<Uuid>) =
            sqlx::query_as("SELECT org_id, organization_id FROM projects WHERE id = $1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .expect("created");
        assert_eq!(stored, expected);
    }
}

/// A hosted project for `org`, as written before this story.
async fn legacy(pool: &PgPool, org: Uuid) -> Chain {
    let dflt = default_org(pool).await;
    seed_chain(pool, dflt, Some(org)).await
}

fn project_id(id: Uuid) -> ProjectId {
    ProjectId(ulid::Ulid::from_bytes(*id.as_bytes()))
}

async fn legacy_tenants(pool: &PgPool) -> [(Uuid, Chain); 2] {
    migrator_through(LAST_PRE_STORY_VERSION)
        .run(pool)
        .await
        .expect("pre-story migrations");
    let a = new_org(pool, "a").await;
    let b = new_org(pool, "b").await;
    let tenants = [(a, legacy(pool, a).await), (b, legacy(pool, b).await)];
    sqlx::migrate!("./migrations")
        .run(pool)
        .await
        .expect("story migrations");
    tenants
}

#[sqlx::test(migrations = false)]
async fn project_in_org_isolates_backfilled_legacy_rows_under_a_non_owner_role(pool: PgPool) {
    let [(a, chain_a), (b, chain_b)] = legacy_tenants(&pool).await;
    let runtime = runtime_pool(&pool).await;
    let (superuser, bypass): (bool, bool) =
        sqlx::query_as("SELECT rolsuper, rolbypassrls FROM pg_roles WHERE rolname = current_user")
            .fetch_one(&runtime)
            .await
            .expect("role flags");
    assert!(!superuser && !bypass);
    let identity = IdentityRepo::new(&runtime);
    for (org, chain, owns) in [
        (a, &chain_a, true),
        (b, &chain_a, false),
        (b, &chain_b, true),
        (a, &chain_b, false),
    ] {
        assert_eq!(
            identity
                .project_in_org(org, project_id(chain.project))
                .await
                .expect("project_in_org"),
            owns
        );
    }
}

#[sqlx::test(migrations = false)]
async fn ownership_callers_resolve_backfilled_legacy_rows(pool: PgPool) {
    let [(a, chain_a), (b, chain_b)] = legacy_tenants(&pool).await;
    let runtime = runtime_pool(&pool).await;
    let billing = BillingRepo::new(&runtime);
    for (org, other, chain) in [(a, b, &chain_a), (b, a, &chain_b)] {
        // The two public callers of resolve_project_org.
        assert_eq!(
            AnalyticsAgentRepo::new(&runtime)
                .project_org(chain.project)
                .await
                .expect("agent"),
            Some(org)
        );
        assert_eq!(
            DashboardsRepo::new(&runtime)
                .project_org(chain.project)
                .await
                .expect("dashboards"),
            Some(org)
        );
        for (candidate, owns) in [(org, true), (other, false)] {
            assert_eq!(
                billing
                    .verify_project_org(chain.project, candidate)
                    .await
                    .expect("verify"),
                owns
            );
        }
    }
}

#[sqlx::test(migrations = false)]
async fn a_contradictory_project_belongs_to_no_organization(pool: PgPool) {
    migrator_through(LAST_PRE_STORY_VERSION)
        .run(&pool)
        .await
        .expect("pre-story migrations");
    let a = new_org(&pool, "a").await;
    let b = new_org(&pool, "b").await;
    // org_id says A, organization_id says B.
    let chain = seed_chain(&pool, a, Some(a)).await;
    sqlx::query("UPDATE projects SET organization_id = $1 WHERE id = $2")
        .bind(b)
        .bind(chain.project)
        .execute(&pool)
        .await
        .expect("contradiction");
    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .expect("story migrations");
    let runtime = runtime_pool(&pool).await;

    assert_eq!(
        lookup_project_org(&runtime, chain.project)
            .await
            .expect("lookup"),
        None
    );
    assert_eq!(
        AnalyticsAgentRepo::new(&runtime)
            .project_org(chain.project)
            .await
            .expect("resolve"),
        None
    );
    for org in [a, b] {
        assert!(!IdentityRepo::new(&runtime)
            .project_in_org(org, project_id(chain.project))
            .await
            .expect("in org"));
        assert!(!BillingRepo::new(&runtime)
            .verify_project_org(chain.project, org)
            .await
            .expect("verify"));
    }
    for kind in [WorkKind::Project, WorkKind::ScheduleProject] {
        let found = discover_background_work(&runtime, kind, Utc::now(), None)
            .await
            .expect("discover");
        assert!(found.is_empty(), "{kind:?}");
    }
    let unowned = discover_background_work(&runtime, WorkKind::UnownedProject, Utc::now(), None)
        .await
        .expect("unowned");
    assert_eq!(unowned.len(), 1);
    assert_eq!(unowned[0].work_id, chain.project);
}

/// Inserts that leave `org_id` to its default. `$1` is the new id, `$2` the
/// parent and `$3` a unique string.
const UNSTAMPED: [(&str, &str, &str); 16] = [
    ("prompts", "project", "INSERT INTO prompts (id, project_id, name, text) VALUES ($1, $2, $3, 't')"),
    ("prompt_runs", "prompt", "INSERT INTO prompt_runs (id, prompt_id, provider, provider_model_version, started_at, status) VALUES ($1, $2, 'openai', $3, now(), 'ok')"),
    ("mentions", "run", "INSERT INTO mentions (id, prompt_run_id, entity, char_offset, rank, matched_text) VALUES ($1, $2, $3, 0, 1, 'e')"),
    ("citations", "run", "INSERT INTO citations (id, prompt_run_id, domain) VALUES ($1, $2, $3)"),
    ("schedules", "project", "INSERT INTO schedules (id, project_id, name, cron, prompts, providers) VALUES ($1, $2, $3, '* * * * *', '[]', '[]')"),
    ("schedule_ticks", "schedule", "INSERT INTO schedule_ticks (id, schedule_id, tick_ts, status, claimed_at) VALUES ($1, $2, clock_timestamp(), 'claimed', now())"),
    ("webhooks", "project", "INSERT INTO webhooks (id, project_id, name, target_url, secret_ciphertext, event_kinds) VALUES ($1, $2, $3, 'https://example.com', 's', '[]')"),
    ("webhook_deliveries", "webhook", "INSERT INTO webhook_deliveries (id, webhook_id, event_id, event_kind, attempt, status) VALUES ($1, $2, gen_random_uuid(), $3, 1, 'pending')"),
    ("api_keys", "project", "INSERT INTO api_keys (id, project_id, name, sha256_hash, prefix) VALUES ($1, $2, $3, $3, 'p')"),
    ("notification_targets", "project", "INSERT INTO notification_targets (id, project_id, name, channel, config, event_kinds) VALUES ($1, $2, $3, 'slack', '{}', '[]')"),
    ("benchmark_consent", "project", "INSERT INTO benchmark_consent (id, project_id, event, terms_version) VALUES ($1, $2, 'optin', $3)"),
    ("recommendations", "project", "INSERT INTO recommendations (id, project_id, kind, severity, confidence_band, state, summary, payload, traceability, reproducibility_class, input_fingerprint, engine_version) VALUES ($1, $2, 'k', 's', 'c', 'generated', 's', '{}', '{}', 'r', $3, '1')"),
    ("audit_runs", "project", "INSERT INTO audit_runs (id, project_id, target, overall_score, pages_crawled, report) VALUES ($1, $2, $3, 1, 1, '{}')"),
    ("alert_rules", "project", "INSERT INTO alert_rules (id, project_id, name, condition, target) VALUES ($1, $2, $3, 'c', 't')"),
    ("contributions", "project", "INSERT INTO contributions (id, project_id, project_hmac, consent_record_id, verification_token, terms_version) VALUES ($1, $2, $3, (SELECT id FROM benchmark_consent WHERE project_id = $2 LIMIT 1), 't', 'v1')"),
    ("anonymous_contributions", "project", "INSERT INTO anonymous_contributions (id, prompt_run_id, project_id, project_hmac, consent_record_id, terms_version, sealed_payload) VALUES ($1, (SELECT r.id FROM prompt_runs r JOIN prompts p ON p.id = r.prompt_id WHERE p.project_id = $2 AND r.provider_model_version = 'spare'), $2, $3, (SELECT id FROM benchmark_consent WHERE project_id = $2 LIMIT 1), 'v1', '{}')"),
];

#[sqlx::test(migrations = "./migrations")]
async fn unstamped_child_inserts_need_a_scope_under_a_hosted_parent(pool: PgPool) {
    assert_eq!(UNSTAMPED.map(|(table, ..)| table).len(), GUARDED.len());
    for table in GUARDED {
        assert!(UNSTAMPED.iter().any(|(t, ..)| *t == table), "{table}");
    }
    let dflt = default_org(&pool).await;
    let a = new_org(&pool, "a").await;
    let hosted = seed_chain(&pool, a, Some(a)).await;
    let self_host = seed_chain(&pool, dflt, None).await;
    // A run without a contribution yet, for each project.
    for (chain, org) in [(&hosted, a), (&self_host, dflt)] {
        sqlx::query(
            "INSERT INTO prompt_runs (id, prompt_id, provider, provider_model_version, \
             started_at, status, org_id) VALUES (gen_random_uuid(), $1, 'openai', 'spare', \
             now(), 'ok', $2)",
        )
        .bind(chain.prompt)
        .bind(org)
        .execute(&pool)
        .await
        .expect("spare run");
    }
    let runtime = runtime_pool(&pool).await;
    let parent = |chain: &Chain, kind: &str| match kind {
        "project" => chain.project,
        "prompt" => chain.prompt,
        "run" => chain.run,
        "schedule" => chain.schedule,
        "webhook" => chain.webhook,
        other => panic!("{other}"),
    };

    for (table, kind, sql) in UNSTAMPED {
        let unscoped = sqlx::query(sql)
            .bind(Uuid::new_v4())
            .bind(parent(&hosted, kind))
            .bind(Uuid::new_v4().to_string())
            .execute(&pool)
            .await;
        rejected_by_guard(unscoped, table);

        let id = Uuid::new_v4();
        let mut tx = runtime.begin().await.expect("begin");
        sqlx::query("SELECT set_config('app.org', $1, true)")
            .bind(a.to_string())
            .execute(&mut *tx)
            .await
            .expect("scope");
        sqlx::query(sql)
            .bind(id)
            .bind(parent(&hosted, kind))
            .bind(Uuid::new_v4().to_string())
            .execute(&mut *tx)
            .await
            .unwrap_or_else(|e| panic!("{table} in scope: {e}"));
        let org: Uuid = sqlx::query_scalar(&format!("SELECT org_id FROM {table} WHERE id = $1"))
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .expect("stored");
        assert_eq!(org, a, "{table}");
        tx.rollback().await.expect("rollback");

        sqlx::query(sql)
            .bind(Uuid::new_v4())
            .bind(parent(&self_host, kind))
            .bind(Uuid::new_v4().to_string())
            .execute(&pool)
            .await
            .unwrap_or_else(|e| panic!("{table} self-host: {e}"));
    }
}

/// Every tenant table and its owning-organization column.
fn tenant_columns() -> Vec<(&'static str, &'static str)> {
    std::iter::once("projects")
        .chain(GUARDED)
        .chain(["plugin_installs"])
        .map(|t| (t, "org_id"))
        .chain(BY_ORGANIZATION_ID.map(|t| (t, "organization_id")))
        .collect()
}

#[sqlx::test(migrations = "./migrations")]
async fn no_tenant_table_is_readable_or_writable_across_organizations(pool: PgPool) {
    let a = new_org(&pool, "a").await;
    let b = new_org(&pool, "b").await;
    for org in [a, b] {
        seed_chain(&pool, org, Some(org)).await;
        // Plugin installs have no project: the scope names their organization.
        with_org(
            org,
            PluginInstallsRepo::new(&pool).insert(NewPluginInstall {
                plugin_name: &format!("plugin-{}", org.simple()),
                plugin_version: "1.0.0",
                publisher_pubkey_fingerprint: "f",
                installed_by_actor: "a",
                capability_set: serde_json::json!([]),
                signature_verified: true,
                signing_trust_root: "r",
            }),
        )
        .await
        .expect("plugin");
    }
    let runtime = runtime_pool(&pool).await;

    for (table, column) in tenant_columns() {
        let total = || async {
            sqlx::query_as::<_, (i64, i64)>(&format!(
                "SELECT count(*) FILTER (WHERE {column} = $1), \
                 count(*) FILTER (WHERE {column} = $2) FROM {table}"
            ))
            .bind(a)
            .bind(b)
            .fetch_one(&pool)
            .await
            .expect("totals")
        };
        let before = total().await;
        assert!(before.0 > 0 && before.1 > 0, "{table} is seeded for both");

        for (own, other) in [(a, b), (b, a)] {
            let mut tx = runtime.begin().await.expect("begin");
            sqlx::query("SELECT set_config('app.org', $1, true)")
                .bind(own.to_string())
                .execute(&mut *tx)
                .await
                .expect("scope");
            let visible: Vec<Uuid> =
                sqlx::query_scalar(&format!("SELECT DISTINCT {column} FROM {table}"))
                    .fetch_all(&mut *tx)
                    .await
                    .unwrap_or_else(|e| panic!("read {table}: {e}"));
            assert_eq!(visible, [own], "{table}");
            for statement in [
                format!("UPDATE {table} SET {column} = {column} WHERE {column} = $1"),
                format!("DELETE FROM {table} WHERE {column} = $1"),
            ] {
                let done = sqlx::query(&statement)
                    .bind(other)
                    .execute(&mut *tx)
                    .await
                    .unwrap_or_else(|e| panic!("{statement}: {e}"));
                assert_eq!(done.rows_affected(), 0, "{statement}");
            }
            tx.commit().await.expect("commit");
        }
        assert_eq!(total().await, before, "{table}");
    }
}

#[sqlx::test(migrations = false)]
async fn backfill_leaves_anonymous_contributions_under_a_third_organization_prompt(pool: PgPool) {
    migrator_through(LAST_PRE_STORY_VERSION)
        .run(&pool)
        .await
        .expect("pre-story migrations");
    let dflt = default_org(&pool).await;
    let a = new_org(&pool, "a").await;
    let b = new_org(&pool, "b").await;
    let chain = legacy(&pool, a).await;
    sqlx::query("UPDATE prompts SET org_id = $1 WHERE id = $2")
        .bind(b)
        .bind(chain.prompt)
        .execute(&pool)
        .await
        .expect("third organization");
    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .expect("story migrations");

    for (table, expected) in [("anonymous_contributions", dflt), ("contributions", a)] {
        let org: Uuid =
            sqlx::query_scalar(&format!("SELECT org_id FROM {table} WHERE project_id = $1"))
                .bind(chain.project)
                .fetch_one(&pool)
                .await
                .expect("row");
        assert_eq!(org, expected, "{table}");
    }
}

/// A project of `org` with a run and one contribution of each kind, written
/// through the repositories inside the organization's scope.
struct Contributed {
    project: ProjectId,
    run: PromptRunId,
    identified: Uuid,
}

async fn contribute(runtime: &PgPool, org: Uuid) -> Contributed {
    with_org(org, async {
        let now = Utc::now();
        let storage = Storage::from_pool(runtime.clone());
        let project = ProjectId::new();
        ProjectRepo::new(runtime)
            .insert(&ProjectRow {
                id: project,
                name: format!("c-{project}"),
                organization_id: Some(org),
                tenant_id: None,
                created_at: now,
            })
            .await
            .expect("project");
        let prompt = PromptId::new();
        PromptRepo::new(runtime)
            .insert(&PromptRow {
                id: prompt,
                project_id: project,
                name: "n".into(),
                text: "t".into(),
                tags: vec![],
                organization_id: None,
                tenant_id: None,
                created_at: now,
            })
            .await
            .expect("prompt");
        let run = PromptRunId::new();
        PromptRunRepo::new(runtime)
            .insert(&PromptRunRow {
                id: run,
                prompt_id: prompt,
                provider: "openai".into(),
                provider_model_version: "m".into(),
                provider_region: None,
                started_at: now,
                finished_at: None,
                raw_response: serde_json::json!({}),
                request_parameters: serde_json::json!({}),
                status: "ok".into(),
                error_kind: None,
                organization_id: None,
                tenant_id: None,
                created_at: now,
            })
            .await
            .expect("run");
        let consent = BenchmarkConsentRepo::new(runtime)
            .record_optin(project, "v1", None, None)
            .await
            .expect("consent");
        let domain = format!("{}.example", Uuid::new_v4().simple());
        storage
            .entities()
            .upsert(&domain, "Acme", "brand")
            .await
            .expect("entity");
        let identified = storage
            .contributions()
            .insert(&IdentifiedContribution {
                project_id: project,
                project_hmac: "h".into(),
                consent_record_id: consent,
                verification_token: "t".into(),
                terms_version: "v1".into(),
                entity_domain: domain,
            })
            .await
            .expect("contribution");
        storage
            .anonymous_contributions()
            .insert(&AnonymousContributionToStore {
                prompt_run_id: run,
                project_id: project,
                project_hmac: "h".into(),
                consent_record_id: consent,
                terms_version: "v1".into(),
                sealed_payload: serde_json::json!({}),
            })
            .await
            .expect("anonymous contribution");
        Contributed {
            project,
            run,
            identified,
        }
    })
    .await
}

#[sqlx::test(migrations = "./migrations")]
async fn contribution_lookups_and_rename_stay_in_their_organization(pool: PgPool) {
    let a = new_org(&pool, "a").await;
    let b = new_org(&pool, "b").await;
    let runtime = runtime_pool(&pool).await;
    let of_a = contribute(&runtime, a).await;
    let of_b = contribute(&runtime, b).await;
    let storage = Storage::from_pool(runtime.clone());

    for (org, own, other) in [(a, &of_a, &of_b), (b, &of_b, &of_a)] {
        with_org(org, async {
            let identified = storage.contributions();
            assert!(identified
                .linkage_for(own.identified)
                .await
                .expect("own linkage")
                .is_some());
            assert!(identified
                .linkage_for(other.identified)
                .await
                .expect("other linkage")
                .is_none());
            let anonymous = storage.anonymous_contributions();
            let row = anonymous
                .by_prompt_run(own.run)
                .await
                .expect("own run")
                .expect("own row");
            assert_eq!(row.project_id, own.project);
            assert!(anonymous
                .by_prompt_run(other.run)
                .await
                .expect("other run")
                .is_none());
        })
        .await;
    }

    // Renaming A's brand re-points A's contributions and none of B's.
    let renamed = ProjectId::new();
    with_org(
        a,
        ProjectRepo::new(&runtime).rename_on_empty(
            of_a.project,
            renamed,
            "renamed",
            &[],
            &serde_json::json!([]),
            None,
            &[],
        ),
    )
    .await
    .expect("rename");
    let uuid = |id: ProjectId| Uuid::from_bytes(id.0.to_bytes());
    for table in ["contributions", "anonymous_contributions"] {
        let mut rows: Vec<(Uuid, Uuid)> =
            sqlx::query_as(&format!("SELECT project_id, org_id FROM {table}"))
                .fetch_all(&pool)
                .await
                .expect("rows");
        rows.sort();
        let mut expected = vec![(uuid(renamed), a), (uuid(of_b.project), b)];
        expected.sort();
        assert_eq!(rows, expected, "{table}");
    }
}

/// Run the G-SHRED scavenger against this test's database, connecting as
/// `role` when given. Returns the exit code and the report.
fn scavenge(pool: &PgPool, role: Option<&str>) -> (Option<i32>, String) {
    let base = std::env::var("DATABASE_URL").expect("DATABASE_URL");
    let base = base.split('?').next().expect("url");
    let (server, _) = base.rsplit_once('/').expect("database in url");
    let options = pool.connect_options();
    let database = options.get_database().expect("database");
    let mut url = format!("{server}/{database}");
    if let Some(role) = role {
        url.push_str(&format!("?options=-c%20role%3D{role}"));
    }
    let report = std::env::temp_dir().join(format!("g-shred-{}.txt", Uuid::new_v4().simple()));
    let script = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/g-shred-scavenger.sh"
    );
    let status = std::process::Command::new("bash")
        .arg(script)
        .env("DATABASE_URL", url)
        .env("CI", "true")
        .env("G_SHRED_REPORT", &report)
        .env_remove("G_SHRED_SENTINEL")
        .env_remove("CLICKHOUSE_URL")
        .env_remove("ANSEO_LOG_DIR")
        .env_remove("ANSEO_BACKUP_DIR")
        .env_remove("ANSEO_CDN_PURGE_LOG")
        .output()
        .expect("run scavenger")
        .status;
    let text = std::fs::read_to_string(&report).expect("report");
    let _ = std::fs::remove_file(&report);
    (status.code(), text)
}

#[sqlx::test(migrations = "./migrations")]
async fn shred_scavenger_sees_every_organization_under_a_restricted_role(pool: PgPool) {
    const SENTINEL: &str = "ANSEO-G-SHRED-SENTINEL-DO-NOT-PERSIST";
    const BLIND_ROLE: &str = "tenant702_blind";
    let a = new_org(&pool, "a").await;
    let b = new_org(&pool, "b").await;
    let chain_a = seed_chain(&pool, a, Some(a)).await;
    let chain_b = seed_chain(&pool, b, Some(b)).await;
    runtime_pool(&pool).await.close().await;
    ensure_role(&pool, BLIND_ROLE).await;

    for role in [None, Some(RUNTIME_ROLE)] {
        let (code, report) = scavenge(&pool, role);
        assert_eq!(code, Some(0), "{role:?}: {report}");
        assert!(report.contains("POSTGRES: clean"), "{report}");
    }

    let plant = |column: &'static str, project: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query(&format!(
                "UPDATE contributions SET {column} = $1 WHERE project_id = $2"
            ))
            .bind(SENTINEL)
            .bind(project)
            .execute(&pool)
            .await
            .expect("plant");
        }
    };
    for (column, chain, rows) in [
        ("verification_token", &chain_b, 1),
        ("project_hmac", &chain_a, 2),
    ] {
        plant(column, chain.project).await;
        for role in [None, Some(RUNTIME_ROLE)] {
            let (code, report) = scavenge(&pool, role);
            assert_eq!(code, Some(1), "{role:?}: {report}");
            assert!(
                report.contains(&format!("SENTINEL FOUND ({rows} rows)")),
                "{role:?}: {report}"
            );
        }
    }

    // A role that cannot read the table is inconclusive, never clean.
    let (code, report) = scavenge(&pool, Some(BLIND_ROLE));
    assert_eq!(code, Some(2), "{report}");
    assert!(report.contains("POSTGRES: UNREACHABLE"), "{report}");
}
