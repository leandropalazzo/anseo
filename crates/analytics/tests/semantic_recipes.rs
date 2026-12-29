//! Story 69.1 — the six governed recipes against seeded two-organization data.
//! Requires Postgres (`DATABASE_URL`).
//!
//! The fixed clock is 2026-06-30T12:00Z, so a 7-day window is
//! current = 06-24..06-30 and previous = 06-17..06-23.

use anseo_analytics::semantic::{
    catalog, guarded_transaction, run_recipe_at, EngineConfig, RecipeError, RunContext, RunOutcome,
    WIDGET_SPEC_SCHEMA,
};
use anseo_core::project_id_for_name;
use anseo_core::{
    CitationId, ClaimId, GroundTruthFactId, MentionId, ProjectId, PromptId, PromptRunId,
};
use anseo_storage::models::{
    CitationRow, ExtractedClaimRow, GroundTruthFactRow, MentionRow, ProjectRow, PromptRow,
    PromptRunRow,
};
use anseo_storage::Storage;
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

const TODAY: &str = "2026-06-30";

const RECIPES: [&str; 6] = [
    "citation_drop_diagnostics",
    "provider_sov_comparison",
    "readiness_vs_citation_correlation",
    "credit_burn_and_margin_forecast",
    "claim_fact_check_gaps",
    "citation_source_domain_gaps",
];

fn at(day: &str) -> DateTime<Utc> {
    format!("{day}T12:00:00Z").parse().expect("timestamp")
}

struct Org {
    id: Uuid,
    brand: Uuid,
    prompt: Uuid,
}

impl Org {
    fn ctx(&self) -> RunContext {
        RunContext {
            org_id: self.id,
            default_brand: self.brand,
        }
    }
}

async fn org(pool: &PgPool, brand_name: &str) -> Org {
    let id: Uuid =
        sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ($1, $1) RETURNING id")
            .bind(format!("sem-{}", Uuid::new_v4().simple()))
            .fetch_one(pool)
            .await
            .expect("org");
    let (brand, prompt) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        "INSERT INTO projects (id, name, organization_id, org_id, site_url) \
         VALUES ($1, $2, $3, $3, $4)",
    )
    .bind(brand)
    .bind(brand_name)
    .bind(id)
    .bind(format!("https://{}.com", brand_name.to_lowercase()))
    .execute(pool)
    .await
    .expect("project");
    sqlx::query(
        "INSERT INTO prompts (id, project_id, name, text, org_id) \
         VALUES ($1, $2, 'best-tools', 'best tools?', $3)",
    )
    .bind(prompt)
    .bind(brand)
    .bind(id)
    .execute(pool)
    .await
    .expect("prompt");
    Org { id, brand, prompt }
}

async fn run(
    pool: &PgPool,
    org: &Org,
    day: &str,
    provider: &str,
    status: &str,
    mentions: &[&str],
    citations: &[(&str, i32)],
) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO prompt_runs (id, prompt_id, provider, provider_model_version, started_at, \
         finished_at, status, org_id) VALUES ($1, $2, $3, 'v1', $4, $4, $5, $6)",
    )
    .bind(id)
    .bind(org.prompt)
    .bind(provider)
    .bind(at(day))
    .bind(status)
    .bind(org.id)
    .execute(pool)
    .await
    .expect("run");
    for (rank, entity) in mentions.iter().enumerate() {
        sqlx::query(
            "INSERT INTO mentions (id, prompt_run_id, entity, char_offset, rank, matched_text, \
             org_id) VALUES ($1, $2, $3, 0, $4, $3, $5)",
        )
        .bind(Uuid::new_v4())
        .bind(id)
        .bind(entity)
        .bind(rank as i32 + 1)
        .bind(org.id)
        .execute(pool)
        .await
        .expect("mention");
    }
    for (domain, frequency) in citations {
        sqlx::query(
            "INSERT INTO citations (id, prompt_run_id, domain, frequency, org_id) \
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(Uuid::new_v4())
        .bind(id)
        .bind(domain)
        .bind(frequency)
        .bind(org.id)
        .execute(pool)
        .await
        .expect("citation");
    }
    id
}

async fn claim(pool: &PgPool, run_id: Uuid, text: &str) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO extracted_claims (id, prompt_run_id, entity, claim_text, created_at) \
         VALUES ($1, $2, 'Acme', $3, $4)",
    )
    .bind(id)
    .bind(run_id)
    .bind(text)
    .bind(at("2026-06-25"))
    .execute(pool)
    .await
    .expect("claim");
    id
}

async fn ledger(pool: &PgPool, org: &Org, day: &str, delta: i32, reason: &str, tier: &str) {
    sqlx::query(
        "INSERT INTO credit_ledger (org_id, delta_qcr, bucket, reason, engine_tier, created_at) \
         VALUES ($1, $2, 'monthly', $3, $4, $5)",
    )
    .bind(org.id)
    .bind(delta)
    .bind(reason)
    .bind(tier)
    .bind(at(day))
    .execute(pool)
    .await
    .expect("ledger");
}

