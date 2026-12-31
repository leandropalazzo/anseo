//! Stories 69.1 and 69.5 — the governed recipes against seeded
//! two-organization data.
//! Requires Postgres (`DATABASE_URL`).
//!
//! The fixed clock is 2026-06-30T12:00Z, so a 7-day window is
//! current = 06-24..06-30 and previous = 06-17..06-23.

use anseo_analytics::semantic::{
    catalog, guarded_transaction, run_recipe_at, EngineConfig, Gate, RecipeError, RunContext,
    RunOutcome, WIDGET_SPEC_SCHEMA,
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

const RECIPES: [&str; 8] = [
    "provider_sov_trend",
    "apex_www_parity_evidence",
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
        "provider_sov_comparison" | "provider_sov_trend" => json!({"window_days": 7}),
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

    // The trend totals use the comparison's definition, so they agree.
    let w = widget_at(pool, ctx, "provider_sov_trend", now).await;
    assert_eq!(w["status"], "ok");
    assert_eq!(kpi(&w, "share_of_voice"), (Some(50.0), Some(-16.6667)));
    assert_eq!(
        w["table"]["rows"],
        json!([["anthropic", 1, 1, 1, 100.0], ["openai", 2, 1, 3, 33.3333]])
    );

    // The seeded audit reports are empty, so there is no page evidence.
    let w = widget_at(pool, ctx, "apex_www_parity_evidence", now).await;
    assert_eq!(w["status"], "ok");
    let unknown = "insufficient_evidence";
    assert_eq!(
        w["table"]["rows"],
        json!([
            [
                "acme.com",
                unknown,
                "acme.com",
                null,
                null,
                0,
                0,
                5,
                "anthropic, openai",
                0,
                null
            ],
            [
                "review.example",
                unknown,
                "www.review.example",
                null,
                null,
                0,
                0,
                4,
                "openai",
                0,
                null
            ],
            [
                "unused.example",
                unknown,
                "unused.example",
                null,
                null,
                0,
                0,
                0,
                null,
                0,
                null
            ],
        ])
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

/// Set `org_id` to `org` on the rows under `project`'s prompts whose
/// `organization_id` is `named`.
async fn move_rows_naming(pool: &PgPool, project: Uuid, named: Uuid, org: Uuid) {
    let mut tx = pool.begin().await.expect("begin");
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await
        .expect("triggers off");
    let prompts = "SELECT id FROM prompts WHERE project_id = $3";
    let runs = format!("SELECT id FROM prompt_runs WHERE prompt_id IN ({prompts})");
    for (table, under) in [
        ("prompt_runs", format!("prompt_id IN ({prompts})")),
        ("mentions", format!("prompt_run_id IN ({runs})")),
        ("citations", format!("prompt_run_id IN ({runs})")),
    ] {
        let moved = sqlx::query(&format!(
            "UPDATE {table} SET org_id = $2 WHERE organization_id = $1 AND {under}"
        ))
        .bind(named)
        .bind(org)
        .bind(project)
        .execute(&mut *tx)
        .await
        .expect("move");
        assert!(moved.rows_affected() > 0, "{table}");
    }
    tx.commit().await.expect("commit");
}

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

/// A project written through the repository for a new organization.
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

    // Story 70.2: the repository write paths stamp the owning organization in
    // `org_id`, so nothing is left in the default organization.
    for table in [
        "projects",
        "prompts",
        "prompt_runs",
        "mentions",
        "citations",
        "audit_runs",
    ] {
        let defaulted: i64 = sqlx::query_scalar(&format!(
            "SELECT COUNT(*) FROM {table} WHERE org_id = default_org_id()"
        ))
        .fetch_one(&pool)
        .await
        .expect("count");
        assert_eq!(defaulted, 0, "{table}");
    }

    let restricted = rls_pool(&pool).await;
    let (bypasses,): (bool,) = sqlx::query_as(
        "SELECT rolsuper OR rolbypassrls FROM pg_roles WHERE rolname = current_user",
    )
    .fetch_one(&restricted)
    .await
    .expect("role");
    assert!(!bypasses, "row-level security must apply to this role");

    // Model the legacy row that names B while hanging under A's prompt as it
    // exists after the backfill: a third-organization org_id is left unchanged.
    // The parent guard refuses to create one now, so triggers are off here.
    move_rows_naming(&pool, uuid_of(a.brand), b.org, b.org).await;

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

        // Readiness is limited to the organization's own domains.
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

    // The other legacy shape, A's `org_id` on a row naming B: row security
    // shows it to A, and the recipes' organization predicate still drops it.
    move_rows_naming(&pool, uuid_of(a.brand), b.org, a.org).await;
    for database in [&restricted, &pool] {
        assert_hand_computed(database, a.ctx(), now).await;
        for recipe in RECIPES {
            let w = widget_at(database, a.ctx(), recipe, now).await.to_string();
            for foreign in ["foreign-row", "Hooli"] {
                assert!(!w.contains(foreign), "{recipe} leaked {foreign}");
            }
        }
    }
    restricted.close().await;
}

// ---------------------------------------------------------------------------
// Story 69.5 — share-of-voice trend and apex / www parity
// ---------------------------------------------------------------------------

const TREND: &str = "provider_sov_trend";
const PARITY: &str = "apex_www_parity_evidence";

#[test]
fn trend_and_parity_are_brand_scoped_without_a_capability() {
    let catalog = catalog().expect("catalog");
    for id in [TREND, PARITY] {
        let recipe = catalog.recipe(id).expect("registered");
        assert_eq!(recipe.version, 1);
        assert!(recipe.brand_scoped);
        assert_eq!(recipe.required_capability, None);
        assert_eq!(recipe.gate(), Gate::Open);
        assert!(recipe.permitted_by(&[]));
    }
}

/// `(day, share)` of every measured point of one provider.
fn measured(widget: &Value, provider: &str) -> Vec<(String, f64)> {
    widget["series"]
        .as_array()
        .expect("series")
        .iter()
        .find(|s| s["id"] == provider)
        .unwrap_or_else(|| panic!("missing series {provider}: {widget}"))["points"]
        .as_array()
        .expect("points")
        .iter()
        .filter_map(|p| Some((p["x"].as_str()?.to_string(), p["y"].as_f64()?)))
        .collect()
}

fn days(points: &[(&str, f64)]) -> Vec<(String, f64)> {
    points.iter().map(|(d, y)| (d.to_string(), *y)).collect()
}

async fn trend(pool: &PgPool, ctx: RunContext, parameters: Value) -> Value {
    let outcome = execute(pool, ctx, TREND, parameters)
        .await
        .expect("trend runs");
    serde_json::to_value(&outcome.widget).expect("serialize")
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn the_trend_is_daily_per_provider_with_gaps_and_filters(pool: PgPool) {
    let (a, b) = seed(&pool).await;

    let w = trend(&pool, a.ctx(), json!({"window_days": 7})).await;
    assert_eq!(w["status"], "ok");
    assert_eq!(
        measured(&w, "anthropic"),
        days(&[("2026-06-26", 100.0)]),
        "the failed run and days without runs are gaps"
    );
    assert_eq!(
        measured(&w, "openai"),
        days(&[("2026-06-25", 0.0), ("2026-06-27", 50.0)]),
        "a day where only a competitor is mentioned is a measured zero"
    );
    // Every day of the window is on the axis, unmeasured ones as null.
    let points = w["series"][0]["points"].as_array().expect("points");
    assert_eq!(points.len(), 7);
    assert_eq!(
        points[0],
        json!({"x": "2026-06-24", "date": "2026-06-24", "y": null})
    );
    assert_eq!(w, trend(&pool, a.ctx(), json!({"window_days": 7})).await);

    let w = trend(
        &pool,
        a.ctx(),
        json!({"window_days": 7, "providers": ["openai"]}),
    )
    .await;
    assert_eq!(w["series"].as_array().map(Vec::len), Some(1));
    assert_eq!(w["table"]["rows"], json!([["openai", 2, 1, 3, 33.3333]]));
    assert_eq!(kpi(&w, "share_of_voice").0, Some(33.3333));

    let w = trend(
        &pool,
        a.ctx(),
        json!({"window_days": 2, "end_date": "2026-06-19"}),
    )
    .await;
    assert_eq!(measured(&w, "openai"), days(&[("2026-06-18", 50.0)]));
    assert_eq!(measured(&w, "anthropic"), days(&[("2026-06-19", 100.0)]));
    assert_eq!(w["series"][0]["points"].as_array().map(Vec::len), Some(2));

    // Another brand of the same organization has its own trend.
    let (brand, prompt) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        "INSERT INTO projects (id, name, organization_id, org_id) VALUES ($1, 'Hooli', $2, $2)",
    )
    .bind(brand)
    .bind(a.id)
    .execute(&pool)
    .await
    .expect("project");
    sqlx::query(
        "INSERT INTO prompts (id, project_id, name, text, org_id) \
         VALUES ($1, $2, 'other', 'other?', $3)",
    )
    .bind(prompt)
    .bind(brand)
    .bind(a.id)
    .execute(&pool)
    .await
    .expect("prompt");
    let other = Org {
        id: a.id,
        brand,
        prompt,
    };
    run(&pool, &other, "2026-06-28", "gemini", "ok", &["Hooli"], &[]).await;
    let w = trend(
        &pool,
        a.ctx(),
        json!({"window_days": 7, "brand_id": brand.to_string()}),
    )
    .await;
    assert_eq!(w["table"]["rows"], json!([["gemini", 1, 1, 1, 100.0]]));
    assert!(matches!(
        execute(
            &pool,
            b.ctx(),
            TREND,
            json!({"brand_id": brand.to_string()})
        )
        .await,
        Err(RecipeError::NotFound("brand"))
    ));
}

/// The trend recipe at the fixed clock under a row cap of `cap` per query.
async fn trend_capped(
    pool: &PgPool,
    ctx: RunContext,
    cap: usize,
    parameters: Value,
) -> Result<RunOutcome, RecipeError> {
    run_recipe_at(
        &Storage::from_pool(pool.clone()),
        EngineConfig {
            row_cap: cap,
            ..EngineConfig::default()
        },
        ctx,
        TREND,
        &parameters,
        at(TODAY),
    )
    .await
}

/// A refused trend: `RowLimit`, never a widget.
async fn assert_trend_refused(pool: &PgPool, ctx: RunContext, cap: usize, parameters: Value) {
    match trend_capped(pool, ctx, cap, parameters.clone()).await {
        Err(RecipeError::RowLimit) => {}
        Ok(outcome) => panic!(
            "cap {cap}, {parameters}: expected RowLimit, got a result with truncated = {} and \
             rows {}",
            outcome.widget.provenance.truncated,
            serde_json::to_value(&outcome.widget.table.rows).expect("serialize")
        ),
        Err(other) => panic!("cap {cap}, {parameters}: expected RowLimit, got {other}"),
    }
}

/// The daily query returns one row per measured day and provider of the
/// current period and one row per provider of the previous period. A cut
/// result would show measured days as gaps and lose the previous period, so a
/// result over the row cap is refused, never cut. A shorter window or a
/// `providers` filter brings it under the cap.
#[sqlx::test(migrations = "../storage/migrations")]
async fn a_trend_over_the_row_cap_is_refused_not_cut(pool: PgPool) {
    let a = org(&pool, "Acme").await;
    let both: &[&str] = &["Acme", "Globex"];
    for (day, provider, mentions) in [
        // Previous period of the four-day window: one row per provider.
        ("2026-06-24", "openai", both),
        ("2026-06-25", "anthropic", &["Globex"][..]),
        // Current period: four measured days of openai, two of anthropic.
        ("2026-06-27", "openai", both),
        ("2026-06-28", "openai", &["Acme"][..]),
        ("2026-06-29", "openai", &["Globex"][..]),
        ("2026-06-30", "openai", both),
        ("2026-06-29", "anthropic", &["Acme"][..]),
        ("2026-06-30", "anthropic", both),
        // A successful run without a tracked mention: counted, not measured.
        ("2026-06-28", "anthropic", &[][..]),
    ] {
        run(&pool, &a, day, provider, "ok", mentions, &[]).await;
    }
    let four_days = json!({"window_days": 4});

    // Six current rows fit six rows; the two previous-period rows, which sort
    // last, do not: refused.
    assert_trend_refused(&pool, a.ctx(), 6, four_days.clone()).await;
    // One row over the cap (8 = 7 + 1) is refused too.
    assert_trend_refused(&pool, a.ctx(), 7, four_days.clone()).await;

    // Exactly at the cap (8 rows, cap 8) the result is complete.
    let outcome = trend_capped(&pool, a.ctx(), 8, four_days.clone())
        .await
        .expect("a trend at the cap runs");
    let w = serde_json::to_value(&outcome.widget).expect("serialize");
    assert!(!outcome.widget.provenance.truncated, "{w}");
    // Eight daily rows and one runs row per provider.
    assert_eq!(outcome.widget.provenance.row_count, 10, "{w}");
    assert_eq!(
        measured(&w, "openai"),
        days(&[
            ("2026-06-27", 50.0),
            ("2026-06-28", 100.0),
            ("2026-06-29", 0.0),
            ("2026-06-30", 50.0)
        ]),
        "{w}"
    );
    assert_eq!(
        measured(&w, "anthropic"),
        days(&[("2026-06-29", 100.0), ("2026-06-30", 50.0)]),
        "{w}"
    );
    assert_eq!(
        w["table"]["rows"],
        json!([["anthropic", 3, 2, 3, 66.6667], ["openai", 4, 3, 6, 50.0]]),
        "{w}"
    );
    // 5 of 9 now, 1 of 3 in the previous period.
    assert_eq!(
        kpi(&w, "share_of_voice"),
        (Some(55.5556), Some(22.2223)),
        "{w}"
    );
    // The default cap gives the same widget.
    assert_eq!(w, trend(&pool, a.ctx(), four_days.clone()).await);

    // A shorter window under the cap that refused four days: complete.
    let outcome = trend_capped(&pool, a.ctx(), 6, json!({"window_days": 2}))
        .await
        .expect("a shorter trend runs");
    let w = serde_json::to_value(&outcome.widget).expect("serialize");
    assert!(!outcome.widget.provenance.truncated, "{w}");
    // Four current rows, one previous row (openai) and two runs rows.
    assert_eq!(outcome.widget.provenance.row_count, 7, "{w}");
    assert_eq!(
        measured(&w, "openai"),
        days(&[("2026-06-29", 0.0), ("2026-06-30", 50.0)]),
        "{w}"
    );
    assert_eq!(
        measured(&w, "anthropic"),
        days(&[("2026-06-29", 100.0), ("2026-06-30", 50.0)]),
        "{w}"
    );
    assert_eq!(
        w["table"]["rows"],
        json!([
            ["anthropic", 2, 2, 3, 66.6667],
            ["openai", 2, 1, 3, 33.3333]
        ]),
        "{w}"
    );
    // 3 of 6 now, 2 of 3 in the previous two days.
    assert_eq!(
        kpi(&w, "share_of_voice"),
        (Some(50.0), Some(-16.6667)),
        "{w}"
    );

    // A `providers` filter under the same cap and the same four days: complete.
    let outcome = trend_capped(
        &pool,
        a.ctx(),
        6,
        json!({"window_days": 4, "providers": ["anthropic"]}),
    )
    .await
    .expect("a filtered trend runs");
    let w = serde_json::to_value(&outcome.widget).expect("serialize");
    assert!(!outcome.widget.provenance.truncated, "{w}");
    // Two current rows, one previous row and one runs row.
    assert_eq!(outcome.widget.provenance.row_count, 4, "{w}");
    assert_eq!(w["series"].as_array().map(Vec::len), Some(1), "{w}");
    assert_eq!(
        measured(&w, "anthropic"),
        days(&[("2026-06-29", 100.0), ("2026-06-30", 50.0)]),
        "{w}"
    );
    assert_eq!(
        w["table"]["rows"],
        json!([["anthropic", 3, 2, 3, 66.6667]]),
        "{w}"
    );
    // 2 of 3 now, 0 of 1 in the previous period.
    assert_eq!(
        kpi(&w, "share_of_voice"),
        (Some(66.6667), Some(66.6667)),
        "{w}"
    );
}

/// The runs query returns one row per provider with a successful run, also
/// for providers whose runs mention no tracked entity. It is refused over the
/// row cap like the daily query, also when the daily query fits.
#[sqlx::test(migrations = "../storage/migrations")]
async fn a_trend_whose_provider_totals_exceed_the_row_cap_is_refused(pool: PgPool) {
    let a = org(&pool, "Acme").await;
    run(&pool, &a, "2026-06-29", "openai", "ok", &["Acme"], &[]).await;
    run(&pool, &a, "2026-06-29", "anthropic", "ok", &[], &[]).await;
    run(&pool, &a, "2026-06-30", "gemini", "ok", &[], &[]).await;
    let two_days = json!({"window_days": 2});

    // One daily row fits two rows; the three runs rows do not.
    assert_trend_refused(&pool, a.ctx(), 2, two_days.clone()).await;

    let outcome = trend_capped(&pool, a.ctx(), 3, two_days)
        .await
        .expect("a trend at the cap runs");
    let w = serde_json::to_value(&outcome.widget).expect("serialize");
    assert!(!outcome.widget.provenance.truncated, "{w}");
    assert_eq!(outcome.widget.provenance.row_count, 4, "{w}");
    assert_eq!(
        w["table"]["rows"],
        json!([
            ["anthropic", 1, 0, 0, null],
            ["gemini", 1, 0, 0, null],
            ["openai", 1, 1, 1, 100.0]
        ]),
        "{w}"
    );
}

/// One audit of `target` at `day` with the given `report`.
async fn audit_report(pool: &PgPool, org: &Org, target: &str, day: &str, report: Value) {
    sqlx::query(
        "INSERT INTO audit_runs (id, project_id, target, overall_score, pages_crawled, \
         report, created_at, org_id) VALUES ($1, $2, $3, 50, 1, $4, $5, $6)",
    )
    .bind(Uuid::new_v4())
    .bind(org.brand)
    .bind(target)
    .bind(report)
    .bind(at(day))
    .bind(org.id)
    .execute(pool)
    .await
    .expect("audit");
}

/// The report shape the audit crawler stores: final URLs and findings.
fn report(pages: &[(&str, &str)]) -> Value {
    let pages: Vec<Value> = pages
        .iter()
        .map(|(url, canonical)| {
            json!({"url": url, "score": 50, "findings": [
                {"rule_id": "identity.site_name", "status": "pass"},
                {"rule_id": "identity.canonical_url", "status": canonical},
            ]})
        })
        .collect();
    json!({ "pages": pages })
}

async fn parity(pool: &PgPool, ctx: RunContext, parameters: Value) -> Value {
    let outcome = execute(pool, ctx, PARITY, parameters)
        .await
        .expect("parity runs");
    serde_json::to_value(&outcome.widget).expect("serialize")
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn parity_evidence_and_statuses_follow_stored_data(pool: PgPool) {
    let a = org(&pool, "Acme").await;
    let b = org(&pool, "Initech").await;
    for (target, pages) in [
        (
            "https://apex.example",
            report(&[("https://apex.example/", "pass")]),
        ),
        (
            "https://www.web.example/",
            report(&[("https://www.web.example/a", "fail")]),
        ),
        (
            "https://split.example",
            report(&[("https://split.example/", "pass")]),
        ),
        (
            "https://moved.example",
            report(&[
                ("https://www.moved.example/", "pass"),
                ("https://moved.example/b", "warn"),
            ]),
        ),
        (
            "https://quiet.example",
            report(&[("https://quiet.example/", "pass")]),
        ),
        ("https://old.example", json!({})),
        ("https://odd.example", json!({"pages": "none"})),
        ("https://bare.example", json!({"pages": [{}, {"url": 7}]})),
        (
            "https://both.example",
            report(&[("https://both.example/", "pass")]),
        ),
        (
            "https://www.both.example",
            report(&[("https://www.both.example/", "pass")]),
        ),
    ] {
        audit_report(&pool, &a, target, "2026-06-20", pages).await;
    }
    // Only the latest audit of a target host counts.
    audit_report(
        &pool,
        &a,
        "https://apex.example",
        "2026-06-01",
        report(&[("https://elsewhere.example/", "fail")]),
    )
    .await;
    run(
        &pool,
        &a,
        "2026-06-25",
        "openai",
        "ok",
        &[],
        &[
            ("apex.example", 2),
            ("www.web.example", 3),
            ("split.example", 4),
            ("moved.example", 1),
            ("old.example", 1),
            ("both.example", 1),
            ("sub.apex.example", 9),
        ],
    )
    .await;
    let second = run(&pool, &a, "2026-06-26", "anthropic", "ok", &[], &[]).await;
    // The cited URL's host wins over the stored domain.
    sqlx::query(
        "INSERT INTO citations (id, prompt_run_id, domain, url, frequency, org_id) \
         VALUES ($1, $2, 'split.example', 'https://WWW.split.example:443/x?y#z', 5, $3)",
    )
    .bind(Uuid::new_v4())
    .bind(second)
    .bind(a.id)
    .execute(&pool)
    .await
    .expect("citation");
    run(
        &pool,
        &a,
        "2026-06-26",
        "openai",
        "failed",
        &[],
        &[("www.apex.example", 99)],
    )
    .await;
    // Another organization audits and cites the same hosts.
    run(
        &pool,
        &b,
        "2026-06-25",
        "gemini",
        "ok",
        &[],
        &[("www.apex.example", 50), ("tenant-b-only.example", 1)],
    )
    .await;
    for target in ["https://www.apex.example", "https://tenant-b-only.example"] {
        audit_report(
            &pool,
            &b,
            target,
            "2026-06-21",
            report(&[("https://tenant-b-only.example/", "pass")]),
        )
        .await;
    }

    let expected = json!([
        [
            "apex.example",
            "consistent",
            "apex.example",
            "apex.example",
            "declared",
            1,
            0,
            2,
            "openai",
            0,
            null
        ],
        [
            "bare.example",
            "insufficient_evidence",
            "bare.example",
            null,
            null,
            0,
            0,
            0,
            null,
            0,
            null
        ],
        [
            "both.example",
            "split_variants",
            "both.example, www.both.example",
            "both.example, www.both.example",
            "declared",
            2,
            0,
            1,
            "openai",
            0,
            null
        ],
        [
            "moved.example",
            "redirected",
            "moved.example",
            "moved.example, www.moved.example",
            "partial",
            1,
            1,
            1,
            "openai",
            0,
            null
        ],
        [
            "odd.example",
            "insufficient_evidence",
            "odd.example",
            null,
            null,
            0,
            0,
            0,
            null,
            0,
            null
        ],
        [
            "old.example",
            "insufficient_evidence",
            "old.example",
            null,
            null,
            0,
            0,
            1,
            "openai",
            0,
            null
        ],
        [
            "quiet.example",
            "insufficient_evidence",
            "quiet.example",
            "quiet.example",
            "declared",
            1,
            0,
            0,
            null,
            0,
            null
        ],
        [
            "split.example",
            "split_variants",
            "split.example",
            "split.example",
            "declared",
            1,
            0,
            4,
            "openai",
            5,
            "anthropic"
        ],
        [
            "web.example",
            "consistent",
            "www.web.example",
            "www.web.example",
            "missing",
            0,
            1,
            0,
            null,
            3,
            "openai"
        ],
    ]);
    let restricted = rls_pool(&pool).await;
    for database in [&restricted, &pool] {
        let w = parity(database, a.ctx(), json!({})).await;
        assert_eq!(w["status"], "ok");
        assert_eq!(w["table"]["rows"], expected);
        assert_eq!(kpi(&w, "apex_citation_count").0, Some(9.0));
        assert_eq!(kpi(&w, "www_citation_count").0, Some(8.0));
        assert_eq!(kpi(&w, "apex_www_split_domain_count").0, Some(2.0));
        assert!(!w.to_string().contains("tenant-b-only"));
        assert_eq!(w, parity(database, a.ctx(), json!({})).await);
    }
    restricted.close().await;

    let w = parity(&pool, a.ctx(), json!({"domain": "www.split.example"})).await;
    assert_eq!(w["table"]["rows"], json!([expected[7]]));
    assert!(matches!(
        execute(
            &pool,
            a.ctx(),
            PARITY,
            json!({"domain": "tenant-b-only.example"})
        )
        .await,
        Err(RecipeError::NotFound("domain"))
    ));

    // Before the audits there is nothing to report.
    let w = parity(&pool, a.ctx(), json!({"end_date": "2026-05-01"})).await;
    assert_eq!(w["status"], "empty");
    assert_eq!(w["table"]["rows"], json!([]));
}

/// Targets are stored as the caller wrote them. A query, fragment, userinfo or
/// internationalized host must not make an unredirected page look redirected,
/// and citations of the host must still count.
#[sqlx::test(migrations = "../storage/migrations")]
async fn parity_reads_target_hosts_like_final_page_hosts(pool: PgPool) {
    let a = org(&pool, "Acme").await;
    for (target, page) in [
        (
            "https://query.example?ref=1",
            "https://query.example/?ref=1",
        ),
        ("https://fragment.example#top", "https://fragment.example/"),
        (
            "https://user:pw@userinfo.example/",
            "https://userinfo.example/",
        ),
        ("https://münchen.example", "https://xn--mnchen-3ya.example/"),
        (
            "https://xn--mnchen-3ya.example/about",
            "https://xn--mnchen-3ya.example/",
        ),
    ] {
        audit_report(&pool, &a, target, "2026-06-20", report(&[(page, "pass")])).await;
    }
    let cited = run(&pool, &a, "2026-06-21", "openai", "ok", &[], &[]).await;
    for (domain, url, frequency) in [
        ("query.example", Some("https://query.example/pricing"), 2),
        ("fragment.example", None, 3),
        (
            "www.userinfo.example",
            Some("https://www.userinfo.example/"),
            4,
        ),
        (
            "xn--mnchen-3ya.example",
            Some("https://münchen.example/"),
            5,
        ),
    ] {
        sqlx::query(
            "INSERT INTO citations (id, prompt_run_id, domain, url, frequency, org_id) \
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(Uuid::new_v4())
        .bind(cited)
        .bind(domain)
        .bind(url)
        .bind(frequency)
        .bind(a.id)
        .execute(&pool)
        .await
        .expect("citation");
    }

    let w = parity(&pool, a.ctx(), json!({"end_date": "2026-06-30"})).await;
    assert_eq!(w["status"], "ok", "{w}");
    let rows = w["table"]["rows"].as_array().expect("rows");
    let summary: Vec<Value> = rows
        .iter()
        .map(|r| json!([r[0], r[1], r[2], r[7], r[9]]))
        .collect();
    assert_eq!(
        Value::Array(summary),
        json!([
            ["fragment.example", "consistent", "fragment.example", 3, 0],
            ["query.example", "consistent", "query.example", 2, 0],
            [
                "userinfo.example",
                "split_variants",
                "userinfo.example",
                0,
                4
            ],
            [
                "xn--mnchen-3ya.example",
                "consistent",
                "xn--mnchen-3ya.example",
                5,
                0
            ],
        ]),
        "{w}"
    );
    assert!(!w.to_string().contains("user:pw"), "{w}");
    // The two spellings of the internationalized host are one target host, so
    // only its latest audit counts: one declared page, not two.
    let idn = rows
        .iter()
        .find(|r| r[0] == "xn--mnchen-3ya.example")
        .expect("idn row");
    assert_eq!(
        (idn[5].clone(), idn[6].clone()),
        (json!(1), json!(0)),
        "{idn}"
    );

    // Filtering by a listed domain finds it, also when the stored target was
    // written with a query, fragment, userinfo or in Unicode.
    for domain in [
        "query.example",
        "fragment.example",
        "userinfo.example",
        "xn--mnchen-3ya.example",
    ] {
        let w = parity(
            &pool,
            a.ctx(),
            json!({"end_date": "2026-06-30", "domain": domain}),
        )
        .await;
        let rows = w["table"]["rows"].as_array().expect("rows");
        assert_eq!(rows.len(), 1, "{domain}: {w}");
        assert_eq!(rows[0][0], domain, "{domain}: {w}");
    }
    // Another organization cannot filter by these domains.
    let b = org(&pool, "Initech").await;
    for domain in ["query.example", "xn--mnchen-3ya.example"] {
        assert!(
            matches!(
                execute(
                    &pool,
                    b.ctx(),
                    PARITY,
                    json!({"end_date": "2026-06-30", "domain": domain})
                )
                .await,
                Err(RecipeError::NotFound("domain"))
            ),
            "{domain}"
        );
    }
}

/// The latest audit of a target host is chosen after the host is normalized:
/// a newer audit stored under another spelling of the same host supersedes an
/// older one that ended on a different host.
#[sqlx::test(migrations = "../storage/migrations")]
async fn parity_latest_audit_follows_the_normalized_target_host(pool: PgPool) {
    let a = org(&pool, "Acme").await;
    audit_report(
        &pool,
        &a,
        "https://münchen.example",
        "2026-06-10",
        report(&[("https://www.xn--mnchen-3ya.example/", "pass")]),
    )
    .await;
    audit_report(
        &pool,
        &a,
        "https://xn--mnchen-3ya.example/about",
        "2026-06-20",
        report(&[("https://xn--mnchen-3ya.example/", "pass")]),
    )
    .await;
    audit_report(
        &pool,
        &a,
        "https://dot.example.",
        "2026-06-10",
        report(&[("https://www.dot.example/", "pass")]),
    )
    .await;
    audit_report(
        &pool,
        &a,
        "https://dot.example",
        "2026-06-20",
        report(&[("https://dot.example/", "fail")]),
    )
    .await;
    let cited = run(&pool, &a, "2026-06-21", "openai", "ok", &[], &[]).await;
    for url in ["https://xn--mnchen-3ya.example/", "https://dot.example/"] {
        sqlx::query(
            "INSERT INTO citations (id, prompt_run_id, domain, url, frequency, org_id) \
             VALUES ($1, $2, 'unused', $3, 1, $4)",
        )
        .bind(Uuid::new_v4())
        .bind(cited)
        .bind(url)
        .bind(a.id)
        .execute(&pool)
        .await
        .expect("citation");
    }
    let w = parity(&pool, a.ctx(), json!({"end_date": "2026-06-30"})).await;
    let rows = w["table"]["rows"].as_array().expect("rows");
    let summary: Vec<Value> = rows
        .iter()
        .map(|r| json!([r[0], r[1], r[2], r[3], r[5], r[6]]))
        .collect();
    assert_eq!(
        Value::Array(summary),
        json!([
            [
                "dot.example",
                "consistent",
                "dot.example",
                "dot.example",
                0,
                1
            ],
            [
                "xn--mnchen-3ya.example",
                "consistent",
                "xn--mnchen-3ya.example",
                "xn--mnchen-3ya.example",
                1,
                0
            ],
        ]),
        "{w}"
    );
}

/// Citations are grouped by host before the row cap, so many cited URLs on the
/// audited hosts do not cut the counts.
#[sqlx::test(migrations = "../storage/migrations")]
async fn parity_citation_counts_survive_a_small_row_cap(pool: PgPool) {
    let a = org(&pool, "Acme").await;
    audit_report(
        &pool,
        &a,
        "https://capped.example",
        "2026-06-20",
        report(&[("https://capped.example/", "pass")]),
    )
    .await;
    let cited = run(&pool, &a, "2026-06-21", "openai", "ok", &[], &[]).await;
    for i in 0..6 {
        for host in ["capped.example", "www.capped.example"] {
            sqlx::query(
                "INSERT INTO citations (id, prompt_run_id, domain, url, frequency, org_id) \
                 VALUES ($1, $2, $3, $4, 1, $5)",
            )
            .bind(Uuid::new_v4())
            .bind(cited)
            .bind(host)
            .bind(format!("https://{host}/page-{i}?q={i}"))
            .bind(a.id)
            .execute(&pool)
            .await
            .expect("citation");
        }
    }
    let outcome = run_recipe_at(
        &Storage::from_pool(pool.clone()),
        EngineConfig {
            row_cap: 3,
            ..EngineConfig::default()
        },
        a.ctx(),
        PARITY,
        &json!({"end_date": "2026-06-30"}),
        at("2026-06-30"),
    )
    .await
    .expect("parity runs");
    let w = serde_json::to_value(&outcome.widget).expect("serialize");
    assert!(!outcome.widget.provenance.truncated, "{w}");
    let row = &w["table"]["rows"][0];
    assert_eq!(row[0], "capped.example", "{w}");
    assert_eq!(row[1], "split_variants", "{w}");
    assert_eq!(
        (row[7].clone(), row[9].clone()),
        (json!(6), json!(6)),
        "{w}"
    );
}

/// One citation of `domain`, with an optional cited URL.
async fn cite(pool: &PgPool, org: &Org, run: Uuid, domain: &str, url: Option<&str>, count: i32) {
    sqlx::query(
        "INSERT INTO citations (id, prompt_run_id, domain, url, frequency, org_id) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(Uuid::new_v4())
    .bind(run)
    .bind(domain)
    .bind(url)
    .bind(count)
    .bind(org.id)
    .execute(pool)
    .await
    .expect("citation");
}

/// The parity recipe at the fixed clock under a row cap of `cap` per query.
async fn parity_capped(
    pool: &PgPool,
    ctx: RunContext,
    cap: usize,
    parameters: Value,
) -> Result<RunOutcome, RecipeError> {
    run_recipe_at(
        &Storage::from_pool(pool.clone()),
        EngineConfig {
            row_cap: cap,
            ..EngineConfig::default()
        },
        ctx,
        PARITY,
        &parameters,
        at(TODAY),
    )
    .await
}

/// The citations query returns only the audited hosts, so cited hosts that
/// are not audited, however many and wherever they sort, cannot push the
/// audited hosts' rows past the row cap.
#[sqlx::test(migrations = "../storage/migrations")]
async fn parity_citations_ignore_unrelated_hosts_under_a_small_row_cap(pool: PgPool) {
    let a = org(&pool, "Acme").await;
    audit_report(
        &pool,
        &a,
        "https://capped.example",
        "2026-06-20",
        report(&[("https://capped.example/", "pass")]),
    )
    .await;
    let openai = run(&pool, &a, "2026-06-21", "openai", "ok", &[], &[]).await;
    let anthropic = run(&pool, &a, "2026-06-22", "anthropic", "ok", &[], &[]).await;
    // Forty hosts that are not audited; all sort before `www.`.
    for i in 0..40 {
        let host = format!("a{i:02}.unrelated.example");
        let url = format!("https://{host}/page");
        cite(&pool, &a, openai, &host, (i % 2 == 0).then_some(&url), 7).await;
        cite(&pool, &a, anthropic, &host, None, 7).await;
    }
    cite(&pool, &a, openai, "capped.example", None, 3).await;
    cite(
        &pool,
        &a,
        openai,
        "www.capped.example",
        Some("https://www.capped.example/a"),
        4,
    )
    .await;
    cite(&pool, &a, anthropic, "www.capped.example", None, 2).await;

    let outcome = parity_capped(&pool, a.ctx(), 4, json!({}))
        .await
        .expect("parity runs");
    let w = serde_json::to_value(&outcome.widget).expect("serialize");
    assert!(!outcome.widget.provenance.truncated, "{w}");
    // One audit row and one citation row per audited host and provider.
    assert_eq!(outcome.widget.provenance.row_count, 4, "{w}");
    assert_eq!(
        w["table"]["rows"],
        json!([[
            "capped.example",
            "split_variants",
            "capped.example",
            "capped.example",
            "declared",
            1,
            0,
            3,
            "openai",
            6,
            "anthropic, openai"
        ]]),
        "{w}"
    );
    assert!(!w.to_string().contains("unrelated"), "{w}");
}

/// The audits query keeps the latest audit of each target host, with one row
/// per final page host, newest audit first. Many audited URLs on one host and
/// many pages per audit cannot hide the newest audit behind the row cap.
#[sqlx::test(migrations = "../storage/migrations")]
async fn parity_keeps_the_newest_audit_of_a_host_under_a_small_row_cap(pool: PgPool) {
    let a = org(&pool, "Acme").await;
    // Older audits of several URLs on one host; every page was redirected.
    for (day, target) in [
        ("2026-06-10", "https://many.example/a"),
        ("2026-06-11", "https://many.example/b"),
        ("2026-06-12", "https://MANY.example/c?x=1"),
        ("2026-06-13", "https://many.example:443/d"),
        ("2026-06-14", "https://user@many.example./e#f"),
    ] {
        let pages: Vec<String> = (0..3)
            .map(|i| format!("https://www.many.example/{day}/{i}"))
            .collect();
        let pages: Vec<(&str, &str)> = pages.iter().map(|p| (p.as_str(), "fail")).collect();
        audit_report(&pool, &a, target, day, report(&pages)).await;
    }
    // The newest audit is clean: thirty pages, all on the target host.
    let pages: Vec<String> = (0..30)
        .map(|i| format!("https://many.example/page-{i}"))
        .collect();
    let pages: Vec<(&str, &str)> = pages.iter().map(|p| (p.as_str(), "pass")).collect();
    audit_report(
        &pool,
        &a,
        "https://many.example/new",
        "2026-06-20",
        report(&pages),
    )
    .await;
    let cited = run(&pool, &a, "2026-06-21", "openai", "ok", &[], &[]).await;
    cite(&pool, &a, cited, "many.example", None, 2).await;

    let outcome = parity_capped(&pool, a.ctx(), 2, json!({}))
        .await
        .expect("parity runs");
    let w = serde_json::to_value(&outcome.widget).expect("serialize");
    assert!(!outcome.widget.provenance.truncated, "{w}");
    // One row for the newest audit and one for the cited apex host.
    assert_eq!(outcome.widget.provenance.row_count, 2, "{w}");
    assert_eq!(
        w["table"]["rows"],
        json!([[
            "many.example",
            "consistent",
            "many.example",
            "many.example",
            "declared",
            30,
            0,
            2,
            "openai",
            0,
            null
        ]]),
        "{w}"
    );
}

/// `domain` restricts both queries in SQL: only that domain's rows are read,
/// so a result that is too large without the filter fits with it. A result
/// over the row cap is refused, never cut. A domain of another organization
/// is not found.
#[sqlx::test(migrations = "../storage/migrations")]
async fn parity_domain_filter_restricts_the_rows_read(pool: PgPool) {
    let a = org(&pool, "Acme").await;
    let b = org(&pool, "Initech").await;
    let cited = run(&pool, &a, "2026-06-25", "openai", "ok", &[], &[]).await;
    for (day, host) in [
        ("2026-06-11", "one.example"),
        ("2026-06-12", "two.example"),
        ("2026-06-13", "three.example"),
        ("2026-06-14", "four.example"),
        ("2026-06-20", "wanted.example"),
    ] {
        let page = format!("https://{host}/");
        audit_report(
            &pool,
            &a,
            &format!("https://{host}"),
            day,
            report(&[(page.as_str(), "pass")]),
        )
        .await;
        cite(&pool, &a, cited, host, None, 1).await;
        cite(&pool, &a, cited, &format!("www.{host}"), None, 2).await;
    }
    // A target SQL cannot compare with the filter is left to the host parser.
    audit_report(
        &pool,
        &a,
        "https://bücher.example",
        "2026-06-15",
        report(&[("https://xn--bcher-kva.example/", "pass")]),
    )
    .await;
    cite(
        &pool,
        &a,
        cited,
        "xn--bcher-kva.example",
        Some("https://BÜCHER.example./x"),
        5,
    )
    .await;
    audit_report(
        &pool,
        &b,
        "https://tenant-b-only.example",
        "2026-06-20",
        report(&[("https://tenant-b-only.example/", "pass")]),
    )
    .await;

    // Six audited hosts do not fit two rows: refused, not cut.
    assert!(matches!(
        parity_capped(&pool, a.ctx(), 2, json!({})).await,
        Err(RecipeError::RowLimit)
    ));

    let outcome = parity_capped(&pool, a.ctx(), 2, json!({"domain": "www.wanted.example"}))
        .await
        .expect("filtered parity runs");
    let w = serde_json::to_value(&outcome.widget).expect("serialize");
    assert!(!outcome.widget.provenance.truncated, "{w}");
    // Audits: the wanted host and the host left to the parser. Cited hosts
    // left to the parser: the one Unicode spelling. Citations: the wanted
    // domain's apex and www host.
    assert_eq!(outcome.widget.provenance.row_count, 5, "{w}");
    assert_eq!(
        w["table"]["rows"],
        json!([[
            "wanted.example",
            "split_variants",
            "wanted.example",
            "wanted.example",
            "declared",
            1,
            0,
            1,
            "openai",
            2,
            "openai"
        ]]),
        "{w}"
    );
    assert_eq!(kpi(&w, "apex_citation_count").0, Some(1.0));
    assert_eq!(kpi(&w, "www_citation_count").0, Some(2.0));

    // The Unicode target is found by its punycode domain, with the citation
    // whose URL spells the host in Unicode, upper case and a trailing dot.
    let outcome = parity_capped(
        &pool,
        a.ctx(),
        2,
        json!({"domain": "xn--bcher-kva.example"}),
    )
    .await
    .expect("filtered parity runs");
    let w = serde_json::to_value(&outcome.widget).expect("serialize");
    // One audit, one cited host left to the parser, one citation row.
    assert_eq!(outcome.widget.provenance.row_count, 3, "{w}");
    let rows = w["table"]["rows"].as_array().expect("rows");
    assert_eq!(rows.len(), 1, "{w}");
    assert_eq!(
        json!([rows[0][0], rows[0][1], rows[0][7], rows[0][9]]),
        json!(["xn--bcher-kva.example", "consistent", 5, 0]),
        "{w}"
    );

    for (ctx, domain) in [
        (a.ctx(), "tenant-b-only.example"),
        (b.ctx(), "wanted.example"),
        (b.ctx(), "xn--bcher-kva.example"),
    ] {
        assert!(
            matches!(
                parity_capped(&pool, ctx, 2, json!({ "domain": domain })).await,
                Err(RecipeError::NotFound("domain"))
            ),
            "{domain}"
        );
    }
}

/// Cited hosts that SQL cannot decide (here: spelled in Unicode) are read by
/// the URL parser once per distinct host, not once per provider. Hosts that
/// are not audited never reach the citation counts. When there are more such
/// hosts than the row cap, the result is refused, never cut.
#[sqlx::test(migrations = "../storage/migrations")]
async fn parity_undecided_cited_hosts_are_bounded_and_never_change_the_counts(pool: PgPool) {
    let a = org(&pool, "Acme").await;
    audit_report(
        &pool,
        &a,
        "https://capped.example",
        "2026-06-20",
        report(&[("https://capped.example/", "pass")]),
    )
    .await;
    let openai = run(&pool, &a, "2026-06-21", "openai", "ok", &[], &[]).await;
    let anthropic = run(&pool, &a, "2026-06-22", "anthropic", "ok", &[], &[]).await;
    for i in 0..40 {
        let url = format!("https://ünrelated-{i:02}.example/page");
        cite(&pool, &a, openai, "unused", Some(&url), 7).await;
        cite(&pool, &a, anthropic, "unused", Some(&url), 7).await;
    }
    cite(&pool, &a, openai, "CAPPED.example", None, 3).await;
    // Full-width letters: the URL parser maps them to `www.capped.example`.
    cite(
        &pool,
        &a,
        anthropic,
        "unused",
        Some("https://www.ｃａｐｐｅｄ.example/a"),
        4,
    )
    .await;

    let outcome = parity_capped(&pool, a.ctx(), 41, json!({}))
        .await
        .expect("parity runs");
    let w = serde_json::to_value(&outcome.widget).expect("serialize");
    assert!(!outcome.widget.provenance.truncated, "{w}");
    // One audit row, 41 distinct cited hosts left to the parser, and one
    // citation row for each of the two audited hosts.
    assert_eq!(outcome.widget.provenance.row_count, 44, "{w}");
    assert_eq!(
        w["table"]["rows"],
        json!([[
            "capped.example",
            "split_variants",
            "capped.example",
            "capped.example",
            "declared",
            1,
            0,
            3,
            "openai",
            4,
            "anthropic"
        ]]),
        "{w}"
    );
    assert!(matches!(
        parity_capped(&pool, a.ctx(), 40, json!({})).await,
        Err(RecipeError::RowLimit)
    ));
}

/// Hosts spelled in upper case, in Unicode, with a trailing dot or with a tab
/// inside the URL, for audits, final pages and citations. Returns what the
/// parity recipe reports, with and without the `domain` filter.
async fn parity_of_mixed_host_spellings(pool: &PgPool) -> Value {
    let a = org(pool, "Acme").await;
    audit_report(
        pool,
        &a,
        "https://BÜCHER.example/a",
        "2026-06-10",
        report(&[("https://www.xn--bcher-kva.example/", "fail")]),
    )
    .await;
    // The newest audit of the same host, under another spelling.
    audit_report(
        pool,
        &a,
        "https://bücher.example./b",
        "2026-06-20",
        report(&[("https://BÜCHER.example/x", "pass")]),
    )
    .await;
    audit_report(
        pool,
        &a,
        "HTTPS://Acme.Example:443/",
        "2026-06-18",
        report(&[("https://ACME.example/", "pass")]),
    )
    .await;
    let cited = run(pool, &a, "2026-06-25", "openai", "ok", &[], &[]).await;
    for (domain, url, count) in [
        (
            "xn--bcher-kva.example",
            Some("https://BÜCHER.example./x"),
            5,
        ),
        ("WWW.BÜCHER.example", None, 2),
        ("xn--bcher-kva.example", None, 1),
        ("unused", Some("HTTPS://ACME.example:443/pricing"), 3),
        ("unused", Some("https://ac\tme.example/p"), 4),
        // Cited, but not audited.
        ("xn--l-fga.example", Some("https://ÖL.example/"), 7),
        ("other.example", None, 9),
    ] {
        cite(pool, &a, cited, domain, url, count).await;
    }
    let all = parity_capped(pool, a.ctx(), 100, json!({}))
        .await
        .expect("parity runs");
    let one = parity_capped(
        pool,
        a.ctx(),
        100,
        json!({"domain": "xn--bcher-kva.example"}),
    )
    .await
    .expect("filtered parity runs");
    json!({
        "rows": serde_json::to_value(&all.widget.table.rows).expect("rows"),
        "row_count": all.widget.provenance.row_count,
        "filtered_rows": serde_json::to_value(&one.widget.table.rows).expect("rows"),
        "filtered_row_count": one.widget.provenance.row_count,
    })
}

/// A migrated database with its own locale, created beside the test database
/// and dropped again by [`drop_database`].
async fn database_with_locale(pool: &PgPool, name: &str, locale: &str) -> PgPool {
    // `name` and `locale` are fixed text of this file, never test input.
    sqlx::query(&format!(
        "CREATE DATABASE {name} TEMPLATE template0 ENCODING 'UTF8' {locale}"
    ))
    .execute(pool)
    .await
    .expect("create database");
    let options = pool.connect_options().as_ref().clone().database(name);
    let created = PgPool::connect_with(options).await.expect("connect");
    sqlx::migrate!("../storage/migrations")
        .run(&created)
        .await
        .expect("migrate");
    created
}

async fn drop_database(pool: &PgPool, created: PgPool, name: &str) {
    created.close().await;
    sqlx::query(&format!("DROP DATABASE {name} WITH (FORCE)"))
        .execute(pool)
        .await
        .expect("drop database");
}

/// The parity recipe reads every host with the URL parser, so its result is
/// the same in a database whose locale folds only ASCII letters (`C`) and in
/// one that folds all letters (ICU, or the cluster's own locale). The test
/// creates both databases itself, so it does not depend on the cluster.
#[sqlx::test(migrations = "../storage/migrations")]
async fn parity_hosts_do_not_depend_on_the_database_locale(pool: PgPool) {
    let suffix = Uuid::new_v4().simple().to_string();
    let folds = |database: PgPool| async move {
        sqlx::query_scalar::<_, bool>("SELECT lower('BÜCHER') = 'bücher'")
            .fetch_one(&database)
            .await
            .expect("probe")
    };
    let mut results = vec![(
        "test database",
        folds(pool.clone()).await,
        parity_of_mixed_host_spellings(&pool).await,
    )];

    let c_name = format!("parity_c_{suffix}");
    let c = database_with_locale(&pool, &c_name, "LC_COLLATE 'C' LC_CTYPE 'C'").await;
    let c_result = parity_of_mixed_host_spellings(&c).await;
    results.push(("C locale", folds(c.clone()).await, c_result));
    drop_database(&pool, c, &c_name).await;

    let has_icu: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_collation WHERE collprovider = 'i')")
            .fetch_one(&pool)
            .await
            .expect("icu");
    if has_icu {
        let icu_name = format!("parity_icu_{suffix}");
        let icu = database_with_locale(
            &pool,
            &icu_name,
            "LOCALE_PROVIDER icu ICU_LOCALE 'und' LC_COLLATE 'C' LC_CTYPE 'C'",
        )
        .await;
        let icu_result = parity_of_mixed_host_spellings(&icu).await;
        results.push(("ICU locale", folds(icu.clone()).await, icu_result));
        drop_database(&pool, icu, &icu_name).await;
    }

    // The two behaviours of SQL `lower()` are really exercised.
    let folding = |label: &str| results.iter().find(|r| r.0 == label).map(|r| r.1);
    assert_eq!(folding("C locale"), Some(false));
    if has_icu {
        assert_eq!(folding("ICU locale"), Some(true));
    }

    let bucher = json!([
        "xn--bcher-kva.example",
        "split_variants",
        "xn--bcher-kva.example",
        "xn--bcher-kva.example",
        "declared",
        1,
        0,
        6,
        "openai",
        2,
        "openai"
    ]);
    let expected = json!({
        "rows": [
            [
                "acme.example",
                "consistent",
                "acme.example",
                "acme.example",
                "declared",
                1,
                0,
                7,
                "openai",
                0,
                null
            ],
            bucher,
        ],
        // Audits: one per target spelling (3). Cited hosts left to the
        // parser: 4. Citations: one per kept host key (5).
        "row_count": 12,
        "filtered_rows": [bucher],
        // Audits: the two spellings left to the parser. Cited hosts: 4.
        // Citations: the three keys of the wanted domain.
        "filtered_row_count": 9,
    });
    for (label, _, result) in &results {
        assert_eq!(result, &expected, "{label}");
    }
}

/// A self-hosted audit of a local file has no host: its path must not be
/// listed as a domain (`/tmp/page.html` is not the domain `tmp`).
#[sqlx::test(migrations = "../storage/migrations")]
async fn parity_does_not_list_local_file_audits_as_domains(pool: PgPool) {
    let a = org(&pool, "Acme").await;
    for target in [
        "/tmp/page.html",
        "fixtures/page.html",
        "page.html",
        "./page.html",
        "file:///tmp/page.html",
    ] {
        audit_report(&pool, &a, target, "2026-06-20", report(&[(target, "pass")])).await;
    }
    audit_report(
        &pool,
        &a,
        "https://real.example",
        "2026-06-19",
        report(&[("https://real.example/", "pass")]),
    )
    .await;
    run(
        &pool,
        &a,
        "2026-06-21",
        "openai",
        "ok",
        &[],
        &[
            ("tmp", 9),
            ("fixtures", 9),
            ("page.html", 9),
            ("real.example", 1),
        ],
    )
    .await;

    let w = parity(&pool, a.ctx(), json!({})).await;
    let rows = w["table"]["rows"].as_array().expect("rows");
    let domains: Vec<&Value> = rows.iter().map(|r| &r[0]).collect();
    assert_eq!(json!(domains), json!(["real.example"]), "{w}");
    assert_eq!(kpi(&w, "apex_citation_count").0, Some(1.0));

    // With only local file audits there is nothing to report.
    sqlx::query("DELETE FROM audit_runs WHERE target = 'https://real.example'")
        .execute(&pool)
        .await
        .expect("delete");
    let w = parity(&pool, a.ctx(), json!({})).await;
    assert_eq!(w["status"], "empty", "{w}");
    assert_eq!(w["table"]["rows"], json!([]), "{w}");
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn trend_and_parity_report_a_missing_source(pool: PgPool) {
    let (a, _b) = seed(&pool).await;
    sqlx::query("ALTER TABLE mentions DROP COLUMN entity CASCADE")
        .execute(&pool)
        .await
        .expect("drop");
    sqlx::query("ALTER TABLE audit_runs DROP COLUMN report CASCADE")
        .execute(&pool)
        .await
        .expect("drop");
    for (recipe, source) in [(TREND, "mentions.entity"), (PARITY, "audit_runs.report")] {
        let w = widget(&pool, a.ctx(), recipe).await;
        assert_eq!(w["status"], "source_unavailable", "{recipe}");
        assert!(w["message"].as_str().is_some_and(|m| m.contains(source)));
        assert_eq!(w["series"], json!([]), "{recipe}");
        assert_eq!(w["table"]["rows"], json!([]), "{recipe}");
    }
}

#[sqlx::test(migrations = "../storage/migrations")]
async fn analytics_read_policies_are_gone_and_never_enabled(pool: PgPool) {
    let policies: Vec<String> = sqlx::query_scalar(
        "SELECT polname::text FROM pg_policy WHERE polname LIKE 'rls\\_analytics\\_%'",
    )
    .fetch_all(&pool)
    .await
    .expect("policies");
    assert_eq!(policies, Vec::<String>::new());

    let org: Uuid = sqlx::query_scalar("SELECT id FROM organizations WHERE slug = 'default'")
        .fetch_one(&pool)
        .await
        .expect("org");
    let mut tx = guarded_transaction(
        &Storage::from_pool(pool.clone()),
        org,
        EngineConfig::default(),
    )
    .await
    .expect("tx");
    let (scope, analytics_read): (String, Option<String>) = sqlx::query_as(
        "SELECT current_setting('app.org'), current_setting('app.analytics_read', true)",
    )
    .fetch_one(&mut *tx)
    .await
    .expect("settings");
    assert_eq!(scope, org.to_string());
    assert_eq!(analytics_read, None);
}
