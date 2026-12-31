//! Story 61.1 — the estimate and the worker's debit cannot drift.
//!
//! Every model an adapter lists is priced by the estimator and sent through the
//! worker's real credit gate with the same request parameters.
//!
//! ```sh
//! DATABASE_URL=postgres://... cargo test -p anseo-worker --test estimate_matches_debit -- --ignored
//! ```

use std::sync::Arc;

use anseo_billing::{price_engine, EngineSpec, EstimateMode, Plan};
use anseo_providers::{PreFlightDecision, PreFlightHook};
use anseo_storage::Storage;
use anseo_worker::dispatch::BillingCreditGate;
use sqlx::PgPool;
use uuid::Uuid;

#[sqlx::test(migrations = "../../crates/storage/migrations")]
#[ignore = "live-DB"]
async fn every_allowlisted_model_debits_what_was_estimated(pool: PgPool) {
    let org: Uuid = sqlx::query_scalar(
        "INSERT INTO organizations (slug, name) VALUES ('estimate', 'estimate') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO org_entitlements (org_id, plan, seat_count) VALUES ($1, 'agency', 1)")
        .bind(org)
        .execute(&pool)
        .await
        .unwrap();
    let storage = Arc::new(Storage::from_pool(pool));
    storage
        .credits()
        .grant_monthly_credits(
            org,
            1_000_000,
            chrono::Utc::now() + chrono::Duration::days(30),
            Some("estimate-grant"),
        )
        .await
        .unwrap();
    let gate = BillingCreditGate::new(storage);

    let adapters: [(&str, &[&str]); 6] = [
        ("openai", anseo_providers::openai::SUPPORTED_MODELS),
        ("anthropic", anseo_providers::anthropic::SUPPORTED_MODELS),
        ("gemini", anseo_providers::gemini::SUPPORTED_MODELS),
        ("grok", anseo_providers::grok::SUPPORTED_MODELS),
        ("mistral", anseo_providers::mistral::SUPPORTED_MODELS),
        ("perplexity", anseo_providers::perplexity::SUPPORTED_MODELS),
    ];
    let vendor_prefix = |provider: &str| match provider {
        "gemini" => "google",
        "grok" => "x-ai",
        "mistral" => "mistralai",
        "openai" => "openai",
        "anthropic" => "anthropic",
        _ => "perplexity",
    };
    let requests = adapters.iter().flat_map(|(provider, models)| {
        models.iter().flat_map(move |model| {
            [
                (provider.to_string(), model.to_string()),
                (
                    "openrouter".to_string(),
                    format!("{}/{model}", vendor_prefix(provider)),
                ),
            ]
        })
    });

    let (mut charged, mut refused, mut call) = (0, 0, 0u32);
    for (provider, model) in requests {
        for search in [false, true] {
            let spec = EngineSpec {
                provider: provider.clone(),
                model: model.clone(),
                search,
            };
            let params = if search {
                serde_json::json!({"web_search": true})
            } else {
                serde_json::json!({})
            };
            for (mode, is_byok) in [(EstimateMode::Managed, false), (EstimateMode::ByoKey, true)] {
                call += 1;
                let estimated = price_engine(Plan::Agency, mode, &spec, false);
                let decision = gate
                    .pre_flight(
                        org,
                        Uuid::nil(),
                        &format!("estimate-{call}"),
                        &provider,
                        &model,
                        is_byok,
                        &params,
                    )
                    .await
                    .unwrap();
                match (estimated, decision) {
                    (Ok((_, qcr)), PreFlightDecision::Proceed(receipt)) => {
                        assert_eq!(
                            i64::from(receipt.cost_qcr),
                            qcr as i64,
                            "{provider}/{model} search={search} byok={is_byok}"
                        );
                        charged += 1;
                    }
                    (Err(error), PreFlightDecision::RejectedBeforeDebit { error_code, .. }) => {
                        assert_eq!(error.code(), error_code, "{provider}/{model}");
                        refused += 1;
                    }
                    (estimated, _) => panic!(
                        "{provider}/{model} search={search} byok={is_byok}: \
                         the gate disagrees with the estimate {estimated:?}"
                    ),
                }
            }
        }
    }
    assert!(charged > 100 && refused > 0, "{charged} / {refused}");
}