/// Organization A (brand Acme) with data, organization B (brand Initech) with
/// its own data that must never appear in A's results.
async fn seed(pool: &PgPool) -> (Org, Org) {
    let a = org(pool, "Acme").await;
    let b = org(pool, "Initech").await;

    let r1 = run(
        pool,
        &a,
        "2026-06-18",
        "openai",
        "ok",
        &["Acme", "Globex"],
        &[("acme.com", 3), ("review.example", 2)],
    )
    .await;
    run(
        pool,
        &a,
        "2026-06-19",
        "anthropic",
        "ok",
        &["Acme"],
        &[("acme.com", 1)],
    )
    .await;
    run(
        pool,
        &a,
        "2026-06-25",
        "openai",
        "ok",
        &["Globex"],
        &[("globex.com", 2), ("review.example", 1)],
    )
    .await;
    run(
        pool,
        &a,
        "2026-06-26",
        "anthropic",
        "ok",
        &["Acme"],
        &[("acme.com", 1)],
    )
    .await;
    run(
        pool,
        &a,
        "2026-06-27",
        "openai",
        "ok",
        &["Acme", "Globex"],
        &[("review.example", 1)],
    )
    .await;
    run(
        pool,
        &a,
        "2026-06-26",
        "openai",
        "failed",
        &["Acme"],
        &[("acme.com", 99)],
    )
    .await;
    run(
        pool,
        &b,
        "2026-06-25",
        "openai",
        "ok",
        &["Umbrella"],
        &[("tenant-b-only.example", 50)],
    )
    .await;

    for (target, score) in [
        ("https://acme.com/page", 80),
        ("https://www.review.example/", 60),
        ("https://unused.example", 20),
    ] {
        sqlx::query(
            "INSERT INTO audit_runs (id, project_id, target, overall_score, pages_crawled, \
             report, created_at, org_id) VALUES ($1, $2, $3, $4, 1, '{}'::jsonb, $5, $6)",
        )
        .bind(Uuid::new_v4())
        .bind(a.brand)
        .bind(target)
        .bind(score as i16)
        .bind(at("2026-06-20"))
        .bind(a.id)
        .execute(pool)
        .await
        .expect("audit");
    }

    sqlx::query(
        "INSERT INTO brand_ground_truth_facts (id, project_id, entity, fact_key, fact_value) \
         VALUES ($1, $2, 'Acme', 'pricing_model', 'usage based')",
    )
    .bind(Uuid::new_v4())
    .bind(a.brand)
    .execute(pool)
    .await
    .expect("fact");
    claim(pool, r1, "Acme offers usage based billing.").await;
    claim(pool, r1, "Acme pricing model is a flat fee.").await;
    claim(pool, r1, "Acme was founded on Mars.").await;
    let disputed = claim(pool, r1, "Acme is headquartered in Paris.").await;
    sqlx::query(
        "INSERT INTO accuracy_verdicts (claim_id, entity, status, rationale, org_id) \
         VALUES ($1, 'Acme', 'inaccurate', 'wrong city', $2)",
    )
    .bind(disputed)
    .bind(a.id)
    .execute(pool)
    .await
    .expect("verdict");

    sqlx::query(
        "INSERT INTO org_credit_balances (org_id, monthly_remaining_qcr, topup_remaining_qcr, \
         monthly_reset_at) VALUES ($1, 400, 40, $2)",
    )
    .bind(a.id)
    .bind(at("2026-07-10"))
    .execute(pool)
    .await
    .expect("balance");
    ledger(pool, &a, "2026-06-24", 400, "monthly_grant", "none").await;
    ledger(pool, &a, "2026-06-25", -40, "debit", "premium").await;
    ledger(pool, &a, "2026-06-26", -20, "debit", "standard").await;
    ledger(
        pool,
        &a,
        "2026-06-26",
        4,
        "provider_error_refund",
        "standard",
    )
    .await;
    ledger(pool, &b, "2026-06-25", -400, "debit", "premium").await;
    (a, b)
}

async fn execute(
    pool: &PgPool,
    ctx: RunContext,
    recipe: &str,
    parameters: Value,
) -> Result<RunOutcome, RecipeError> {
    execute_at(pool, ctx, recipe, parameters, at(TODAY)).await
}

async fn execute_at(
    pool: &PgPool,
    ctx: RunContext,
    recipe: &str,
    parameters: Value,
    now: DateTime<Utc>,
) -> Result<RunOutcome, RecipeError> {
    run_recipe_at(
        &Storage::from_pool(pool.clone()),
        EngineConfig::default(),
        ctx,
        recipe,
        &parameters,
        now,
    )
    .await
}

fn parameters(recipe: &str) -> Value {
    match recipe {
        "citation_drop_diagnostics" | "credit_burn_and_margin_forecast" => {
            json!({"window_days": 7})
        }
        "provider_sov_comparison" => json!({"window_days": 7}),
        _ => json!({}),
    }
}

async fn widget(pool: &PgPool, ctx: RunContext, recipe: &str) -> Value {
    widget_at(pool, ctx, recipe, at(TODAY)).await
}

async fn widget_at(pool: &PgPool, ctx: RunContext, recipe: &str, now: DateTime<Utc>) -> Value {
    let outcome = execute_at(pool, ctx, recipe, parameters(recipe), now)
        .await
        .unwrap_or_else(|e| panic!("{recipe}: {e}"));
    let value = serde_json::to_value(&outcome.widget).expect("serialize");
    let schema: Value = serde_json::from_str(WIDGET_SPEC_SCHEMA).expect("schema");
    let validator = jsonschema::validator_for(&schema).expect("compile schema");
    let errors: Vec<String> = validator
        .iter_errors(&value)
        .map(|e| e.to_string())
        .collect();
    assert!(errors.is_empty(), "{recipe}: {errors:?}");
    value
}

