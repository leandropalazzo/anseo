//! Story 61.1 — database-free estimator for scheduled prompt runs.
//!
//! All arithmetic is in integer qcr (4 qcr = 1 cr). Each engine is priced with
//! the same classifier and plan helper the credit gate uses to debit, so an
//! estimate and the charge for the same request cannot drift.
//!
//! The caller supplies the organization's server-side plan; nothing here is
//! taken from the client except the requested engines and cadences.

use serde::Serialize;

use crate::{
    plan_limits, EngineCreditTier, ManagedRunClassification, Plan, PlanCostError, QCR_PER_CREDIT,
};

/// Runs per month for each cadence. Fixed integers, not calendar averages.
pub const DAILY_RUNS_PER_MONTH: u64 = 30;
pub const TWICE_WEEKLY_RUNS_PER_MONTH: u64 = 8;
pub const WEEKLY_RUNS_PER_MONTH: u64 = 4;

pub use anseo_core::Cadence;

pub fn runs_per_month(cadence: Cadence) -> u64 {
    match cadence {
        Cadence::Daily => DAILY_RUNS_PER_MONTH,
        Cadence::TwiceWeekly => TWICE_WEEKLY_RUNS_PER_MONTH,
        Cadence::Weekly => WEEKLY_RUNS_PER_MONTH,
    }
}

/// Whose key pays the provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EstimateMode {
    Managed,
    ByoKey,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct EngineSpec {
    pub provider: String,
    /// The model the run will name to the provider. Never defaulted here: an
    /// empty model is refused.
    pub model: String,
    /// Whether the run asks for web search or grounding.
    pub search: bool,
}

/// `prompt_count` prompts sharing one cadence and engine list.
#[derive(Debug, Clone)]
pub struct PromptGroup {
    pub prompt_count: u64,
    pub cadence: Cadence,
    pub engines: Vec<EngineSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EstimateError {
    #[error("BYO-key runs require an Agency or Enterprise plan")]
    ByokNotAllowed,
    #[error("{reason}")]
    UnsupportedModel { reason: String },
    #[error(
        "model `{model}` is a frontier model and requires BYOK; \
         use credential_mode=byo_key with an Agency or Enterprise plan"
    )]
    FrontierRequiresByok { model: String },
    #[error("the estimate exceeds the supported range")]
    Overflow,
}

impl EstimateError {
    pub fn code(&self) -> &'static str {
        match self {
            EstimateError::ByokNotAllowed => "byok_not_allowed",
            EstimateError::UnsupportedModel { .. } => "unsupported_model",
            EstimateError::FrontierRequiresByok { .. } => "frontier_model_requires_byok",
            EstimateError::Overflow => "estimate_overflow",
        }
    }

    pub fn http_status(&self) -> u16 {
        match self {
            EstimateError::ByokNotAllowed => 403,
            _ => 422,
        }
    }
}

