//! Story 69.1 — the six governed recipes against seeded two-organization data.
//! Requires Postgres (`DATABASE_URL`).
//!
//! The fixed clock is 2026-06-30T12:00Z, so a 7-day window is
//! current = 06-24..06-30 and previous = 06-17..06-23.

use anseo_analytics::semantic::{
    guarded_transaction, run_recipe_at, EngineConfig, RecipeError, RunContext, RunOutcome,
    WIDGET_SPEC_SCHEMA,
};
use anseo_storage::Storage;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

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
    run_recipe_at(
        &Storage::from_pool(pool.clone()),
        EngineConfig::default(),
        ctx,
        recipe,
        &parameters,
        at("2026-06-30"),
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
    let outcome = execute(pool, ctx, recipe, parameters(recipe))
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

    let w = widget(&pool, a.ctx(), "citation_drop_diagnostics").await;
    assert_eq!(kpi(&w, "citation_count"), (Some(5.0), Some(-1.0)));
    assert_eq!(kpi(&w, "successful_run_count"), (Some(3.0), Some(1.0)));
    assert_eq!(
        kpi(&w, "brand_mention_presence_rate"),
        (Some(66.6667), Some(-33.3333))
    );

    let w = widget(&pool, a.ctx(), "provider_sov_comparison").await;
    assert_eq!(w["chart_type"], "bar");
    assert_eq!(kpi(&w, "share_of_voice"), (Some(50.0), Some(-16.6667)));
    assert_eq!(
        w["series"][0]["points"],
        json!([{"x": "anthropic", "y": 100.0}, {"x": "openai", "y": 33.3333}])
    );

    let w = widget(&pool, a.ctx(), "readiness_vs_citation_correlation").await;
    assert_eq!(kpi(&w, "readiness_citation_correlation").0, Some(0.9449));
    assert_eq!(kpi(&w, "readiness_score").0, Some(53.3333));
    assert_eq!(kpi(&w, "domain_citation_rate").0, Some(40.0));

    let w = widget(&pool, a.ctx(), "credit_burn_and_margin_forecast").await;
    assert_eq!(kpi(&w, "run_credits_consumed").0, Some(14.0));
    assert_eq!(kpi(&w, "run_credit_burn_rate").0, Some(2.0));
    assert_eq!(kpi(&w, "run_credits_remaining").0, Some(110.0));
    assert_eq!(kpi(&w, "run_credit_days_to_exhaustion").0, Some(55.0));
    assert_eq!(kpi(&w, "run_credit_margin_at_reset").0, Some(90.0));

    let w = widget(&pool, a.ctx(), "claim_fact_check_gaps").await;
    assert_eq!(kpi(&w, "brand_claim_count").0, Some(4.0));
    assert_eq!(kpi(&w, "claim_gap_count").0, Some(3.0));
    assert_eq!(kpi(&w, "claim_gap_rate").0, Some(75.0));

    let w = widget(&pool, a.ctx(), "citation_source_domain_gaps").await;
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