fn kpi(widget: &Value, metric: &str) -> (Option<f64>, Option<f64>) {
    let k = widget["kpi_summary"]
        .as_array()
        .expect("kpis")
        .iter()
        .find(|k| k["metric_id"] == metric)
        .unwrap_or_else(|| panic!("missing KPI {metric}: {widget}"));
    (k["value"].as_f64(), k["delta"].as_f64())
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn recipes_match_hand_computed_values(pool: PgPool) {
    let (a, _b) = seed(&pool).await;
    assert_hand_computed(&pool, a.ctx(), at(TODAY)).await;
}

/// The expectations of the organization A data set, evaluated at `now`.
async fn assert_hand_computed(pool: &PgPool, ctx: RunContext, now: DateTime<Utc>) {
    let w = widget_at(pool, ctx, "citation_drop_diagnostics", now).await;
    assert_eq!(kpi(&w, "citation_count"), (Some(5.0), Some(-1.0)));
    assert_eq!(kpi(&w, "successful_run_count"), (Some(3.0), Some(1.0)));
    assert_eq!(
        kpi(&w, "brand_mention_presence_rate"),
        (Some(66.6667), Some(-33.3333))
    );
    assert_eq!(w["status"], "ok");

    let w = widget_at(pool, ctx, "provider_sov_comparison", now).await;
    assert_eq!(w["status"], "ok");
    assert_eq!(w["chart_type"], "bar");
    assert_eq!(kpi(&w, "share_of_voice"), (Some(50.0), Some(-16.6667)));
    assert_eq!(
        w["series"][0]["points"],
        json!([{"x": "anthropic", "y": 100.0}, {"x": "openai", "y": 33.3333}])
    );

    let w = widget_at(pool, ctx, "readiness_vs_citation_correlation", now).await;
    assert_eq!(w["status"], "ok");
    assert_eq!(kpi(&w, "readiness_citation_correlation").0, Some(0.9449));
    assert_eq!(kpi(&w, "readiness_score").0, Some(53.3333));
    assert_eq!(kpi(&w, "domain_citation_rate").0, Some(40.0));

    let w = widget_at(pool, ctx, "credit_burn_and_margin_forecast", now).await;
    assert_eq!(w["status"], "ok");
    assert_eq!(kpi(&w, "run_credits_consumed").0, Some(14.0));
    assert_eq!(kpi(&w, "run_credit_burn_rate").0, Some(2.0));
    assert_eq!(kpi(&w, "run_credits_remaining").0, Some(110.0));
    assert_eq!(kpi(&w, "run_credit_days_to_exhaustion").0, Some(55.0));
    assert_eq!(kpi(&w, "run_credit_margin_at_reset").0, Some(90.0));

    let w = widget_at(pool, ctx, "claim_fact_check_gaps", now).await;
    assert_eq!(w["status"], "ok");
    assert_eq!(kpi(&w, "brand_claim_count").0, Some(4.0));
    assert_eq!(kpi(&w, "claim_gap_count").0, Some(3.0));
    assert_eq!(kpi(&w, "claim_gap_rate").0, Some(75.0));

    let w = widget_at(pool, ctx, "citation_source_domain_gaps", now).await;
    assert_eq!(w["status"], "ok");
    assert_eq!(kpi(&w, "competitor_only_domain_count").0, Some(1.0));
    assert_eq!(kpi(&w, "competitor_domain_citations").0, Some(2.0));
    assert_eq!(w["table"]["rows"], json!([["globex.com", 2, 2]]));
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn an_organization_without_data_gets_empty_results_not_numbers(pool: PgPool) {
    seed(&pool).await;
    let empty = org(&pool, "Vacant").await;
    for recipe in RECIPES {
        let w = widget(&pool, empty.ctx(), recipe).await;
        assert_eq!(w["status"], "empty", "{recipe}");
        assert_eq!(w["series"], json!([]), "{recipe}");
        assert_eq!(w["kpi_summary"], json!([]), "{recipe}");
        assert_eq!(w["table"]["rows"], json!([]), "{recipe}");
    }
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn another_organizations_brand_is_not_found_and_never_leaks(pool: PgPool) {
    let (a, b) = seed(&pool).await;
    for recipe in RECIPES {
        if recipe == "credit_burn_and_margin_forecast" {
            continue;
        }
        let mut params = parameters(recipe);
        params["brand_id"] = json!(b.brand.to_string());
        let result = execute(&pool, a.ctx(), recipe, params).await;
        assert!(
            matches!(result, Err(RecipeError::NotFound("brand"))),
            "{recipe}"
        );
    }
    for recipe in RECIPES {
        let w = widget(&pool, a.ctx(), recipe).await.to_string();
        assert!(!w.contains("tenant-b-only"), "{recipe}");
        assert!(!w.contains("Umbrella"), "{recipe}");
    }
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn a_missing_source_is_reported_not_invented(pool: PgPool) {
    let (a, _b) = seed(&pool).await;
    sqlx::query("DROP TABLE brand_ground_truth_facts CASCADE")
        .execute(&pool)
        .await
        .expect("drop");
    let w = widget(&pool, a.ctx(), "claim_fact_check_gaps").await;
    assert_eq!(w["status"], "source_unavailable");
    assert_eq!(w["kpi_summary"], json!([]));
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn the_row_cap_marks_truncation(pool: PgPool) {
    let (a, _b) = seed(&pool).await;
    let outcome = run_recipe_at(
        &Storage::from_pool(pool.clone()),
        EngineConfig {
            row_cap: 1,
            ..EngineConfig::default()
        },
        a.ctx(),
        "citation_drop_diagnostics",
        &json!({"window_days": 7}),
        at("2026-06-30"),
    )
    .await
    .expect("run");
    assert!(outcome.widget.provenance.truncated);
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn the_recipe_transaction_is_read_only_time_limited_and_not_sticky(pool: PgPool) {
    let (a, b) = seed(&pool).await;
    // One connection, so every step below reuses it.
    let single = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*pool.connect_options()).clone())
        .await
        .expect("pool");
    let storage = Storage::from_pool(single.clone());
    let config = EngineConfig {
        statement_timeout_ms: 100,
        ..EngineConfig::default()
    };

    let mut tx = guarded_transaction(&storage, a.id, config)
        .await
        .expect("tx");
    let write = sqlx::query("DELETE FROM citations").execute(&mut *tx).await;
    assert!(write.is_err(), "writes must fail");
    tx.rollback().await.expect("rollback");

    let mut tx = guarded_transaction(&storage, a.id, config)
        .await
        .expect("tx");
    let slow = sqlx::query("SELECT pg_sleep(1)").execute(&mut *tx).await;
    assert!(slow.is_err(), "statement timeout must apply");
    tx.rollback().await.expect("rollback");

    let org_setting: Option<String> =
        sqlx::query_scalar("SELECT NULLIF(current_setting('app.org', true), '')")
            .fetch_one(&single)
            .await
            .expect("setting");
    assert_eq!(org_setting, None, "tenant scope must not outlive the run");
    let read_only: String = sqlx::query_scalar("SHOW transaction_read_only")
        .fetch_one(&single)
        .await
        .expect("setting");
    assert_eq!(read_only, "off");

    let first = widget(&single, a.ctx(), "citation_source_domain_gaps").await;
    let second = widget(&single, b.ctx(), "citation_source_domain_gaps").await;
    assert!(first.to_string().contains("globex.com"));
    assert!(!second.to_string().contains("globex.com"));
}

// ---------------------------------------------------------------------------
// Determinism, isolation and write protection
// ---------------------------------------------------------------------------

#[sqlx::test(migrations = "../storage/migrations")]
async fn every_recipe_is_repeatable(pool: PgPool) {
    let (a, _b) = seed(&pool).await;
    for recipe in RECIPES {
        let first = widget(&pool, a.ctx(), recipe).await;
        let second = widget(&pool, a.ctx(), recipe).await;
        assert_eq!(first["status"], "ok", "{recipe}");
        for field in ["series", "table", "kpi_summary"] {
            assert_eq!(first[field], second[field], "{recipe}: {field}");
            // Byte identity, not only JSON equality.
            assert_eq!(
                first[field].to_string(),
                second[field].to_string(),
                "{recipe}: {field}"
            );
        }
        assert_eq!(first, second, "{recipe}: same clock, same widget");
    }
}

async fn audit(pool: &PgPool, org: &Org, target: &str) {
    sqlx::query(
        "INSERT INTO audit_runs (id, project_id, target, overall_score, pages_crawled, \
         report, created_at, org_id) VALUES ($1, $2, $3, 50, 1, '{}'::jsonb, $4, $5)",
    )
    .bind(Uuid::new_v4())
    .bind(org.brand)
    .bind(target)
    .bind(at("2026-06-20"))
    .bind(org.id)
    .execute(pool)
    .await
    .expect("audit");
}

async fn run_domain(
    pool: &PgPool,
    ctx: RunContext,
    domain: &str,
) -> Result<RunOutcome, RecipeError> {
    execute(
        pool,
        ctx,
        "readiness_vs_citation_correlation",
        json!({ "domain": domain }),
    )
    .await
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn another_organizations_domain_is_not_found(pool: PgPool) {
    let (a, b) = seed(&pool).await;
    audit(&pool, &b, "https://initech-audited.example").await;

    assert!(run_domain(&pool, a.ctx(), "acme.com").await.is_ok());
    assert!(run_domain(&pool, b.ctx(), "initech-audited.example")
        .await
        .is_ok());
    for (ctx, domain) in [
        (a.ctx(), "initech-audited.example"),
        (a.ctx(), "initech.com"),
        (b.ctx(), "acme.com"),
        (b.ctx(), "review.example"),
    ] {
        assert!(
            matches!(
                run_domain(&pool, ctx, domain).await,
                Err(RecipeError::NotFound("domain"))
            ),
            "{domain}"
        );
    }
}

async fn row_counts(pool: &PgPool) -> Vec<(&'static str, i64)> {
    let mut counts = Vec::new();
    for table in [
        "projects",
        "prompts",
        "prompt_runs",
        "mentions",
        "citations",
        "audit_runs",
        "extracted_claims",
        "brand_ground_truth_facts",
        "accuracy_verdicts",
        "credit_ledger",
        "org_credit_balances",
    ] {
        let count: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}"))
            .fetch_one(pool)
            .await
            .expect("count");
        counts.push((table, count));
    }
    counts
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn a_write_attempt_fails_and_changes_no_row(pool: PgPool) {
    let (a, _b) = seed(&pool).await;
    let storage = Storage::from_pool(pool.clone());
    let before = row_counts(&pool).await;
    assert!(before.iter().all(|(_, n)| *n > 0), "{before:?}");

    for write in [
        "DELETE FROM citations",
        "DELETE FROM mentions",
        "UPDATE org_credit_balances SET monthly_remaining_qcr = 0",
        "INSERT INTO credit_ledger (org_id, delta_qcr, bucket, reason) \
         SELECT org_id, -1, bucket, reason FROM credit_ledger",
        "WITH gone AS (DELETE FROM accuracy_verdicts RETURNING id) SELECT id FROM gone",
        "TRUNCATE brand_ground_truth_facts",
    ] {
        let mut tx = guarded_transaction(&storage, a.id, EngineConfig::default())
            .await
            .expect("tx");
        let error = sqlx::query(write)
            .execute(&mut *tx)
            .await
            .expect_err("writes must fail");
        // 25006 = read_only_sql_transaction.
        let code = error
            .as_database_error()
            .and_then(|e| e.code().map(|c| c.into_owned()));
        assert_eq!(code.as_deref(), Some("25006"), "{write}: {error}");
        // Even a commit cannot persist anything.
        tx.commit().await.ok();
        assert_eq!(row_counts(&pool).await, before, "{write}");
    }
}

const INJECTION: &str = "' OR '1'='1'; DROP TABLE projects; --";

/// The API validator rejects this text before any query. This goes below it and
/// binds the payload to the string parameters of the shipped templates.
#[sqlx::test(migrations = "../storage/migrations")]
async fn an_injection_payload_is_only_ever_a_literal_bind_value(pool: PgPool) {
    let (a, _b) = seed(&pool).await;
    assert!(matches!(
        run_domain(&pool, a.ctx(), INJECTION).await,
        Err(RecipeError::InvalidParameters(_))
    ));

    let catalog = catalog().expect("catalog");
    let template = |name: &str| catalog.template(name).expect("template");
    let storage = Storage::from_pool(pool.clone());
    let before = row_counts(&pool).await;
    let (previous_from, from, to) = (at("2026-06-16"), at("2026-06-23"), at("2026-07-01"));
    let mut tx = guarded_transaction(&storage, a.id, EngineConfig::default())
        .await
        .expect("tx");

    // $2 is the domain: the tautology must not make anything "owned".
    let owned = sqlx::query(template("shared.domain_ownership"))
        .bind(a.id)
        .bind(INJECTION)
        .fetch_all(&mut *tx)
        .await
        .expect("executes");
    assert!(owned.is_empty());
    let owned = sqlx::query(template("shared.domain_ownership"))
        .bind(a.id)
        .bind("acme.com")
        .fetch_all(&mut *tx)
        .await
        .expect("executes");
    assert_eq!(owned.len(), 1, "the template does match real domains");

    // $5 is the domain filter of the readiness template.
    let readiness = template("readiness_vs_citation_correlation.readiness");
    for (domain, expected) in [(Some(INJECTION), 0), (None, 3)] {
        let rows = sqlx::query(readiness)
            .bind(a.id)
            .bind(a.brand)
            .bind(previous_from)
            .bind(to)
            .bind(domain)
            .fetch_all(&mut *tx)
            .await
            .expect("executes");
        assert_eq!(rows.len(), expected, "{domain:?}");
    }

    // $6 is the provider list.
    let rows = sqlx::query(template("provider_sov_comparison.sov"))
        .bind(a.id)
        .bind(a.brand)
        .bind(previous_from)
        .bind(from)
        .bind(to)
        .bind(vec![INJECTION.to_string()])
        .fetch_all(&mut *tx)
        .await
        .expect("executes");
    assert!(rows.is_empty(), "no data leaks through the tautology");
    tx.rollback().await.expect("rollback");

    assert_eq!(row_counts(&pool).await, before);
}

// ---------------------------------------------------------------------------
// Real write paths under row-level security
// ---------------------------------------------------------------------------

const APP_ROLE: &str = "analytics_recipes_app";

/// A pool whose every connection is a NOSUPERUSER NOBYPASSRLS role: the sqlx
/// test user is a superuser, which PostgreSQL exempts from row-level security.
async fn rls_pool(pool: &PgPool) -> PgPool {
    // Roles are cluster-wide and tests run concurrently.
    sqlx::query(&format!(
        "DO $$ BEGIN CREATE ROLE {APP_ROLE} NOLOGIN NOSUPERUSER NOBYPASSRLS; \
         EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END $$"
    ))
    .execute(pool)
    .await
    .expect("role");
    for grant in [
        format!("GRANT USAGE ON SCHEMA public TO {APP_ROLE}"),
        format!("GRANT SELECT ON ALL TABLES IN SCHEMA public TO {APP_ROLE}"),
    ] {
        sqlx::query(&grant).execute(pool).await.expect("grant");
    }
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .after_connect(|connection, _| {
            Box::pin(async move {
                sqlx::query(&format!("SET ROLE {APP_ROLE}"))
                    .execute(connection)
                    .await?;
                Ok(())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await
        .expect("restricted pool")
}

fn uuid_of(id: ProjectId) -> Uuid {
    Uuid::from_bytes(id.into_ulid().to_bytes())
}

struct Written {
    org: Uuid,
    brand: ProjectId,
    prompt: PromptId,
}

impl Written {
    fn ctx(&self) -> RunContext {
        RunContext {
            org_id: self.org,
            default_brand: uuid_of(self.brand),
        }
    }
}

/// A project bound through `organization_id` only; `org_id` takes its default.
async fn write_project(storage: &Storage, brand_name: &str, now: DateTime<Utc>) -> Written {
    let org: Uuid =
        sqlx::query_scalar("INSERT INTO organizations (slug, name) VALUES ($1, $1) RETURNING id")
            .bind(format!("repo-{}", Uuid::new_v4().simple()))
            .fetch_one(storage.pool())
            .await
            .expect("org");
    let brand = project_id_for_name(brand_name);
    storage
        .projects()
        .insert(&ProjectRow {
            id: brand,
            name: brand_name.into(),
            organization_id: Some(org),
            tenant_id: None,
            created_at: now,
        })
        .await
        .expect("project");
    let prompt = PromptId::new();
    storage
        .prompts()
        .insert(&PromptRow {
            id: prompt,
            project_id: brand,
            name: "best-tools".into(),
            text: "best tools?".into(),
            tags: vec![],
            organization_id: Some(org),
            tenant_id: None,
            created_at: now,
        })
        .await
        .expect("prompt");
    Written { org, brand, prompt }
}

/// Run, mentions and citations exactly as the run and extraction paths write
/// them: no organization on the row and `org_id` defaulted.
#[allow(clippy::too_many_arguments)]
async fn write_run(
    storage: &Storage,
    owner: &Written,
    organization_id: Option<Uuid>,
    started_at: DateTime<Utc>,
    provider: &str,
    status: &str,
    mentions: &[&str],
    citations: &[(&str, i32)],
) -> PromptRunId {
    let id = PromptRunId::new();
    storage
        .prompt_runs()
        .insert(&PromptRunRow {
            id,
            prompt_id: owner.prompt,
            provider: provider.into(),
            provider_model_version: "v1".into(),
            provider_region: None,
            started_at,
            finished_at: Some(started_at),
            raw_response: json!({}),
            request_parameters: json!({}),
            status: status.into(),
            error_kind: (status != "ok").then(|| "provider_timeout".into()),
            organization_id,
            tenant_id: None,
            created_at: started_at,
        })
        .await
        .expect("run");
    for (rank, entity) in mentions.iter().enumerate() {
        storage
            .mentions()
            .insert(&MentionRow {
                id: MentionId::new(),
                prompt_run_id: id,
                entity: (*entity).into(),
                char_offset: 0,
                rank: rank as i32 + 1,
                matched_text: (*entity).into(),
                sentiment_label: None,
                sentiment_score: None,
                sentiment_lane: None,
                organization_id,
                tenant_id: None,
                created_at: started_at,
            })
            .await
            .expect("mention");
    }
    for (domain, frequency) in citations {
        storage
            .citations()
            .insert(&CitationRow {
                id: CitationId::new(),
                prompt_run_id: id,
                url: None,
                domain: (*domain).into(),
                frequency: *frequency,
                source_type: None,
                organization_id,
                tenant_id: None,
                created_at: started_at,
            })
            .await
            .expect("citation");
    }
    id
}

async fn write_audit(storage: &Storage, owner: &Written, target: &str, score: i16) {
    storage
        .audit()
        .insert_run(
            Uuid::new_v4(),
            owner.brand,
            target,
            score,
            1,
            None,
            &json!({}),
        )
        .await
        .expect("audit");
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn real_write_paths_work_and_stay_isolated_under_row_level_security(pool: PgPool) {
    let storage = Storage::from_pool(pool.clone());
    // `audit_runs.created_at` is stamped by the database, so the data set is
    // laid out relative to the real date.
    let now = Utc::now()
        .date_naive()
        .and_hms_opt(12, 0, 0)
        .expect("noon")
        .and_utc();
    let ago = |days: i64| now - Duration::days(days);
    let a = write_project(&storage, "Acme", now).await;
    let b = write_project(&storage, "Initech", now).await;

    let ok = "ok";
    let first = write_run(
        &storage,
        &a,
        None,
        ago(12),
        "openai",
        ok,
        &["Acme", "Globex"],
        &[("acme.com", 3), ("review.example", 2)],
    )
    .await;
    write_run(
        &storage,
        &a,
        None,
        ago(11),
        "anthropic",
        ok,
        &["Acme"],
        &[("acme.com", 1)],
    )
    .await;
    write_run(
        &storage,
        &a,
        None,
        ago(5),
        "openai",
        ok,
        &["Globex"],
        &[("globex.com", 2), ("review.example", 1)],
    )
    .await;
    write_run(
        &storage,
        &a,
        None,
        ago(4),
        "anthropic",
        ok,
        &["Acme"],
        &[("acme.com", 1)],
    )
    .await;
    write_run(
        &storage,
        &a,
        None,
        ago(3),
        "openai",
        ok,
        &["Acme", "Globex"],
        &[("review.example", 1)],
    )
    .await;
    write_run(
        &storage,
        &a,
        None,
        ago(4),
        "openai",
        "failed",
        &["Acme"],
        &[("acme.com", 99)],
    )
    .await;
    write_run(
        &storage,
        &b,
        None,
        ago(5),
        "openai",
        ok,
        &["Umbrella"],
        &[("tenant-b-only.example", 50)],
    )
    .await;
    // Rows naming another organization never show up, even under A's prompt.
    write_run(
        &storage,
        &a,
        Some(b.org),
        ago(3),
        "openai",
        ok,
        &["Acme", "Hooli"],
        &[("foreign-row.example", 70)],
    )
    .await;

    write_audit(&storage, &a, "https://acme.com/page", 80).await;
    write_audit(&storage, &a, "https://www.review.example/", 60).await;
    write_audit(&storage, &a, "https://unused.example", 20).await;
    write_audit(&storage, &b, "https://tenant-b-only.example", 90).await;

    let accuracy = storage.brand_accuracy();
    accuracy
        .upsert_ground_truth_fact(&GroundTruthFactRow {
            id: GroundTruthFactId::new(),
            project_id: a.brand,
            entity: "Acme".into(),
            fact_key: "pricing_model".into(),
            fact_value: "usage based".into(),
            source_url: None,
            source_label: None,
            source_type: None,
            valid_from: None,
            valid_to: None,
            organization_id: Some(a.org),
            tenant_id: None,
            created_at: now,
        })
        .await
        .expect("fact");
    let mut claims = Vec::new();
    for (text, organization_id) in [
        ("Acme offers usage based billing.", None),
        ("Acme pricing model is a flat fee.", Some(a.org)),
        ("Acme was founded on Mars.", None),
        ("Acme is headquartered in Paris.", None),
    ] {
        let id = ClaimId::new();
        accuracy
            .insert_claim(&ExtractedClaimRow {
                id,
                prompt_run_id: first,
                entity: "Acme".into(),
                claim_text: text.into(),
                claim_kind: "factual_statement".into(),
                char_offset: None,
                confidence: 100,
                extractor_lane: "deterministic_sentence".into(),
                organization_id,
                tenant_id: None,
                created_at: ago(5),
            })
            .await
            .expect("claim");
        claims.push(Uuid::from_bytes(id.into_ulid().to_bytes()));
    }
    sqlx::query(
        "INSERT INTO accuracy_verdicts (claim_id, entity, status, rationale, org_id) \
         VALUES ($1, 'Acme', 'inaccurate', 'wrong city', $2)",
    )
    .bind(claims[3])
    .bind(a.org)
    .execute(&pool)
    .await
    .expect("verdict");

    sqlx::query(
        "INSERT INTO org_credit_balances (org_id, monthly_remaining_qcr, topup_remaining_qcr, \
         monthly_reset_at) VALUES ($1, 400, 40, $2)",
    )
    .bind(a.org)
    .bind(now + Duration::days(10))
    .execute(&pool)
    .await
    .expect("balance");
    for (org, days, delta, reason, tier) in [
        (a.org, 6, 400, "monthly_grant", "none"),
        (a.org, 5, -40, "debit", "premium"),
        (a.org, 4, -20, "debit", "standard"),
        (a.org, 4, 4, "provider_error_refund", "standard"),
        (b.org, 5, -400, "debit", "premium"),
    ] {
        sqlx::query(
            "INSERT INTO credit_ledger (org_id, delta_qcr, bucket, reason, engine_tier, \
             created_at) VALUES ($1, $2, 'monthly', $3, $4, $5)",
        )
        .bind(org)
        .bind(delta)
        .bind(reason)
        .bind(tier)
        .bind(ago(days))
        .execute(&pool)
        .await
        .expect("ledger");
    }

    // The premise of the test: ownership is only in `organization_id`.
    let defaulted: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM projects WHERE organization_id IS NOT NULL \
         AND org_id = default_org_id()",
    )
    .fetch_one(&pool)
    .await
    .expect("count");
    assert_eq!(defaulted, 2);

    // Phase 1: real repository write paths where only projects.organization_id
    // is set and org_id holds default_org_id(). Explicit recipe predicates
    // must return hand-computed results and isolate A from B.
    assert_hand_computed(&pool, a.ctx(), now).await;
    for recipe in RECIPES {
        let w = widget_at(&pool, a.ctx(), recipe, now).await.to_string();
        for foreign in ["tenant-b-only", "foreign-row", "Umbrella", "Hooli"] {
            assert!(
                !w.contains(foreign),
                "{recipe} leaked {foreign} (default org_id)"
            );
        }
        if recipe == "credit_burn_and_margin_forecast" {
            continue;
        }
        let mut params = parameters(recipe);
        params["brand_id"] = json!(uuid_of(b.brand).to_string());
        let result = execute_at(&pool, a.ctx(), recipe, params, now).await;
        assert!(
            matches!(result, Err(RecipeError::NotFound("brand"))),
            "{recipe} (default org_id)"
        );
    }

    // With org_id still defaulted, an RLS-subject role reads the same rows
    // through the analytics policies and none of another organization's.
    let legacy = rls_pool(&pool).await;
    let legacy_storage = Storage::from_pool(legacy.clone());
    let mut tx = guarded_transaction(&legacy_storage, a.org, EngineConfig::default())
        .await
        .expect("tx");
    let visible: Vec<String> =
        sqlx::query_scalar("SELECT DISTINCT domain FROM citations ORDER BY domain")
            .fetch_all(&mut *tx)
            .await
            .expect("citations");
    assert_eq!(visible, ["acme.com", "globex.com", "review.example"]);
    let projects: Vec<String> = sqlx::query_scalar("SELECT name FROM projects ORDER BY name")
        .fetch_all(&mut *tx)
        .await
        .expect("projects");
    assert_eq!(projects, ["Acme"]);
    tx.rollback().await.expect("rollback");
    let mut plain = legacy_storage
        .begin_in_org(a.org)
        .await
        .expect("plain transaction");
    let hidden: i64 = sqlx::query_scalar("SELECT count(*) FROM citations")
        .fetch_one(&mut *plain)
        .await
        .expect("citations");
    assert_eq!(hidden, 0, "outside analytics the existing policies apply");
    plain.rollback().await.expect("rollback");
    assert_hand_computed(&legacy, a.ctx(), now).await;
    for recipe in RECIPES {
        let w = widget_at(&legacy, a.ctx(), recipe, now).await.to_string();
        for foreign in ["tenant-b-only", "foreign-row", "Umbrella", "Hooli"] {
            assert!(
                !w.contains(foreign),
                "{recipe} leaked {foreign} (RLS role, default org_id)"
            );
        }
    }
    legacy.close().await;

    // Phase 2: under a non-superuser NOBYPASSRLS role with org_id populated
    // per migration 20260617220000_rls_enable.sql, Postgres RLS itself confines
    // rows to the active app.org and all six recipes still match.
    sqlx::query("UPDATE projects SET org_id = organization_id WHERE organization_id IS NOT NULL")
        .execute(&pool)
        .await
        .expect("sync projects org_id");
    sqlx::query(
        "UPDATE prompts p SET org_id = COALESCE(p.organization_id, pj.org_id)          FROM projects pj WHERE pj.id = p.project_id",
    )
    .execute(&pool)
    .await
    .expect("sync prompts org_id");
    sqlx::query(
        "UPDATE prompt_runs r SET org_id = COALESCE(r.organization_id, p.org_id)          FROM prompts p WHERE p.id = r.prompt_id",
    )
    .execute(&pool)
    .await
    .expect("sync prompt_runs org_id");
    sqlx::query(
        "UPDATE mentions m SET org_id = COALESCE(m.organization_id, r.org_id)          FROM prompt_runs r WHERE r.id = m.prompt_run_id",
    )
    .execute(&pool)
    .await
    .expect("sync mentions org_id");
    sqlx::query(
        "UPDATE citations c SET org_id = COALESCE(c.organization_id, r.org_id)          FROM prompt_runs r WHERE r.id = c.prompt_run_id",
    )
    .execute(&pool)
    .await
    .expect("sync citations org_id");
    sqlx::query(
        "UPDATE audit_runs a SET org_id = pj.org_id          FROM projects pj WHERE pj.id = a.project_id",
    )
    .execute(&pool)
    .await
    .expect("sync audit_runs org_id");
    sqlx::query(
        "UPDATE extracted_claims c SET organization_id = r.org_id          FROM prompt_runs r WHERE r.id = c.prompt_run_id AND c.organization_id IS NULL",
    )
    .execute(&pool)
    .await
    .expect("sync extracted_claims organization_id");

    let restricted = rls_pool(&pool).await;
    let (bypasses,): (bool,) = sqlx::query_as(
        "SELECT rolsuper OR rolbypassrls FROM pg_roles WHERE rolname = current_user",
    )
    .fetch_one(&restricted)
    .await
    .expect("role");
    assert!(!bypasses, "row-level security must apply to this role");

    // Row-level security on its own shows A its rows and none of B's.
    let restricted_storage = Storage::from_pool(restricted.clone());
    let mut tx = guarded_transaction(&restricted_storage, a.org, EngineConfig::default())
        .await
        .expect("tx");
    let visible: Vec<String> =
        sqlx::query_scalar("SELECT DISTINCT domain FROM citations ORDER BY domain")
            .fetch_all(&mut *tx)
            .await
            .expect("citations");
    assert_eq!(visible, ["acme.com", "globex.com", "review.example"]);
    let projects: Vec<String> = sqlx::query_scalar("SELECT name FROM projects ORDER BY name")
        .fetch_all(&mut *tx)
        .await
        .expect("projects");
    assert_eq!(projects, ["Acme"]);
    tx.rollback().await.expect("rollback");

    // All six recipes, under the restricted RLS role and as a superuser.
    for database in [&restricted, &pool] {
        assert_hand_computed(database, a.ctx(), now).await;

        for recipe in RECIPES {
            let w = widget_at(database, a.ctx(), recipe, now).await.to_string();
            for foreign in ["tenant-b-only", "foreign-row", "Umbrella", "Hooli"] {
                assert!(!w.contains(foreign), "{recipe} leaked {foreign}");
            }
            if recipe == "credit_burn_and_margin_forecast" {
                continue;
            }
            let mut params = parameters(recipe);
            params["brand_id"] = json!(uuid_of(b.brand).to_string());
            let result = execute_at(database, a.ctx(), recipe, params, now).await;
            assert!(
                matches!(result, Err(RecipeError::NotFound("brand"))),
                "{recipe}"
            );
        }

        // Every audit row carries the shared default `org_id`; that is not
        // ownership.
        for (ctx, domain, owned) in [
            (a.ctx(), "acme.com", true),
            (a.ctx(), "unused.example", true),
            (b.ctx(), "tenant-b-only.example", true),
            (a.ctx(), "tenant-b-only.example", false),
            (b.ctx(), "acme.com", false),
            (b.ctx(), "review.example", false),
        ] {
            let result = execute_at(
                database,
                ctx,
                "readiness_vs_citation_correlation",
                json!({ "domain": domain }),
                now,
            )
            .await;
            match result {
                Ok(_) => assert!(owned, "{domain} must be hidden"),
                Err(RecipeError::NotFound("domain")) => assert!(!owned, "{domain} must be owned"),
                Err(e) => panic!("{domain}: {e}"),
            }
        }
    }
    restricted.close().await;
}