/// The tier and per-run qcr of one engine call on `plan`.
pub fn price_engine(
    plan: Plan,
    mode: EstimateMode,
    engine: &EngineSpec,
    allow_frontier: bool,
) -> Result<(EngineCreditTier, u64), EstimateError> {
    let tier = match mode {
        EstimateMode::ByoKey => {
            if !plan_limits(plan).byok_enabled {
                return Err(EstimateError::ByokNotAllowed);
            }
            if engine.model.trim().is_empty() {
                return Err(EstimateError::UnsupportedModel {
                    reason: "a model is required".to_string(),
                });
            }
            EngineCreditTier::ByoKey
        }
        EstimateMode::Managed => match EngineCreditTier::classify_managed_with_search(
            &engine.provider,
            &engine.model,
            engine.search,
            allow_frontier,
        ) {
            ManagedRunClassification::Charge(tier) => tier,
            ManagedRunClassification::RejectFrontierRequiresByok => {
                return Err(EstimateError::FrontierRequiresByok {
                    model: engine.model.clone(),
                })
            }
            ManagedRunClassification::RejectUnsupported(reason) => {
                return Err(EstimateError::UnsupportedModel { reason })
            }
        },
    };
    let qcr = plan
        .cost_qcr_for(tier)
        .map_err(|PlanCostError::ByokNotAllowed| EstimateError::ByokNotAllowed)?;
    let qcr = u64::try_from(qcr).map_err(|_| EstimateError::Overflow)?;
    Ok((tier, qcr))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EngineEstimate {
    pub provider: String,
    pub model: String,
    pub search: bool,
    pub tier: EngineCreditTier,
    /// Cost of one run.
    pub qcr: u64,
    pub runs_per_month: u64,
    pub monthly_qcr: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CadenceSubtotal {
    pub cadence: Cadence,
    pub prompts: u64,
    pub runs_per_month: u64,
    pub monthly_qcr: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct CadenceFactors {
    pub daily: u64,
    #[serde(rename = "2x_week")]
    pub twice_weekly: u64,
    pub weekly: u64,
}

impl Default for CadenceFactors {
    fn default() -> Self {
        Self {
            daily: DAILY_RUNS_PER_MONTH,
            twice_weekly: TWICE_WEEKLY_RUNS_PER_MONTH,
            weekly: WEEKLY_RUNS_PER_MONTH,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Estimate {
    pub engines: Vec<EngineEstimate>,
    pub cadence_subtotals: Vec<CadenceSubtotal>,
    pub monthly_qcr: u64,
    /// `monthly_qcr / 4` as an exact decimal string.
    pub monthly_credits: String,
    pub cadence_factors: CadenceFactors,
    /// The organization's balance, for information only.
    pub remaining_qcr: Option<i64>,
    pub remaining_credits: Option<String>,
}

/// `qcr / 4` as an exact decimal string: `"480"`, `"0.25"`, `"1.5"`.
pub fn credits_from_qcr(qcr: i64) -> String {
    let per_credit = QCR_PER_CREDIT.unsigned_abs() as u64;
    let magnitude = qcr.unsigned_abs();
    let sign = if qcr < 0 { "-" } else { "" };
    let whole = magnitude / per_credit;
    let fraction = match magnitude % per_credit {
        0 => "",
        1 => ".25",
        2 => ".5",
        _ => ".75",
    };
    format!("{sign}{whole}{fraction}")
}

fn add(a: u64, b: u64) -> Result<u64, EstimateError> {
    a.checked_add(b).ok_or(EstimateError::Overflow)
}

fn mul(a: u64, b: u64) -> Result<u64, EstimateError> {
    a.checked_mul(b).ok_or(EstimateError::Overflow)
}

/// `Σ prompts Σ engines qcr(engine) × runs_per_month(cadence)`.
pub fn estimate(
    plan: Plan,
    mode: EstimateMode,
    groups: &[PromptGroup],
    allow_frontier: bool,
    remaining_qcr: Option<i64>,
) -> Result<Estimate, EstimateError> {
    use std::collections::BTreeMap;

    let mut engines: BTreeMap<EngineSpec, EngineEstimate> = BTreeMap::new();
    let mut cadences: BTreeMap<Cadence, CadenceSubtotal> = BTreeMap::new();
    let mut monthly_qcr = 0u64;

    for group in groups {
        let subtotal = cadences.entry(group.cadence).or_insert(CadenceSubtotal {
            cadence: group.cadence,
            prompts: 0,
            runs_per_month: 0,
            monthly_qcr: 0,
        });
        subtotal.prompts = add(subtotal.prompts, group.prompt_count)?;
        let runs = mul(group.prompt_count, runs_per_month(group.cadence))?;

        for engine in &group.engines {
            let (tier, qcr) = price_engine(plan, mode, engine, allow_frontier)?;
            let cost = mul(runs, qcr)?;
            let line = engines.entry(engine.clone()).or_insert(EngineEstimate {
                provider: engine.provider.clone(),
                model: engine.model.clone(),
                search: engine.search,
                tier,
                qcr,
                runs_per_month: 0,
                monthly_qcr: 0,
            });
            line.runs_per_month = add(line.runs_per_month, runs)?;
            line.monthly_qcr = add(line.monthly_qcr, cost)?;
            subtotal.runs_per_month = add(subtotal.runs_per_month, runs)?;
            subtotal.monthly_qcr = add(subtotal.monthly_qcr, cost)?;
            monthly_qcr = add(monthly_qcr, cost)?;
        }
    }

    let total = i64::try_from(monthly_qcr).map_err(|_| EstimateError::Overflow)?;
    Ok(Estimate {
        engines: engines.into_values().collect(),
        cadence_subtotals: cadences.into_values().collect(),
        monthly_qcr,
        monthly_credits: credits_from_qcr(total),
        cadence_factors: CadenceFactors::default(),
        remaining_qcr,
        remaining_credits: remaining_qcr.map(credits_from_qcr),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLANS: [Plan; 5] = [
        Plan::Free,
        Plan::Starter,
        Plan::Pro,
        Plan::Agency,
        Plan::Enterprise,
    ];

    fn engine(provider: &str, model: &str) -> EngineSpec {
        EngineSpec {
            provider: provider.into(),
            model: model.into(),
            search: false,
        }
    }

    fn group(prompt_count: u64, cadence: Cadence, engines: Vec<EngineSpec>) -> PromptGroup {
        PromptGroup {
            prompt_count,
            cadence,
            engines,
        }
    }

    fn managed(groups: &[PromptGroup]) -> Result<Estimate, EstimateError> {
        estimate(Plan::Pro, EstimateMode::Managed, groups, false, None)
    }

    /// 30 prompts × 2 engines × 8 runs = 480 runs a month. At the Tier-2 weight
    /// of 8 qcr that is 3,840 qcr (960 cr); 1,920 qcr (480 cr) is the same
    /// shape at 4 qcr a run. The formula and weights are authoritative.
    #[test]
    fn epic_example() {
        for (engines, qcr, credits) in [
            (
                [
                    engine("perplexity", "sonar-large-online-128k"),
                    engine("perplexity", "sonar-small-online-128k"),
                ],
                3_840,
                "960",
            ),
            (
                [
                    engine("openai", "gpt-6-luna"),
                    engine("anthropic", "claude-haiku-5-5"),
                ],
                1_920,
                "480",
            ),
        ] {
            let got = managed(&[group(30, Cadence::TwiceWeekly, engines.to_vec())]).unwrap();
            assert_eq!(got.monthly_qcr, qcr);
            assert_eq!(got.monthly_credits, credits);
            assert_eq!(got.cadence_subtotals[0].runs_per_month, 480);
        }
    }

    #[test]
    fn each_cadence_uses_its_fixed_factor() {
        for (cadence, name, factor) in [
            (Cadence::Daily, "daily", 30),
            (Cadence::TwiceWeekly, "2x_week", 8),
            (Cadence::Weekly, "weekly", 4),
        ] {
            assert_eq!(runs_per_month(cadence), factor);
            assert_eq!(Cadence::parse(name), Some(cadence));
            assert_eq!(serde_json::to_value(cadence).unwrap(), name);
            let got = managed(&[group(1, cadence, vec![engine("openai", "gpt-6-luna")])]).unwrap();
            assert_eq!(got.monthly_qcr, factor * 4, "{name}");
        }
        assert_eq!(Cadence::parse("monthly"), None);
        assert_eq!(
            serde_json::to_value(CadenceFactors::default()).unwrap(),
            serde_json::json!({"daily": 30, "2x_week": 8, "weekly": 4})
        );
    }

    #[test]
    fn mixed_cadences_and_engines_are_summed() {
        let got = managed(&[
            group(
                2,
                Cadence::Daily,
                vec![engine("openai", "gpt-6-luna"), engine("openai", "gpt-4o")],
            ),
            group(3, Cadence::Weekly, vec![engine("openai", "gpt-6-luna")]),
        ])
        .unwrap();
        assert_eq!(got.monthly_qcr, 2 * 30 * (4 + 16) + 3 * 4 * 4);
        let subtotals: Vec<_> = got
            .cadence_subtotals
            .iter()
            .map(|s| (s.cadence, s.prompts, s.monthly_qcr))
            .collect();
        assert_eq!(
            subtotals,
            [(Cadence::Daily, 2, 1_200), (Cadence::Weekly, 3, 48)]
        );
        let luna = got
            .engines
            .iter()
            .find(|e| e.model == "gpt-6-luna")
            .unwrap();
        assert_eq!((luna.qcr, luna.runs_per_month), (4, 72));
        assert_eq!(luna.tier, EngineCreditTier::Tier1Standard);
    }

    #[test]
    fn byok_is_plan_gated_on_all_five_plans() {
        let groups = [group(
            5,
            Cadence::Daily,
            vec![engine("openai", "gpt-6.3-astra")],
        )];
        for plan in PLANS {
            let got = estimate(plan, EstimateMode::ByoKey, &groups, false, None);
            if matches!(plan, Plan::Agency | Plan::Enterprise) {
                let got = got.unwrap();
                assert_eq!(got.monthly_qcr, 150, "{plan}");
                assert_eq!(got.monthly_credits, "37.5");
                assert_eq!(got.engines[0].qcr, 1);
                assert_eq!(got.engines[0].tier, EngineCreditTier::ByoKey);
            } else {
                let error = got.unwrap_err();
                assert_eq!(error, EstimateError::ByokNotAllowed, "{plan}");
                assert_eq!(
                    (error.http_status(), error.code()),
                    (403, "byok_not_allowed")
                );
            }
        }
    }

    #[test]
    fn unresolvable_models_are_refused_and_never_tier_one() {
        for (provider, model) in [
            ("openai", ""),
            ("openai", "default"),
            ("openai", "auto"),
            ("openai", "gpt-77"),
            ("openrouter", ""),
            ("openrouter", "openrouter/auto"),
            ("openrouter", "auto"),
            ("openrouter", "openrouter/free"),
            ("openrouter", "switchpoint/router"),
            ("unknown-provider", "gpt-6-luna"),
        ] {
            for search in [false, true] {
                let spec = EngineSpec {
                    search,
                    ..engine(provider, model)
                };
                let error =
                    price_engine(Plan::Pro, EstimateMode::Managed, &spec, true).unwrap_err();
                assert!(
                    matches!(error, EstimateError::UnsupportedModel { .. }),
                    "{provider}/{model}: {error:?}"
                );
                assert_eq!(error.http_status(), 422);
            }
        }
    }

    #[test]
    fn frontier_models_need_byok_unless_allowed() {
        for (provider, model) in [
            ("openai", "gpt-6.3-astra"),
            ("openai", "gpt-6-3-astra"),
            ("anthropic", "claude-fable"),
            ("openrouter", "anthropic/claude-fable-5.2"),
        ] {
            let spec = engine(provider, model);
            let error =
                price_engine(Plan::Agency, EstimateMode::Managed, &spec, false).unwrap_err();
            assert_eq!(error.code(), "frontier_model_requires_byok", "{model}");
            assert_eq!(
                price_engine(Plan::Agency, EstimateMode::Managed, &spec, true),
                Ok((EngineCreditTier::FrontierManaged, 112))
            );
        }
    }

    #[test]
    fn overflow_is_reported_not_wrapped() {
        let luna = vec![engine("openai", "gpt-6-luna")];
        for groups in [
            // prompts × factor
            vec![group(u64::MAX, Cadence::Weekly, luna.clone())],
            // runs × qcr
            vec![group(u64::MAX / 8, Cadence::Weekly, luna.clone())],
            // sum of groups
            vec![
                group(u64::MAX / 16, Cadence::Weekly, luna.clone()),
                group(u64::MAX / 16, Cadence::Weekly, luna.clone()),
            ],
        ] {
            let error = managed(&groups).unwrap_err();
            assert_eq!(error, EstimateError::Overflow);
            assert_eq!(error.http_status(), 422);
        }
    }

    #[test]
    fn credits_are_exact_decimals() {
        for (qcr, credits) in [
            (0, "0"),
            (1, "0.25"),
            (2, "0.5"),
            (3, "0.75"),
            (4, "1"),
            (1_921, "480.25"),
            (-6, "-1.5"),
        ] {
            assert_eq!(credits_from_qcr(qcr), credits);
        }
        let got = estimate(Plan::Pro, EstimateMode::Managed, &[], false, Some(10)).unwrap();
        assert_eq!(got.remaining_credits.as_deref(), Some("2.5"));
    }

    /// Every model the classifier sells, priced as the credit gate prices it:
    /// classify, then take the tier's weight. `apps/worker` additionally runs
    /// the real gate over every adapter allowlist.
    #[test]
    fn estimate_equals_debit_for_every_allowlisted_model() {
        let models: &[(&str, &[&str])] = &[
            (
                "openai",
                &[
                    "gpt-6-luna",
                    "gpt-6.3-astra",
                    "gpt-6-3-astra",
                    "gpt-4o",
                    "gpt-4o-2024-08-06",
                    "gpt-4o-web_search",
                    "gpt-4o-search-preview",
                    "gpt-4o-search-preview-2025-03-11",
                ],
            ),
            (
                "anthropic",
                &[
                    "claude-haiku-5-5",
                    "claude-haiku-5.5",
                    "claude-5-5-haiku",
                    "claude-haiku-4-5",
                    "claude-haiku-4.5",
                    "claude-3-5-sonnet",
                    "claude-3-5-sonnet-20241022",
                    "claude-sonnet-5-6",
                    "claude-sonnet-5.6",
                    "claude-5-6-sonnet",
                    "claude-sonnet-5-6-web_search",
                    "claude-fable",
                    "claude-fable-5.2",
                    "claude-fable-5-2",
                ],
            ),
            (
                "gemini",
                &[
                    "gemini-3.1-flash-lite",
                    "gemini-3.1-flash-lite-grounding",
                    "gemini-3.8-flash",
                    "gemini-3.8-flash-grounding",
                    "gemini-1.5-pro",
                    "gemini-1.5-pro-002",
                ],
            ),
            ("mistral", &["mistral-large", "mistral-large-2411"]),
            (
                "perplexity",
                &[
                    "sonar",
                    "sonar-large-online-128k",
                    "sonar-small-online-128k",
                    "sonar-large-chat-128k",
                    "sonar-small-chat-128k",
                    "llama-3.1-sonar-large-128k-online",
                    "llama-3.1-sonar-small-128k-online",
                    "sonar-pro",
                    "sonar-reasoning",
                    "sonar-reasoning-pro",
                ],
            ),
            ("grok", &["grok-2-1212", "grok-2-vision-1212", "grok-beta"]),
        ];
        let mut priced = 0;
        for (provider, names) in models {
            for model in *names {
                for search in [false, true] {
                    for allow_frontier in [false, true] {
                        let spec = EngineSpec {
                            search,
                            ..engine(provider, model)
                        };
                        let estimated =
                            price_engine(Plan::Pro, EstimateMode::Managed, &spec, allow_frontier);
                        match EngineCreditTier::classify_managed_with_search(
                            provider,
                            model,
                            search,
                            allow_frontier,
                        ) {
                            ManagedRunClassification::Charge(tier) => {
                                let debited = tier.cost_qcr() as u64;
                                assert_eq!(estimated, Ok((tier, debited)), "{provider}/{model}");
                                priced += 1;
                            }
                            _ => assert!(estimated.is_err(), "{provider}/{model}"),
                        }
                    }
                }
            }
        }
        assert!(priced > 100, "only {priced} combinations priced");
    }
}
