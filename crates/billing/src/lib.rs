//! Story 24.1 — Stripe subscription sync and entitlement mapping.
//!
//! Story 60.2 adds the `webhook_parser` module with an enhanced parser for all
//! Stripe event types required by the billing pipeline.

pub mod checkout;
pub mod estimate;
pub mod webhook_parser;

pub use checkout::{
    validate_redirect_url, BillingClient, BillingConfig, BillingError, CheckoutInterval,
    ConfigError, StripeInvoice,
};
pub use estimate::{
    credits_from_qcr, estimate, price_engine, runs_per_month, Cadence, CadenceFactors,
    CadenceSubtotal, EngineEstimate, EngineSpec, Estimate, EstimateError, EstimateMode,
    PromptGroup,
};

use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("stripe request failed: {0}")]
    Request(#[from] reqwest::Error),
    #[error("stripe webhook verification failed: {0}")]
    Webhook(#[from] stripe_webhook::WebhookError),
    #[error("invalid stripe webhook payload: {0}")]
    InvalidPayload(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Plan {
    Free,
    Starter,
    Pro,
    Agency,
    Enterprise,
}

impl Plan {
    pub fn as_str(self) -> &'static str {
        match self {
            Plan::Free => "free",
            Plan::Starter => "starter",
            Plan::Pro => "pro",
            Plan::Agency => "agency",
            Plan::Enterprise => "enterprise",
        }
    }

    pub fn monthly_price_cents(self) -> Option<u32> {
        match self {
            Plan::Free => Some(0),
            Plan::Starter => Some(4900),
            Plan::Pro => Some(14900),
            Plan::Agency => Some(39900),
            Plan::Enterprise => None,
        }
    }

    /// Whether the plan permits Bring-Your-Own-Key engine runs.
    /// Only Agency and Enterprise subscribers may supply their own API key.
    pub fn allows_byok(&self) -> bool {
        matches!(self, Plan::Agency | Plan::Enterprise)
    }

    /// Plan-aware cost in QCR units for one engine invocation.
    ///
    /// Returns `Err(PlanCostError::ByokNotAllowed)` when `tier` is
    /// [`EngineCreditTier::ByoKey`] and this plan does not permit BYOK.
    /// Free, Starter, and Pro are pure managed-credit plans; BYOK is strictly
    /// limited to Agency and Enterprise.
    ///
    /// Every caller that prices or executes an organization's run must use this
    /// method, passing the organization's current server-side plan. A rejected
    /// BYO-key request must not silently fall back to managed execution.
    /// Purchasing top-ups does not enable BYOK.
    pub fn cost_qcr_for(&self, tier: EngineCreditTier) -> Result<i32, PlanCostError> {
        match tier {
            EngineCreditTier::ByoKey if !self.allows_byok() => Err(PlanCostError::ByokNotAllowed),
            _ => Ok(tier.cost_qcr()),
        }
    }
}

impl fmt::Display for Plan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Plan {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "free" => Ok(Plan::Free),
            "starter" => Ok(Plan::Starter),
            "pro" => Ok(Plan::Pro),
            "agency" => Ok(Plan::Agency),
            "enterprise" => Ok(Plan::Enterprise),
            _ => Err(()),
        }
    }
}

// ---------------------------------------------------------------------------
// Story 60.1 — constants
// ---------------------------------------------------------------------------

/// Quarter-credit (QCR) units per one user-facing credit.
pub const QCR_PER_CREDIT: i32 = 4;

/// Free-trial credit grant in QCR units.
pub const FREE_TRIAL_CREDITS_QCR: i32 = 200;

/// Days before an unused top-up pack expires.
pub const TOPUP_ROLLOVER_DAYS: i64 = 90;

// ---------------------------------------------------------------------------
// Story 60.1 — PlanLimits
// ---------------------------------------------------------------------------

/// Hard limits and feature flags associated with each plan tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanLimits {
    /// Monthly credit allowance in QCR units. `None` = unlimited.
    pub monthly_credits_qcr: Option<u32>,
    /// Maximum number of tracked sites. `None` = unlimited.
    pub max_sites: Option<u32>,
    /// Seats included at no extra cost. `None` = unlimited.
    pub included_seats: Option<u32>,
    /// Monthly crawler events included. `None` = unlimited.
    pub crawler_events_monthly: Option<u32>,
    /// Whether the plan allows white-label / org branding.
    pub white_label: bool,
    /// Whether auto-PR generation is enabled.
    pub auto_pr_enabled: bool,
    /// Whether the plan permits Bring-Your-Own-Key runs.
    /// Only Agency and Enterprise may use BYO keys.
    pub byok_enabled: bool,
    /// Credit multiplier applied when the customer supplies their own API key.
    /// `None` for plans where BYOK is not permitted (Free, Starter, Pro).
    pub byo_multiplier: Option<u8>,
}

/// Returns the plan limits for a given plan tier.
pub fn plan_limits(plan: Plan) -> PlanLimits {
    match plan {
        Plan::Free => PlanLimits {
            monthly_credits_qcr: Some(0),
            max_sites: Some(1),
            included_seats: Some(1),
            crawler_events_monthly: Some(0),
            white_label: false,
            auto_pr_enabled: false,
            byok_enabled: false,
            byo_multiplier: None,
        },
        Plan::Starter => PlanLimits {
            monthly_credits_qcr: Some(4_000),
            max_sites: Some(1),
            included_seats: Some(2),
            crawler_events_monthly: Some(50_000),
            white_label: false,
            auto_pr_enabled: false,
            byok_enabled: false,
            byo_multiplier: None,
        },
        Plan::Pro => PlanLimits {
            monthly_credits_qcr: Some(16_800),
            max_sites: Some(5),
            included_seats: Some(5),
            crawler_events_monthly: Some(500_000),
            white_label: false,
            auto_pr_enabled: true,
            byok_enabled: false,
            byo_multiplier: None,
        },
        Plan::Agency => PlanLimits {
            monthly_credits_qcr: Some(50_000),
            max_sites: Some(15),
            included_seats: Some(15),
            crawler_events_monthly: Some(2_000_000),
            white_label: true,
            auto_pr_enabled: true,
            byok_enabled: true,
            byo_multiplier: Some(4),
        },
        Plan::Enterprise => PlanLimits {
            monthly_credits_qcr: None,
            max_sites: None,
            included_seats: None,
            crawler_events_monthly: None,
            white_label: true,
            auto_pr_enabled: true,
            byok_enabled: true,
            byo_multiplier: Some(4),
        },
    }
}

// ---------------------------------------------------------------------------
// Story 60.1 — PlanError / PlanCostError
// ---------------------------------------------------------------------------

/// Errors returned by plan-aware credit-cost helpers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PlanError {
    /// The requested engine tier requires BYOK entitlement, which this plan
    /// does not include (Free, Starter, and Pro are managed-credit only).
    #[error("BYOK engine runs are not permitted on this plan")]
    ByokNotAllowed,
}

/// Errors returned by [`Plan::cost_qcr_for`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanCostError {
    /// The requested engine tier requires BYOK entitlement, which this plan
    /// does not include (Free, Starter, and Pro are managed-credit only).
    ByokNotAllowed,
}

// ---------------------------------------------------------------------------
// Story 60.1 — EngineCreditTier
// ---------------------------------------------------------------------------

/// Per-engine-call credit cost tier expressed in QCR units.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineCreditTier {
    NonLlm,
    ByoKey,
    Tier1Standard,
    Tier2FastSearch,
    Tier3PremiumSearch,
    ClaimFactCheckAddon,
    // Story 60.4 — new tiers for 2027 price protection and premium search
    /// Gemini 3.8 Flash direct: 3 cr / 12 qcr.
    ///
    /// At the 1 Jan 2027 doubled price, Finance's 28 Dec 2026 audit records
    /// 65.7% GM at 1 cr on the `agency_6800` pack ($0.028368 net revenue per
    /// credit), so worst-case COGS is about $0.00973 per run. Finance's cost
    /// ceiling is $0.0045 per credit: 2 cr allows $0.0090, below $0.00973,
    /// while 3 cr allows $0.0135. 3 cr gives 88.6% GM on `agency_6800` and at
    /// least 80% on every paid plan and pack.
    GeminiFlashDirect,
    /// Gemini Flash + grounding: 8 cr / 32 qcr.
    GeminiFlashGrounding,
    /// Claude Sonnet 5.6 + web_search: 9 cr / 36 qcr.
    SonnetWebSearch,
    /// GPT-4o + web_search: 10 cr / 40 qcr.
    Gpt4oWebSearch,
    /// Frontier managed (GPT-6.3 Astra, Claude Fable): 28 cr / 112 qcr.
    FrontierManaged,
}

pub use anseo_core::request_enables_web_search_or_grounding;

impl EngineCreditTier {
    /// Nominal cost in QCR units for one engine invocation at this tier.
    ///
    /// This is the weight table only and does not enforce plan entitlements.
    /// Every caller that prices or executes an organization's run must use
    /// [`Plan::cost_qcr_for`] instead, passing the organization's current
    /// server-side plan.
    pub fn cost_qcr(self) -> i32 {
        match self {
            EngineCreditTier::NonLlm => 0,
            EngineCreditTier::ByoKey => 1,
            EngineCreditTier::Tier1Standard => 4,
            EngineCreditTier::Tier2FastSearch => 8,
            EngineCreditTier::Tier3PremiumSearch => 16,
            EngineCreditTier::ClaimFactCheckAddon => 4,
            EngineCreditTier::GeminiFlashDirect => 12,
            EngineCreditTier::GeminiFlashGrounding => 32,
            EngineCreditTier::SonnetWebSearch => 36,
            EngineCreditTier::Gpt4oWebSearch => 40,
            EngineCreditTier::FrontierManaged => 112,
        }
    }

    /// Total cost including an optional claim fact-check add-on.  Returns
    /// `None` on overflow (rejected before any credit debit).
    pub fn checked_cost_qcr(self, with_fact_check: bool) -> Option<i32> {
        let base = self.cost_qcr();
        if with_fact_check {
            base.checked_add(Self::ClaimFactCheckAddon.cost_qcr())
        } else {
            Some(base)
        }
    }

    /// Plan-aware cost in QCR units. Returns [`PlanError::ByokNotAllowed`] if
    /// `self` is [`EngineCreditTier::ByoKey`] and `plan` does not permit BYOK.
    /// All other tiers succeed for every plan.
    ///
    /// Delegates to [`Plan::cost_qcr_for`] as the single source of truth.
    pub fn cost_qcr_for_plan(self, plan: Plan) -> Result<i64, PlanError> {
        plan.cost_qcr_for(self)
            .map(i64::from)
            .map_err(|_| PlanError::ByokNotAllowed)
    }

    /// Plan-aware cost with optional fact-check add-on. Returns
    /// [`PlanError::ByokNotAllowed`] for disallowed BYOK runs. Returns `None`
    /// on integer overflow (rejected before any credit debit).
    ///
    /// Delegates to [`Plan::cost_qcr_for`] as the single source of truth.
    pub fn checked_cost_qcr_for_plan(
        self,
        plan: Plan,
        with_fact_check: bool,
    ) -> Result<Option<i64>, PlanError> {
        let base = plan
            .cost_qcr_for(self)
            .map(i64::from)
            .map_err(|_| PlanError::ByokNotAllowed)?;
        if with_fact_check {
            Ok(base.checked_add(i64::from(Self::ClaimFactCheckAddon.cost_qcr())))
        } else {
            Ok(Some(base))
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            EngineCreditTier::NonLlm => "non_llm",
            EngineCreditTier::ByoKey => "byo_key",
            EngineCreditTier::Tier1Standard => "tier1_standard",
            EngineCreditTier::Tier2FastSearch => "tier2_fast_search",
            EngineCreditTier::Tier3PremiumSearch => "tier3_premium_search",
            EngineCreditTier::ClaimFactCheckAddon => "claim_fact_check_addon",
            EngineCreditTier::GeminiFlashDirect => "gemini_flash_direct",
            EngineCreditTier::GeminiFlashGrounding => "gemini_flash_grounding",
            EngineCreditTier::SonnetWebSearch => "sonnet_web_search",
            EngineCreditTier::Gpt4oWebSearch => "gpt4o_web_search",
            EngineCreditTier::FrontierManaged => "frontier_managed",
        }
    }

    /// Classify a managed (non-BYO) provider + model into the correct billing tier.
    ///
    /// A convenience wrapper that calls [`classify_managed_with_search`] with
    /// `search_enabled = false`. Use `classify_managed_with_search` directly when
    /// the caller has access to request parameters and can determine whether web
    /// search or grounding is enabled.
    ///
    /// Every chargeable run is an EXACT `(provider, model)` pair: a direct
    /// provider with its native model id, or `openrouter` with an approved
    /// `vendor/model`.
    ///
    /// Rules (in priority order):
    /// 1. Non-LLM providers (`crawl`, `ingest`, `audit`) → `Charge(NonLlm)`
    /// 2. Unknown provider (including `plugin:*`) or unknown OpenRouter vendor
    ///    → `RejectUnsupported`
    /// 3. Frontier models (GPT-6.3 Astra, Claude Fable) → `RejectFrontierRequiresByok`
    ///    unless `allow_frontier == true`, then `Charge(FrontierManaged)` at
    ///    28 cr / 112 qcr for exact frontier pairs only.
    /// 4. Model not listed for that vendor → `RejectUnsupported`
    /// 5. Tier for the model. With search, only margin-verified models charge;
    ///    the rest are `RejectUnsupported` (fail-closed per AC3).
    pub fn classify_managed(
        provider: &str,
        model: &str,
        allow_frontier: bool,
    ) -> ManagedRunClassification {
        Self::classify_managed_with_search(provider, model, false, allow_frontier)
    }

    /// Like [`classify_managed`] but also accepts `search_enabled` derived from
    /// `request_parameters`. When `search_enabled == true`, only models with a
    /// margin-verified search tier are charged; every other model is rejected.
    ///
    /// `classify_managed` is a convenience wrapper that calls this with
    /// `search_enabled = false`.
    pub fn classify_managed_with_search(
        provider: &str,
        model: &str,
        search_enabled: bool,
        allow_frontier: bool,
    ) -> ManagedRunClassification {
        use EngineCreditTier::*;
        use ManagedRunClassification::*;

        let p = provider.trim().to_ascii_lowercase();
        let m = model.trim().to_ascii_lowercase();

        // Rule 1 — non-LLM operations (crawl, ingest, audit)
        if matches!(p.as_str(), "crawl" | "ingest" | "audit") {
            return Charge(NonLlm);
        }

        let unsupported = || {
            RejectUnsupported(format!(
                "model `{model}` is not supported for managed runs on provider `{provider}` \
                 with these parameters; specify an explicit supported model"
            ))
        };

        // Rule 2 — resolve whose model this is. Only OpenRouter takes a
        // `vendor/` prefix.
        let (vendor, key) = match p.as_str() {
            "openai" | "anthropic" | "gemini" | "mistral" | "deepseek" | "perplexity" | "grok" => {
                (p.as_str(), m.as_str())
            }
            "openrouter" => match m.split_once('/') {
                Some(("google", key)) => ("gemini", key),
                Some(("mistralai", key)) => ("mistral", key),
                Some(("x-ai", key)) => ("grok", key),
                Some((vendor @ ("openai" | "anthropic" | "deepseek" | "perplexity"), key)) => {
                    (vendor, key)
                }
                _ => return unsupported(),
            },
            _ => return unsupported(),
        };

        // Rule 3 — frontier models: BYOK-only by default. The prefix test can
        // only reject; charging requires an exact pair.
        if ["gpt-6.3-astra", "gpt-6-3-astra", "claude-fable"]
            .iter()
            .any(|prefix| key.starts_with(prefix))
        {
            if !allow_frontier {
                return RejectFrontierRequiresByok;
            }
            let base = key
                .strip_suffix(":online")
                .or_else(|| key.strip_suffix("-web_search"))
                .unwrap_or(key);
            return match (vendor, base) {
                ("openai", "gpt-6.3-astra" | "gpt-6-3-astra")
                | ("anthropic", "claude-fable" | "claude-fable-5.2" | "claude-fable-5-2") => {
                    Charge(FrontierManaged)
                }
                _ => unsupported(),
            };
        }

        // Rule 4 — the model must be one this vendor sells.
        let listed = match vendor {
            "openai" => matches!(
                key,
                "gpt-6-luna"
                    | "gpt-4o"
                    | "gpt-4o-2024-08-06"
                    | "gpt-4o-web_search"
                    | "gpt-4o-search-preview"
                    | "gpt-4o-search-preview-2025-03-11"
            ),
            "anthropic" => matches!(
                key,
                "claude-haiku-5-5"
                    | "claude-haiku-5.5"
                    | "claude-5-5-haiku"
                    | "claude-haiku-4-5"
                    | "claude-haiku-4.5"
                    | "claude-3-5-sonnet"
                    | "claude-3-5-sonnet-20241022"
                    | "claude-sonnet-5-6"
                    | "claude-sonnet-5.6"
                    | "claude-5-6-sonnet"
                    | "claude-sonnet-5-6-web_search"
            ),
            "gemini" => matches!(
                key,
                "gemini-3.1-flash-lite"
                    | "gemini-3.1-flash-lite-grounding"
                    | "gemini-3.8-flash"
                    | "gemini-3.8-flash-grounding"
                    | "gemini-1.5-pro"
                    | "gemini-1.5-pro-002"
            ),
            "mistral" => matches!(key, "mistral-large" | "mistral-large-2411"),
            "deepseek" => matches!(
                key,
                "deepseek-v4.1-flash" | "deepseek-r1" | "deepseek-search"
            ),
            "perplexity" => matches!(
                key,
                "sonar"
                    | "sonar-large-online-128k"
                    | "sonar-small-online-128k"
                    | "sonar-large-chat-128k"
                    | "sonar-small-chat-128k"
                    | "llama-3.1-sonar-large-128k-online"
                    | "llama-3.1-sonar-small-128k-online"
                    | "sonar-pro"
                    | "sonar-reasoning"
                    | "sonar-reasoning-pro"
            ),
            "grok" => matches!(key, "grok-2-1212" | "grok-2-vision-1212" | "grok-beta"),
            _ => false,
        };
        if !listed {
            return unsupported();
        }

        // Rule 5 — tier. With search enabled, a model is charged only if its
        // search cost has been checked against the margin floor.
        let without_search = |tier| (!search_enabled).then_some(tier);
        let tier = match key {
            // Tier 1 (1 cr / 4 qcr)
            "gpt-6-luna"
            | "claude-haiku-5-5"
            | "claude-haiku-5.5"
            | "claude-5-5-haiku"
            | "deepseek-v4.1-flash"
            | "mistral-large"
            | "mistral-large-2411" => without_search(Tier1Standard),
            "gemini-3.1-flash-lite" => Some(if search_enabled {
                GeminiFlashGrounding
            } else {
                Tier1Standard
            }),
            // Gemini 3.8 Flash direct: 3 cr / 12 qcr (2027 price protection).
            "gemini-3.8-flash" => Some(if search_enabled {
                GeminiFlashGrounding
            } else {
                GeminiFlashDirect
            }),
            // Grounding (8 cr / 32 qcr)
            "gemini-3.1-flash-lite-grounding" | "gemini-3.8-flash-grounding" => {
                Some(GeminiFlashGrounding)
            }
            // Perplexity Sonar searches natively, with or without the switch.
            "sonar"
            | "sonar-large-online-128k"
            | "sonar-small-online-128k"
            | "sonar-large-chat-128k"
            | "sonar-small-chat-128k"
            | "llama-3.1-sonar-large-128k-online"
            | "llama-3.1-sonar-small-128k-online" => Some(Tier2FastSearch),
            "sonar-pro" | "sonar-reasoning" | "sonar-reasoning-pro" => Some(Tier3PremiumSearch),
            // DeepSeek research
            "deepseek-r1" | "deepseek-search" => without_search(Tier2FastSearch),
            // GPT-4o web search (10 cr / 40 qcr). search-preview always searches.
            "gpt-4o-web_search" | "gpt-4o-search-preview" | "gpt-4o-search-preview-2025-03-11" => {
                Some(Gpt4oWebSearch)
            }
            "gpt-4o" | "gpt-4o-2024-08-06" => Some(if search_enabled {
                Gpt4oWebSearch
            } else {
                Tier3PremiumSearch
            }),
            // Claude Sonnet 5.6 (+ web search: 9 cr / 36 qcr)
            "claude-sonnet-5-6-web_search" => Some(SonnetWebSearch),
            "claude-sonnet-5-6" | "claude-sonnet-5.6" | "claude-5-6-sonnet" => {
                Some(if search_enabled {
                    SonnetWebSearch
                } else {
                    Tier3PremiumSearch
                })
            }
            // Explicit legacy models (never Tier 1) and Grok, which mirrors
            // `anseo_providers::grok::SUPPORTED_MODELS`.
            "claude-3-5-sonnet"
            | "claude-3-5-sonnet-20241022"
            | "claude-haiku-4-5"
            | "claude-haiku-4.5"
            | "gemini-1.5-pro"
            | "gemini-1.5-pro-002"
            | "grok-2-1212"
            | "grok-2-vision-1212"
            | "grok-beta" => without_search(Tier3PremiumSearch),
            _ => None,
        };
        // Unknown or unverified: fail-closed per AC3.
        tier.map_or_else(unsupported, Charge)
    }
}

// ---------------------------------------------------------------------------
// Story 60.4 — ManagedRunClassification
// ---------------------------------------------------------------------------

/// Result of classifying a managed (non-BYO) model run.
///
/// Returned by [`EngineCreditTier::classify_managed`] instead of a bare tier
/// so that rejections short-circuit before any credit debit or provider call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManagedRunClassification {
    /// Charge the given tier; proceed with pre-flight debit.
    Charge(EngineCreditTier),
    /// Frontier model (GPT-6.3 Astra, Claude Fable) requested in managed mode
    /// without `ANSEO_ALLOW_MANAGED_FRONTIER_MODELS=true`.
    /// Zero debits; zero provider calls; return `frontier_model_requires_byok` error.
    RejectFrontierRequiresByok,
    /// Model is not supported for managed runs (e.g. `openrouter/auto`, empty string).
    /// The inner string is a user-facing error message.
    RejectUnsupported(String),
}

// ---------------------------------------------------------------------------
// Story 60.1 — CreditPackSku
// ---------------------------------------------------------------------------

/// User-purchasable credit top-up SKUs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CreditPackSku {
    #[serde(rename = "boost_750")]
    Boost750,
    #[serde(rename = "growth_2400")]
    Growth2400,
    #[serde(rename = "agency_6800")]
    Agency6800,
}

impl CreditPackSku {
    /// QCR units granted by this pack.
    pub fn credits_qcr(self) -> i32 {
        match self {
            CreditPackSku::Boost750 => 3_000,
            CreditPackSku::Growth2400 => 9_600,
            CreditPackSku::Agency6800 => 27_200,
        }
    }

    /// Retail price in US cents.
    pub fn price_cents(self) -> u32 {
        match self {
            CreditPackSku::Boost750 => 2500,
            CreditPackSku::Growth2400 => 7500,
            CreditPackSku::Agency6800 => 20_000,
        }
    }

    /// Canonical SKU string used in the database and Stripe metadata.
    pub fn as_str(self) -> &'static str {
        match self {
            CreditPackSku::Boost750 => "boost_750",
            CreditPackSku::Growth2400 => "growth_2400",
            CreditPackSku::Agency6800 => "agency_6800",
        }
    }
}

impl FromStr for CreditPackSku {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "boost_750" => Ok(CreditPackSku::Boost750),
            "growth_2400" => Ok(CreditPackSku::Growth2400),
            "agency_6800" => Ok(CreditPackSku::Agency6800),
            _ => Err(()),
        }
    }
}

// ---------------------------------------------------------------------------
// Stripe types and subscription sync
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubscriptionStatus {
    Active,
    Trialing,
    PastDue,
    Canceled,
    Unpaid,
    Incomplete,
    IncompleteExpired,
    Paused,
    Unknown(String),
}

impl SubscriptionStatus {
    fn from_stripe(status: &str) -> Self {
        match status {
            "active" => Self::Active,
            "trialing" => Self::Trialing,
            "past_due" => Self::PastDue,
            "canceled" => Self::Canceled,
            "unpaid" => Self::Unpaid,
            "incomplete" => Self::Incomplete,
            "incomplete_expired" => Self::IncompleteExpired,
            "paused" => Self::Paused,
            other => Self::Unknown(other.to_string()),
        }
    }

    pub fn is_live(&self) -> bool {
        matches!(self, Self::Active | Self::Trialing | Self::PastDue)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrgEntitlement {
    pub plan: Plan,
    pub seat_count: u32,
    pub status: SubscriptionStatus,
}

pub struct StripeClient {
    secret_key: String,
    http: reqwest::Client,
    _stripe: stripe::Client,
}

impl StripeClient {
    pub fn new(secret_key: &str) -> Self {
        Self {
            secret_key: secret_key.to_string(),
            http: reqwest::Client::new(),
            _stripe: stripe::Client::new(secret_key),
        }
    }

    pub async fn sync_subscription(&self, customer_id: &str) -> Result<OrgEntitlement, Error> {
        let response = self
            .http
            .get("https://api.stripe.com/v1/subscriptions")
            .bearer_auth(&self.secret_key)
            .query(&[
                ("customer", customer_id),
                ("status", "all"),
                ("limit", "1"),
                ("expand[]", "data.items.data.price"),
            ])
            .send()
            .await?
            .error_for_status()?
            .json::<SubscriptionList>()
            .await?;

        let Some(subscription) = response.data.into_iter().next() else {
            return Ok(OrgEntitlement {
                plan: Plan::Free,
                seat_count: 0,
                status: SubscriptionStatus::Canceled,
            });
        };

        Ok(subscription_to_entitlement(&subscription, false))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebhookSubscriptionKind {
    Updated,
    Deleted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebhookSubscriptionUpdate {
    pub kind: WebhookSubscriptionKind,
    pub subscription_id: String,
    pub customer_id: Option<String>,
    pub entitlement: OrgEntitlement,
}

pub fn parse_subscription_webhook(
    payload: &str,
    signature: &str,
    secret: &str,
) -> Result<Option<WebhookSubscriptionUpdate>, Error> {
    let _event = stripe_webhook::Webhook::construct_event(payload, signature, secret)?;
    let value: serde_json::Value = serde_json::from_str(payload)?;
    let event_type = value
        .get("type")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();

    if !matches!(
        event_type,
        "customer.subscription.updated" | "customer.subscription.deleted"
    ) {
        return Ok(None);
    }

    let Some(object) = value.get("data").and_then(|d| d.get("object")) else {
        return Ok(None);
    };
    let subscription: Subscription = serde_json::from_value(object.clone())?;
    let deleted = event_type == "customer.subscription.deleted";
    let entitlement = subscription_to_entitlement(&subscription, deleted);

    Ok(Some(WebhookSubscriptionUpdate {
        kind: if deleted {
            WebhookSubscriptionKind::Deleted
        } else {
            WebhookSubscriptionKind::Updated
        },
        customer_id: subscription.customer_id(),
        subscription_id: subscription.id,
        entitlement,
    }))
}

fn subscription_to_entitlement(subscription: &Subscription, deleted: bool) -> OrgEntitlement {
    if deleted {
        return OrgEntitlement {
            plan: Plan::Free,
            seat_count: 0,
            status: SubscriptionStatus::Canceled,
        };
    }

    let status = SubscriptionStatus::from_stripe(&subscription.status);
    let plan = infer_plan(subscription, &status);
    let seat_count = infer_seat_count(subscription, plan);

    OrgEntitlement {
        plan,
        seat_count,
        status,
    }
}

fn infer_plan(subscription: &Subscription, status: &SubscriptionStatus) -> Plan {
    if !status.is_live() {
        return Plan::Free;
    }

    // 1. Subscription metadata.
    if let Some(plan) = metadata_plan(&subscription.metadata) {
        return plan;
    }

    // 2. Item metadata across all items.
    for item in &subscription.items.data {
        if let Some(plan) = metadata_plan(&item.metadata) {
            return plan;
        }
    }

    // 3. Price metadata across all items.
    for item in &subscription.items.data {
        if let Some(price) = &item.price {
            if let Some(plan) = metadata_plan(&price.metadata) {
                return plan;
            }
        }
    }

    // 4. Price lookup key across all items.
    for item in &subscription.items.data {
        if let Some(price) = &item.price {
            if let Some(key) = price.lookup_key.as_deref() {
                if let Some(plan) = hint_to_plan(key) {
                    return plan;
                }
            }
        }
    }

    // 5. Price nickname across all items.  Reached even when a lookup_key was
    //    present but unrecognised, satisfying "still inspect nickname".
    for item in &subscription.items.data {
        if let Some(price) = &item.price {
            if let Some(nick) = price.nickname.as_deref() {
                if let Some(plan) = hint_to_plan(nick) {
                    return plan;
                }
            }
        }
    }

    Plan::Pro
}

fn infer_seat_count(subscription: &Subscription, plan: Plan) -> u32 {
    if plan == Plan::Free {
        return 0;
    }

    subscription
        .metadata
        .as_ref()
        .and_then(|m| parse_u32(m.get("seat_count")).or_else(|| parse_u32(m.get("seats"))))
        .or_else(|| {
            subscription
                .items
                .data
                .iter()
                .filter_map(|item| item.quantity)
                .find(|qty| *qty > 0)
                .and_then(|qty| u32::try_from(qty).ok())
        })
        .unwrap_or(1)
}

fn metadata_plan(metadata: &Option<HashMap<String, String>>) -> Option<Plan> {
    metadata
        .as_ref()
        .and_then(|m| m.get("anseo_plan").or_else(|| m.get("plan")))
        .and_then(|plan| Plan::from_str(plan).ok())
}

fn parse_u32(value: Option<&String>) -> Option<u32> {
    value.and_then(|v| v.parse::<u32>().ok())
}

/// Tokenise `hint` by non-alphanumeric boundaries and return the unique Plan
/// whose name appears as a whole token. Returns `None` if zero or more than
/// one plan token is found (ambiguous).
fn hint_to_plan(hint: &str) -> Option<Plan> {
    let lower = hint.to_ascii_lowercase();
    let tokens: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t: &&str| !t.is_empty())
        .collect();
    let matched: Vec<Plan> = [
        ("enterprise", Plan::Enterprise),
        ("agency", Plan::Agency),
        ("pro", Plan::Pro),
        ("starter", Plan::Starter),
        ("free", Plan::Free),
    ]
    .iter()
    .filter_map(|&(token, plan)| {
        if tokens.contains(&token) {
            Some(plan)
        } else {
            None
        }
    })
    .collect();
    if matched.len() == 1 {
        Some(matched[0])
    } else {
        None
    }
}

#[derive(Debug, Deserialize)]
struct SubscriptionList {
    data: Vec<Subscription>,
}

#[derive(Debug, Deserialize)]
struct Subscription {
    id: String,
    status: String,
    customer: Option<StripeRef>,
    #[serde(default)]
    metadata: Option<HashMap<String, String>>,
    #[serde(default)]
    items: SubscriptionItems,
}

impl Subscription {
    fn customer_id(&self) -> Option<String> {
        match &self.customer {
            Some(StripeRef::Id(id)) => Some(id.clone()),
            Some(StripeRef::Object { id }) => Some(id.clone()),
            None => None,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
struct SubscriptionItems {
    #[serde(default)]
    data: Vec<SubscriptionItem>,
}

#[derive(Debug, Deserialize)]
struct SubscriptionItem {
    #[serde(default)]
    quantity: Option<i64>,
    #[serde(default)]
    metadata: Option<HashMap<String, String>>,
    #[serde(default)]
    price: Option<Price>,
}

#[derive(Debug, Deserialize)]
struct Price {
    #[serde(default)]
    lookup_key: Option<String>,
    #[serde(default)]
    nickname: Option<String>,
    #[serde(default)]
    metadata: Option<HashMap<String, String>>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum StripeRef {
    Id(String),
    Object { id: String },
}

// ---------------------------------------------------------------------------
// Story 24.2 / 25.1 — plan inclusions + overage helpers
// ---------------------------------------------------------------------------

/// Seats, brands, and capabilities included in each plan at no extra cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanInclusions {
    pub included_seats: u32,
    pub included_brands: u32,
    /// Whether the plan grants access to org branding (story 25.1).
    pub branding_enabled: bool,
}

/// Returns the plan inclusions for a given plan tier.
pub fn plan_inclusions(plan: Plan) -> PlanInclusions {
    match plan {
        Plan::Free => PlanInclusions {
            included_seats: 1,
            included_brands: 1,
            branding_enabled: false,
        },
        Plan::Starter => PlanInclusions {
            included_seats: 2,
            included_brands: 1,
            branding_enabled: false,
        },
        Plan::Pro => PlanInclusions {
            included_seats: 5,
            included_brands: 3,
            branding_enabled: true,
        },
        Plan::Agency => PlanInclusions {
            included_seats: 15,
            included_brands: 15,
            branding_enabled: true,
        },
        Plan::Enterprise => PlanInclusions {
            included_seats: 25,
            included_brands: u32::MAX,
            branding_enabled: true,
        },
    }
}

/// Units of overage for a billing cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Overage {
    pub seat_overage: u32,
    pub brand_overage: u32,
}

/// Compute overage given a plan and current active counts.
pub fn compute_overage(plan: Plan, active_seats: u32, active_brands: u32) -> Overage {
    if plan == Plan::Free {
        return Overage {
            seat_overage: 0,
            brand_overage: 0,
        };
    }
    let inclusions = plan_inclusions(plan);
    Overage {
        seat_overage: active_seats.saturating_sub(inclusions.included_seats),
        brand_overage: active_brands.saturating_sub(if inclusions.included_brands == u32::MAX {
            active_brands
        } else {
            inclusions.included_brands
        }),
    }
}

// ---------------------------------------------------------------------------
// Story 24.3 — per-org daily run cap
// ---------------------------------------------------------------------------

/// Per-org daily run cap derived from plan. `None` = unlimited.
/// Free: 10/day, Starter: 500/day, Pro: 500/day, Agency: 2000/day, Enterprise: unlimited.
pub fn plan_daily_run_cap(plan: Plan) -> Option<u32> {
    match plan {
        Plan::Free => Some(10),
        Plan::Starter => Some(500),
        Plan::Pro => Some(500),
        Plan::Agency => Some(2_000),
        Plan::Enterprise => None,
    }
}

// ---------------------------------------------------------------------------
// Story 24.4 — dunning state machine (D-P4-4)
// ---------------------------------------------------------------------------

/// Dunning lifecycle state for an org's subscription.
///
/// Transitions (driven by nightly worker):
///   Active → Grace (payment_failed webhook or past_due > threshold)
///   Grace  → Suspended (7 days after grace_started_at)
///   Suspended → PendingDelete (30 days after grace_started_at)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DunningState {
    Active,
    Grace,
    Suspended,
    PendingDelete,
}

impl DunningState {
    pub fn as_str(self) -> &'static str {
        match self {
            DunningState::Active => "active",
            DunningState::Grace => "grace",
            DunningState::Suspended => "suspended",
            DunningState::PendingDelete => "pending_delete",
        }
    }

    /// Whether the org is in full-access state.
    pub fn is_active(&self) -> bool {
        matches!(self, DunningState::Active)
    }

    /// Whether the org is in grace period (read-only, schedules still run).
    pub fn is_grace(&self) -> bool {
        matches!(self, DunningState::Grace)
    }

    /// Whether the org is suspended (schedules paused, data retained).
    pub fn is_suspended(&self) -> bool {
        matches!(self, DunningState::Suspended | DunningState::PendingDelete)
    }
}

impl std::fmt::Display for DunningState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for DunningState {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "active" => Ok(DunningState::Active),
            "grace" => Ok(DunningState::Grace),
            "suspended" => Ok(DunningState::Suspended),
            "pending_delete" => Ok(DunningState::PendingDelete),
            _ => Err(()),
        }
    }
}

/// Days from grace_started_at before org is suspended.
pub const DUNNING_GRACE_DAYS: i64 = 7;
/// Days from grace_started_at before org is queued for deletion.
pub const DUNNING_DELETE_DAYS: i64 = 30;

/// Compute the next dunning state given grace_started_at and now.
/// Returns `None` if no transition is needed.
pub fn advance_dunning(
    current: DunningState,
    grace_started_at: Option<chrono::DateTime<chrono::Utc>>,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<DunningState> {
    let grace_start = grace_started_at?;
    let days_elapsed = (now - grace_start).num_days();
    match current {
        DunningState::Grace if days_elapsed >= DUNNING_DELETE_DAYS => {
            Some(DunningState::PendingDelete)
        }
        DunningState::Grace if days_elapsed >= DUNNING_GRACE_DAYS => Some(DunningState::Suspended),
        DunningState::Suspended if days_elapsed >= DUNNING_DELETE_DAYS => {
            Some(DunningState::PendingDelete)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_controls_plan_and_seats() {
        let subscription = Subscription {
            id: "sub_123".into(),
            status: "active".into(),
            customer: Some(StripeRef::Id("cus_123".into())),
            metadata: Some(HashMap::from([
                ("anseo_plan".into(), "enterprise".into()),
                ("seat_count".into(), "42".into()),
            ])),
            items: SubscriptionItems::default(),
        };

        let entitlement = subscription_to_entitlement(&subscription, false);
        assert_eq!(entitlement.plan, Plan::Enterprise);
        assert_eq!(entitlement.seat_count, 42);
        assert_eq!(subscription.customer_id().as_deref(), Some("cus_123"));
    }

    #[test]
    fn deleted_subscription_maps_to_free() {
        let subscription = Subscription {
            id: "sub_123".into(),
            status: "active".into(),
            customer: None,
            metadata: None,
            items: SubscriptionItems::default(),
        };

        let entitlement = subscription_to_entitlement(&subscription, true);
        assert_eq!(entitlement.plan, Plan::Free);
        assert_eq!(entitlement.seat_count, 0);
        assert_eq!(entitlement.status, SubscriptionStatus::Canceled);
    }

    #[test]
    fn dunning_no_transition_without_grace_start() {
        let now = chrono::Utc::now();
        assert_eq!(advance_dunning(DunningState::Grace, None, now), None);
    }

    #[test]
    fn dunning_grace_transitions_to_suspended_at_7_days() {
        let grace_start = chrono::Utc::now() - chrono::Duration::days(7);
        let result = advance_dunning(DunningState::Grace, Some(grace_start), chrono::Utc::now());
        assert_eq!(result, Some(DunningState::Suspended));
    }

    #[test]
    fn dunning_grace_transitions_to_pending_delete_at_30_days() {
        let grace_start = chrono::Utc::now() - chrono::Duration::days(30);
        let result = advance_dunning(DunningState::Grace, Some(grace_start), chrono::Utc::now());
        assert_eq!(result, Some(DunningState::PendingDelete));
    }

    #[test]
    fn dunning_suspended_transitions_to_pending_delete_at_30_days() {
        let grace_start = chrono::Utc::now() - chrono::Duration::days(31);
        let result = advance_dunning(
            DunningState::Suspended,
            Some(grace_start),
            chrono::Utc::now(),
        );
        assert_eq!(result, Some(DunningState::PendingDelete));
    }

    #[test]
    fn dunning_active_does_not_transition() {
        let grace_start = chrono::Utc::now() - chrono::Duration::days(100);
        let result = advance_dunning(DunningState::Active, Some(grace_start), chrono::Utc::now());
        assert_eq!(result, None);
    }

    #[test]
    fn dunning_state_round_trip() {
        for state in [
            DunningState::Active,
            DunningState::Grace,
            DunningState::Suspended,
            DunningState::PendingDelete,
        ] {
            assert_eq!(state.as_str().parse::<DunningState>(), Ok(state));
        }
    }

    // -----------------------------------------------------------------------
    // Story 60.1 — new tests
    // -----------------------------------------------------------------------

    #[test]
    fn plan_serializes_to_snake_case() {
        assert_eq!(serde_json::to_string(&Plan::Free).unwrap(), r#""free""#);
        assert_eq!(
            serde_json::to_string(&Plan::Starter).unwrap(),
            r#""starter""#
        );
        assert_eq!(serde_json::to_string(&Plan::Pro).unwrap(), r#""pro""#);
        assert_eq!(serde_json::to_string(&Plan::Agency).unwrap(), r#""agency""#);
        assert_eq!(
            serde_json::to_string(&Plan::Enterprise).unwrap(),
            r#""enterprise""#
        );
    }

    #[test]
    fn plan_round_trips_through_from_str() {
        for plan in [
            Plan::Free,
            Plan::Starter,
            Plan::Pro,
            Plan::Agency,
            Plan::Enterprise,
        ] {
            assert_eq!(
                plan.as_str().parse::<Plan>(),
                Ok(plan),
                "round-trip for {}",
                plan.as_str()
            );
        }
    }

    #[test]
    fn plan_limits_values() {
        let free = plan_limits(Plan::Free);
        assert_eq!(free.monthly_credits_qcr, Some(0));
        assert_eq!(free.max_sites, Some(1));
        assert!(!free.white_label);
        assert!(!free.auto_pr_enabled);
        assert!(!free.byok_enabled);
        assert_eq!(free.byo_multiplier, None);

        let starter = plan_limits(Plan::Starter);
        assert_eq!(starter.monthly_credits_qcr, Some(4_000));
        assert_eq!(starter.max_sites, Some(1));
        assert_eq!(starter.included_seats, Some(2));
        assert_eq!(starter.crawler_events_monthly, Some(50_000));
        assert!(!starter.white_label);
        assert!(!starter.auto_pr_enabled);
        assert!(!starter.byok_enabled);
        assert_eq!(starter.byo_multiplier, None);

        let pro = plan_limits(Plan::Pro);
        assert_eq!(pro.monthly_credits_qcr, Some(16_800));
        assert_eq!(pro.max_sites, Some(5));
        assert_eq!(pro.included_seats, Some(5));
        assert!(!pro.white_label);
        assert!(pro.auto_pr_enabled);
        assert!(!pro.byok_enabled);
        assert_eq!(pro.byo_multiplier, None);

        let agency = plan_limits(Plan::Agency);
        assert_eq!(agency.monthly_credits_qcr, Some(50_000));
        assert_eq!(agency.max_sites, Some(15));
        assert_eq!(agency.included_seats, Some(15));
        assert_eq!(agency.crawler_events_monthly, Some(2_000_000));
        assert!(agency.white_label);
        assert!(agency.auto_pr_enabled);
        assert!(agency.byok_enabled);
        assert_eq!(agency.byo_multiplier, Some(4));

        let enterprise = plan_limits(Plan::Enterprise);
        assert_eq!(enterprise.monthly_credits_qcr, None);
        assert_eq!(enterprise.max_sites, None);
        assert!(enterprise.white_label);
        assert!(enterprise.auto_pr_enabled);
        assert!(enterprise.byok_enabled);
        assert_eq!(enterprise.byo_multiplier, Some(4));
    }

    #[test]
    fn plan_monthly_price_cents() {
        assert_eq!(Plan::Free.monthly_price_cents(), Some(0));
        assert_eq!(Plan::Starter.monthly_price_cents(), Some(4900));
        assert_eq!(Plan::Pro.monthly_price_cents(), Some(14900));
        assert_eq!(Plan::Agency.monthly_price_cents(), Some(39900));
        assert_eq!(Plan::Enterprise.monthly_price_cents(), None);
    }

    #[test]
    fn free_trial_credits_qcr_constant() {
        assert_eq!(FREE_TRIAL_CREDITS_QCR, 200);
        assert_eq!(QCR_PER_CREDIT, 4);
        assert_eq!(TOPUP_ROLLOVER_DAYS, 90);
    }

    #[test]
    fn engine_credit_tier_costs() {
        assert_eq!(EngineCreditTier::NonLlm.cost_qcr(), 0);
        assert_eq!(EngineCreditTier::ByoKey.cost_qcr(), 1);
        assert_eq!(EngineCreditTier::Tier1Standard.cost_qcr(), 4);
        assert_eq!(EngineCreditTier::Tier2FastSearch.cost_qcr(), 8);
        assert_eq!(EngineCreditTier::Tier3PremiumSearch.cost_qcr(), 16);
        assert_eq!(EngineCreditTier::ClaimFactCheckAddon.cost_qcr(), 4);
        // Story 60.4 new tiers
        assert_eq!(EngineCreditTier::GeminiFlashDirect.cost_qcr(), 12);
        assert_eq!(EngineCreditTier::GeminiFlashGrounding.cost_qcr(), 32);
        assert_eq!(EngineCreditTier::SonnetWebSearch.cost_qcr(), 36);
        assert_eq!(EngineCreditTier::Gpt4oWebSearch.cost_qcr(), 40);
        assert_eq!(EngineCreditTier::FrontierManaged.cost_qcr(), 112);
    }

    #[test]
    fn four_byo_key_runs_equal_four_qcr() {
        let cost = 4 * EngineCreditTier::ByoKey.cost_qcr();
        assert_eq!(cost, 4);
    }

    #[test]
    fn byo_key_with_fact_check_addon() {
        let base = EngineCreditTier::ByoKey.cost_qcr();
        let addon = EngineCreditTier::ClaimFactCheckAddon.cost_qcr();
        let total = base.checked_add(addon).expect("no overflow");
        assert_eq!(total, 5);
    }

    #[test]
    fn engine_tier_serde_round_trips() {
        for tier in [
            EngineCreditTier::NonLlm,
            EngineCreditTier::ByoKey,
            EngineCreditTier::Tier1Standard,
            EngineCreditTier::Tier2FastSearch,
            EngineCreditTier::Tier3PremiumSearch,
            EngineCreditTier::ClaimFactCheckAddon,
            EngineCreditTier::GeminiFlashDirect,
            EngineCreditTier::GeminiFlashGrounding,
            EngineCreditTier::SonnetWebSearch,
            EngineCreditTier::Gpt4oWebSearch,
            EngineCreditTier::FrontierManaged,
        ] {
            let json = serde_json::to_string(&tier).unwrap();
            let back: EngineCreditTier = serde_json::from_str(&json).unwrap();
            assert_eq!(tier, back, "serde round-trip for {json}");
        }
    }

    #[test]
    fn credit_pack_sku_values() {
        assert_eq!(CreditPackSku::Boost750.credits_qcr(), 3_000);
        assert_eq!(CreditPackSku::Growth2400.credits_qcr(), 9_600);
        assert_eq!(CreditPackSku::Agency6800.credits_qcr(), 27_200);
        assert_eq!(CreditPackSku::Boost750.price_cents(), 2500);
        assert_eq!(CreditPackSku::Growth2400.price_cents(), 7500);
        assert_eq!(CreditPackSku::Agency6800.price_cents(), 20_000);
    }

    #[test]
    fn credit_pack_sku_serde_explicit_names() {
        let json = serde_json::to_string(&CreditPackSku::Boost750).unwrap();
        assert_eq!(json, r#""boost_750""#);
        let back: CreditPackSku = serde_json::from_str(r#""boost_750""#).unwrap();
        assert_eq!(back, CreditPackSku::Boost750);
    }

    #[test]
    fn credit_pack_sku_from_str_known_and_unknown() {
        assert_eq!(
            "boost_750".parse::<CreditPackSku>(),
            Ok(CreditPackSku::Boost750)
        );
        assert_eq!(
            "growth_2400".parse::<CreditPackSku>(),
            Ok(CreditPackSku::Growth2400)
        );
        assert_eq!(
            "agency_6800".parse::<CreditPackSku>(),
            Ok(CreditPackSku::Agency6800)
        );
        assert!("unknown_sku".parse::<CreditPackSku>().is_err());
        assert!("".parse::<CreditPackSku>().is_err());
    }

    #[test]
    fn stripe_inference_starter_from_subscription_metadata() {
        let sub = Subscription {
            id: "sub_s".into(),
            status: "active".into(),
            customer: None,
            metadata: Some(HashMap::from([("anseo_plan".into(), "starter".into())])),
            items: SubscriptionItems::default(),
        };
        let ent = subscription_to_entitlement(&sub, false);
        assert_eq!(ent.plan, Plan::Starter);
    }

    #[test]
    fn stripe_inference_agency_from_item_metadata() {
        let sub = Subscription {
            id: "sub_a".into(),
            status: "active".into(),
            customer: None,
            metadata: None,
            items: SubscriptionItems {
                data: vec![SubscriptionItem {
                    quantity: Some(1),
                    metadata: Some(HashMap::from([("plan".into(), "agency".into())])),
                    price: None,
                }],
            },
        };
        let ent = subscription_to_entitlement(&sub, false);
        assert_eq!(ent.plan, Plan::Agency);
    }

    #[test]
    fn stripe_inference_starter_from_lookup_key() {
        let sub = Subscription {
            id: "sub_lk".into(),
            status: "active".into(),
            customer: None,
            metadata: None,
            items: SubscriptionItems {
                data: vec![SubscriptionItem {
                    quantity: Some(1),
                    metadata: None,
                    price: Some(Price {
                        lookup_key: Some("starter_monthly".into()),
                        nickname: None,
                        metadata: None,
                    }),
                }],
            },
        };
        let ent = subscription_to_entitlement(&sub, false);
        assert_eq!(ent.plan, Plan::Starter);
    }

    #[test]
    fn stripe_inference_agency_from_nickname() {
        let sub = Subscription {
            id: "sub_nn".into(),
            status: "active".into(),
            customer: None,
            metadata: None,
            items: SubscriptionItems {
                data: vec![SubscriptionItem {
                    quantity: Some(1),
                    metadata: None,
                    price: Some(Price {
                        lookup_key: None,
                        nickname: Some("Anseo Agency Monthly".into()),
                        metadata: None,
                    }),
                }],
            },
        };
        let ent = subscription_to_entitlement(&sub, false);
        assert_eq!(ent.plan, Plan::Agency);
    }

    #[test]
    fn stripe_inference_product_substring_does_not_match_pro() {
        let sub = Subscription {
            id: "sub_prod".into(),
            status: "active".into(),
            customer: None,
            metadata: None,
            items: SubscriptionItems {
                data: vec![SubscriptionItem {
                    quantity: Some(1),
                    metadata: None,
                    price: Some(Price {
                        lookup_key: Some("anseo_starter_product".into()),
                        nickname: None,
                        metadata: None,
                    }),
                }],
            },
        };
        let ent = subscription_to_entitlement(&sub, false);
        // "product" contains "pro" as substring but NOT as a whole token → should resolve to Starter
        assert_eq!(ent.plan, Plan::Starter);
    }

    #[test]
    fn stripe_inference_unrecognized_lookup_key_falls_through_to_nickname() {
        let sub = Subscription {
            id: "sub_ft".into(),
            status: "active".into(),
            customer: None,
            metadata: None,
            items: SubscriptionItems {
                data: vec![SubscriptionItem {
                    quantity: Some(1),
                    metadata: None,
                    price: Some(Price {
                        lookup_key: Some("completely_unknown_xyz".into()),
                        nickname: Some("anseo-agency-monthly".into()),
                        metadata: None,
                    }),
                }],
            },
        };
        let ent = subscription_to_entitlement(&sub, false);
        assert_eq!(ent.plan, Plan::Agency);
    }

    #[test]
    fn stripe_inference_two_plan_tokens_in_one_hint_is_unrecognized() {
        // A hint containing both "starter" and "agency" is ambiguous → unrecognized
        let sub = Subscription {
            id: "sub_amb".into(),
            status: "active".into(),
            customer: None,
            metadata: None,
            items: SubscriptionItems {
                data: vec![SubscriptionItem {
                    quantity: Some(1),
                    metadata: None,
                    price: Some(Price {
                        lookup_key: Some("starter_agency_combo".into()),
                        nickname: None,
                        metadata: None,
                    }),
                }],
            },
        };
        let ent = subscription_to_entitlement(&sub, false);
        // Falls back to Plan::Pro (the legacy fallback for unrecognized hints)
        assert_eq!(ent.plan, Plan::Pro);
    }

    #[test]
    fn stripe_inference_non_live_status_maps_to_free() {
        for status in [
            "canceled",
            "unpaid",
            "incomplete",
            "incomplete_expired",
            "paused",
        ] {
            let sub = Subscription {
                id: "sub_x".into(),
                status: status.to_string(),
                customer: None,
                metadata: Some(HashMap::from([("anseo_plan".into(), "enterprise".into())])),
                items: SubscriptionItems::default(),
            };
            let ent = subscription_to_entitlement(&sub, false);
            assert_eq!(ent.plan, Plan::Free, "status={status} must map to Free");
        }
    }

    #[test]
    fn plan_inclusions_starter_and_agency() {
        let s = plan_inclusions(Plan::Starter);
        assert_eq!(s.included_seats, 2);
        assert_eq!(s.included_brands, 1);
        assert!(!s.branding_enabled);

        let a = plan_inclusions(Plan::Agency);
        assert_eq!(a.included_seats, 15);
        assert_eq!(a.included_brands, 15);
        assert!(a.branding_enabled);
    }

    #[test]
    fn plan_daily_run_cap_starter_and_agency() {
        assert_eq!(plan_daily_run_cap(Plan::Starter), Some(500));
        assert_eq!(plan_daily_run_cap(Plan::Agency), Some(2_000));
        assert_eq!(plan_daily_run_cap(Plan::Enterprise), None);
    }

    #[test]
    fn topup_pack_parity_with_credit_pack_sku() {
        use anseo_storage::repositories::credits::TopupPack;
        for (pack_sku, topup) in [
            (CreditPackSku::Boost750, TopupPack::Boost750),
            (CreditPackSku::Growth2400, TopupPack::Growth2400),
            (CreditPackSku::Agency6800, TopupPack::Agency6800),
        ] {
            assert_eq!(
                pack_sku.credits_qcr(),
                topup.credits_qcr(),
                "CreditPackSku::{:?} and TopupPack::{:?} must have equal credits_qcr",
                pack_sku,
                topup,
            );
            assert_eq!(
                pack_sku.as_str(),
                topup.as_str(),
                "CreditPackSku::{:?} and TopupPack::{:?} must have equal as_str",
                pack_sku,
                topup,
            );
        }
    }

    // -----------------------------------------------------------------------
    // Serde round-trips for all plans
    // -----------------------------------------------------------------------

    #[test]
    fn plan_serde_deserializes_all_variants() {
        for (json, expected) in [
            (r#""free""#, Plan::Free),
            (r#""starter""#, Plan::Starter),
            (r#""pro""#, Plan::Pro),
            (r#""agency""#, Plan::Agency),
            (r#""enterprise""#, Plan::Enterprise),
        ] {
            let p: Plan = serde_json::from_str(json).unwrap_or_else(|e| panic!("{json}: {e}"));
            assert_eq!(p, expected, "deserializing {json}");
            assert_eq!(
                serde_json::to_string(&p).unwrap(),
                json,
                "re-serializing {json}"
            );
        }
    }

    #[test]
    fn plan_unknown_variant_fails_deserialization() {
        assert!(
            serde_json::from_str::<Plan>(r#""platinum""#).is_err(),
            "unknown plan variant must fail deserialization"
        );
    }

    // -----------------------------------------------------------------------
    // PlanLimits — every field for every plan
    // -----------------------------------------------------------------------

    #[test]
    fn plan_limits_free_all_fields() {
        let f = plan_limits(Plan::Free);
        assert_eq!(f.monthly_credits_qcr, Some(0));
        assert_eq!(f.max_sites, Some(1));
        assert_eq!(f.included_seats, Some(1));
        assert_eq!(f.crawler_events_monthly, Some(0));
        assert!(!f.white_label);
        assert!(!f.auto_pr_enabled);
        assert!(!f.byok_enabled);
        assert_eq!(f.byo_multiplier, None);
    }

    #[test]
    fn plan_limits_starter_all_fields() {
        let s = plan_limits(Plan::Starter);
        assert_eq!(s.monthly_credits_qcr, Some(4_000));
        assert_eq!(s.max_sites, Some(1));
        assert_eq!(s.included_seats, Some(2));
        assert_eq!(s.crawler_events_monthly, Some(50_000));
        assert!(!s.white_label);
        assert!(!s.auto_pr_enabled);
        assert!(!s.byok_enabled);
        assert_eq!(s.byo_multiplier, None);
    }

    #[test]
    fn plan_limits_pro_all_fields() {
        let p = plan_limits(Plan::Pro);
        assert_eq!(p.monthly_credits_qcr, Some(16_800));
        assert_eq!(p.max_sites, Some(5));
        assert_eq!(p.included_seats, Some(5));
        assert_eq!(p.crawler_events_monthly, Some(500_000));
        assert!(!p.white_label);
        assert!(p.auto_pr_enabled);
        assert!(!p.byok_enabled);
        assert_eq!(p.byo_multiplier, None);
    }

    #[test]
    fn plan_limits_agency_all_fields() {
        let a = plan_limits(Plan::Agency);
        assert_eq!(a.monthly_credits_qcr, Some(50_000));
        assert_eq!(a.max_sites, Some(15));
        assert_eq!(a.included_seats, Some(15));
        assert_eq!(a.crawler_events_monthly, Some(2_000_000));
        assert!(a.white_label);
        assert!(a.auto_pr_enabled);
        assert!(a.byok_enabled);
        assert_eq!(a.byo_multiplier, Some(4));
    }

    #[test]
    fn plan_limits_enterprise_all_fields() {
        let e = plan_limits(Plan::Enterprise);
        assert_eq!(e.monthly_credits_qcr, None);
        assert_eq!(e.max_sites, None);
        assert_eq!(e.included_seats, None);
        assert_eq!(e.crawler_events_monthly, None);
        assert!(e.white_label);
        assert!(e.auto_pr_enabled);
        assert!(e.byok_enabled);
        assert_eq!(e.byo_multiplier, Some(4));
    }

    // -----------------------------------------------------------------------
    // CreditPackSku — full serde round trips and unknown SKU
    // -----------------------------------------------------------------------

    #[test]
    fn credit_pack_sku_serde_all_variants() {
        for (sku, expected_json) in [
            (CreditPackSku::Boost750, r#""boost_750""#),
            (CreditPackSku::Growth2400, r#""growth_2400""#),
            (CreditPackSku::Agency6800, r#""agency_6800""#),
        ] {
            let json = serde_json::to_string(&sku).unwrap();
            assert_eq!(json, expected_json, "serializing {:?}", sku);
            let back: CreditPackSku =
                serde_json::from_str(&json).unwrap_or_else(|e| panic!("{json}: {e}"));
            assert_eq!(back, sku, "round-tripping {:?}", sku);
        }
    }

    #[test]
    fn credit_pack_sku_unknown_fails_deserialization() {
        assert!(
            serde_json::from_str::<CreditPackSku>(r#""diamond_pack""#).is_err(),
            "unknown SKU must fail deserialization"
        );
        assert!(
            serde_json::from_str::<CreditPackSku>(r#""""#).is_err(),
            "empty string must fail deserialization"
        );
    }

    // -----------------------------------------------------------------------
    // EngineCreditTier::checked_cost_qcr
    // -----------------------------------------------------------------------

    #[test]
    fn engine_tier_checked_cost_qcr_without_addon() {
        for (tier, expected) in [
            (EngineCreditTier::NonLlm, 0),
            (EngineCreditTier::ByoKey, 1),
            (EngineCreditTier::Tier1Standard, 4),
            (EngineCreditTier::Tier2FastSearch, 8),
            (EngineCreditTier::Tier3PremiumSearch, 16),
            (EngineCreditTier::GeminiFlashDirect, 12),
            (EngineCreditTier::GeminiFlashGrounding, 32),
            (EngineCreditTier::SonnetWebSearch, 36),
            (EngineCreditTier::Gpt4oWebSearch, 40),
            (EngineCreditTier::FrontierManaged, 112),
        ] {
            assert_eq!(
                tier.checked_cost_qcr(false),
                Some(expected),
                "no-addon cost for {:?}",
                tier
            );
        }
    }

    #[test]
    fn engine_tier_checked_cost_qcr_with_addon() {
        // ByoKey + fact-check = 1 + 4 = 5
        assert_eq!(EngineCreditTier::ByoKey.checked_cost_qcr(true), Some(5));
        // Tier1 + fact-check = 4 + 4 = 8
        assert_eq!(
            EngineCreditTier::Tier1Standard.checked_cost_qcr(true),
            Some(8)
        );
        // Tier3 + fact-check = 16 + 4 = 20
        assert_eq!(
            EngineCreditTier::Tier3PremiumSearch.checked_cost_qcr(true),
            Some(20)
        );
    }

    // -----------------------------------------------------------------------
    // Stripe inference — price metadata (both key names), precedence, case
    // -----------------------------------------------------------------------

    #[test]
    fn stripe_inference_starter_from_price_metadata_anseo_plan_key() {
        let sub = Subscription {
            id: "sub_pm1".into(),
            status: "active".into(),
            customer: None,
            metadata: None,
            items: SubscriptionItems {
                data: vec![SubscriptionItem {
                    quantity: Some(1),
                    metadata: None,
                    price: Some(Price {
                        lookup_key: None,
                        nickname: None,
                        metadata: Some(HashMap::from([("anseo_plan".into(), "starter".into())])),
                    }),
                }],
            },
        };
        assert_eq!(subscription_to_entitlement(&sub, false).plan, Plan::Starter);
    }

    #[test]
    fn stripe_inference_agency_from_price_metadata_plan_key() {
        let sub = Subscription {
            id: "sub_pm2".into(),
            status: "active".into(),
            customer: None,
            metadata: None,
            items: SubscriptionItems {
                data: vec![SubscriptionItem {
                    quantity: Some(1),
                    metadata: None,
                    price: Some(Price {
                        lookup_key: None,
                        nickname: None,
                        metadata: Some(HashMap::from([("plan".into(), "agency".into())])),
                    }),
                }],
            },
        };
        assert_eq!(subscription_to_entitlement(&sub, false).plan, Plan::Agency);
    }

    #[test]
    fn stripe_inference_precedence_subscription_beats_item_metadata() {
        // Subscription metadata = Agency, item metadata = Starter → Agency wins.
        let sub = Subscription {
            id: "sub_prec1".into(),
            status: "active".into(),
            customer: None,
            metadata: Some(HashMap::from([("anseo_plan".into(), "agency".into())])),
            items: SubscriptionItems {
                data: vec![SubscriptionItem {
                    quantity: Some(1),
                    metadata: Some(HashMap::from([("anseo_plan".into(), "starter".into())])),
                    price: None,
                }],
            },
        };
        assert_eq!(subscription_to_entitlement(&sub, false).plan, Plan::Agency);
    }

    #[test]
    fn stripe_inference_precedence_item_metadata_beats_price_metadata() {
        // Item metadata = Starter, price metadata = Agency → Starter wins.
        let sub = Subscription {
            id: "sub_prec2".into(),
            status: "active".into(),
            customer: None,
            metadata: None,
            items: SubscriptionItems {
                data: vec![SubscriptionItem {
                    quantity: Some(1),
                    metadata: Some(HashMap::from([("anseo_plan".into(), "starter".into())])),
                    price: Some(Price {
                        lookup_key: None,
                        nickname: None,
                        metadata: Some(HashMap::from([("anseo_plan".into(), "agency".into())])),
                    }),
                }],
            },
        };
        assert_eq!(subscription_to_entitlement(&sub, false).plan, Plan::Starter);
    }

    #[test]
    fn stripe_inference_precedence_price_metadata_beats_lookup_key() {
        // Price metadata = Agency, lookup key = starter → Agency wins.
        let sub = Subscription {
            id: "sub_prec3".into(),
            status: "active".into(),
            customer: None,
            metadata: None,
            items: SubscriptionItems {
                data: vec![SubscriptionItem {
                    quantity: Some(1),
                    metadata: None,
                    price: Some(Price {
                        lookup_key: Some("starter_monthly".into()),
                        nickname: None,
                        metadata: Some(HashMap::from([("anseo_plan".into(), "agency".into())])),
                    }),
                }],
            },
        };
        assert_eq!(subscription_to_entitlement(&sub, false).plan, Plan::Agency);
    }

    #[test]
    fn stripe_inference_precedence_lookup_key_beats_nickname() {
        // Lookup key = Agency, nickname = Starter → Agency wins.
        let sub = Subscription {
            id: "sub_prec4".into(),
            status: "active".into(),
            customer: None,
            metadata: None,
            items: SubscriptionItems {
                data: vec![SubscriptionItem {
                    quantity: Some(1),
                    metadata: None,
                    price: Some(Price {
                        lookup_key: Some("agency_monthly".into()),
                        nickname: Some("Anseo Starter Plan".into()),
                        metadata: None,
                    }),
                }],
            },
        };
        assert_eq!(subscription_to_entitlement(&sub, false).plan, Plan::Agency);
    }

    #[test]
    fn stripe_inference_cross_item_precedence_item2_metadata_beats_item1_lookup() {
        // Item 1 has no metadata but lookup key = Agency.
        // Item 2 has item metadata = Starter.
        // Item metadata across all items (step 2) must win over lookup key (step 4).
        let sub = Subscription {
            id: "sub_cross".into(),
            status: "active".into(),
            customer: None,
            metadata: None,
            items: SubscriptionItems {
                data: vec![
                    SubscriptionItem {
                        quantity: Some(1),
                        metadata: None,
                        price: Some(Price {
                            lookup_key: Some("agency_monthly".into()),
                            nickname: None,
                            metadata: None,
                        }),
                    },
                    SubscriptionItem {
                        quantity: Some(1),
                        metadata: Some(HashMap::from([("anseo_plan".into(), "starter".into())])),
                        price: None,
                    },
                ],
            },
        };
        assert_eq!(subscription_to_entitlement(&sub, false).plan, Plan::Starter);
    }

    #[test]
    fn stripe_inference_case_insensitive_metadata_value() {
        // Metadata value "Agency" (mixed case) should parse via FromStr.
        let sub = Subscription {
            id: "sub_case".into(),
            status: "active".into(),
            customer: None,
            metadata: Some(HashMap::from([("anseo_plan".into(), "Agency".into())])),
            items: SubscriptionItems::default(),
        };
        assert_eq!(subscription_to_entitlement(&sub, false).plan, Plan::Agency);
    }

    #[test]
    fn stripe_inference_pro_via_lookup_key() {
        let sub = Subscription {
            id: "sub_pro_lk".into(),
            status: "active".into(),
            customer: None,
            metadata: None,
            items: SubscriptionItems {
                data: vec![SubscriptionItem {
                    quantity: Some(1),
                    metadata: None,
                    price: Some(Price {
                        lookup_key: Some("pro_monthly".into()),
                        nickname: None,
                        metadata: None,
                    }),
                }],
            },
        };
        assert_eq!(subscription_to_entitlement(&sub, false).plan, Plan::Pro);
    }

    #[test]
    fn stripe_inference_anseo_starter_product_resolves_to_starter_not_pro() {
        // "product" contains "pro" as a substring but NOT as a whole token.
        // "starter" IS a whole token → Starter, not Pro.
        let sub = Subscription {
            id: "sub_asp".into(),
            status: "active".into(),
            customer: None,
            metadata: None,
            items: SubscriptionItems {
                data: vec![SubscriptionItem {
                    quantity: Some(1),
                    metadata: None,
                    price: Some(Price {
                        lookup_key: Some("anseo_starter_product".into()),
                        nickname: None,
                        metadata: None,
                    }),
                }],
            },
        };
        assert_eq!(subscription_to_entitlement(&sub, false).plan, Plan::Starter);
    }

    // -----------------------------------------------------------------------
    // BYOK entitlement gate (amendment to Story 60.1)
    // -----------------------------------------------------------------------

    #[test]
    fn byok_denied_for_free_starter_pro() {
        for plan in [Plan::Free, Plan::Starter, Plan::Pro] {
            let limits = plan_limits(plan);
            assert!(!limits.byok_enabled, "{plan:?}: byok_enabled must be false");
            assert_eq!(
                limits.byo_multiplier, None,
                "{plan:?}: byo_multiplier must be None"
            );
            assert!(
                !plan.allows_byok(),
                "{plan:?}: allows_byok() must return false"
            );
        }
    }

    #[test]
    fn byok_allowed_for_agency_enterprise() {
        for plan in [Plan::Agency, Plan::Enterprise] {
            let limits = plan_limits(plan);
            assert!(limits.byok_enabled, "{plan:?}: byok_enabled must be true");
            assert_eq!(
                limits.byo_multiplier,
                Some(4),
                "{plan:?}: byo_multiplier must be Some(4)"
            );
            assert!(
                plan.allows_byok(),
                "{plan:?}: allows_byok() must return true"
            );
        }
    }

    #[test]
    fn cost_qcr_for_plan_byo_key_denied_on_free_starter_pro() {
        for plan in [Plan::Free, Plan::Starter, Plan::Pro] {
            assert_eq!(
                EngineCreditTier::ByoKey.cost_qcr_for_plan(plan),
                Err(PlanError::ByokNotAllowed),
                "{plan:?}: ByoKey must be denied"
            );
        }
    }

    #[test]
    fn cost_qcr_for_plan_byo_key_allowed_on_agency_enterprise() {
        for plan in [Plan::Agency, Plan::Enterprise] {
            assert_eq!(
                EngineCreditTier::ByoKey.cost_qcr_for_plan(plan),
                Ok(1),
                "{plan:?}: ByoKey must cost 1 qcr"
            );
        }
    }

    #[test]
    fn cost_qcr_for_plan_other_tiers_unaffected_by_plan() {
        let all_plans = [
            Plan::Free,
            Plan::Starter,
            Plan::Pro,
            Plan::Agency,
            Plan::Enterprise,
        ];
        for plan in all_plans {
            assert_eq!(
                EngineCreditTier::NonLlm.cost_qcr_for_plan(plan),
                Ok(0),
                "NonLlm on {plan:?}"
            );
            assert_eq!(
                EngineCreditTier::Tier1Standard.cost_qcr_for_plan(plan),
                Ok(4),
                "Tier1Standard on {plan:?}"
            );
            assert_eq!(
                EngineCreditTier::Tier2FastSearch.cost_qcr_for_plan(plan),
                Ok(8),
                "Tier2FastSearch on {plan:?}"
            );
            assert_eq!(
                EngineCreditTier::Tier3PremiumSearch.cost_qcr_for_plan(plan),
                Ok(16),
                "Tier3PremiumSearch on {plan:?}"
            );
            assert_eq!(
                EngineCreditTier::GeminiFlashDirect.cost_qcr_for_plan(plan),
                Ok(12),
                "GeminiFlashDirect on {plan:?}"
            );
            assert_eq!(
                EngineCreditTier::GeminiFlashGrounding.cost_qcr_for_plan(plan),
                Ok(32),
                "GeminiFlashGrounding on {plan:?}"
            );
            assert_eq!(
                EngineCreditTier::SonnetWebSearch.cost_qcr_for_plan(plan),
                Ok(36),
                "SonnetWebSearch on {plan:?}"
            );
            assert_eq!(
                EngineCreditTier::Gpt4oWebSearch.cost_qcr_for_plan(plan),
                Ok(40),
                "Gpt4oWebSearch on {plan:?}"
            );
            assert_eq!(
                EngineCreditTier::FrontierManaged.cost_qcr_for_plan(plan),
                Ok(112),
                "FrontierManaged on {plan:?}"
            );
        }
    }

    #[test]
    fn checked_cost_qcr_for_plan_byo_key_with_fact_check_denied_on_non_byok_plans() {
        for plan in [Plan::Free, Plan::Starter, Plan::Pro] {
            assert_eq!(
                EngineCreditTier::ByoKey.checked_cost_qcr_for_plan(plan, true),
                Err(PlanError::ByokNotAllowed),
                "{plan:?}: ByoKey + fact-check must be denied"
            );
            assert_eq!(
                EngineCreditTier::ByoKey.checked_cost_qcr_for_plan(plan, false),
                Err(PlanError::ByokNotAllowed),
                "{plan:?}: ByoKey without fact-check must also be denied"
            );
        }
    }

    #[test]
    fn checked_cost_qcr_for_plan_byo_key_with_fact_check_allowed_on_agency_enterprise() {
        for plan in [Plan::Agency, Plan::Enterprise] {
            // ByoKey (1) + ClaimFactCheckAddon (4) = 5
            assert_eq!(
                EngineCreditTier::ByoKey.checked_cost_qcr_for_plan(plan, true),
                Ok(Some(5)),
                "{plan:?}: ByoKey + fact-check must cost 5 qcr"
            );
            assert_eq!(
                EngineCreditTier::ByoKey.checked_cost_qcr_for_plan(plan, false),
                Ok(Some(1)),
                "{plan:?}: ByoKey without fact-check must cost 1 qcr"
            );
        }
    }

    // -----------------------------------------------------------------------
    // Plan::cost_qcr_for — canonical plan-aware pricing API
    // -----------------------------------------------------------------------

    #[test]
    fn plan_cost_qcr_for_byo_key_denied_free_starter_pro() {
        for plan in [Plan::Free, Plan::Starter, Plan::Pro] {
            assert_eq!(
                plan.cost_qcr_for(EngineCreditTier::ByoKey),
                Err(PlanCostError::ByokNotAllowed),
                "{plan:?}: ByoKey must be denied via Plan::cost_qcr_for"
            );
        }
    }

    #[test]
    fn plan_cost_qcr_for_byo_key_allowed_agency_enterprise() {
        for plan in [Plan::Agency, Plan::Enterprise] {
            assert_eq!(
                plan.cost_qcr_for(EngineCreditTier::ByoKey),
                Ok(1),
                "{plan:?}: ByoKey must cost 1 qcr (0.25 cr; 4× allowance)"
            );
        }
    }

    #[test]
    fn plan_cost_qcr_for_non_byo_tiers_all_plans() {
        let all_plans = [
            Plan::Free,
            Plan::Starter,
            Plan::Pro,
            Plan::Agency,
            Plan::Enterprise,
        ];
        for plan in all_plans {
            assert_eq!(
                plan.cost_qcr_for(EngineCreditTier::NonLlm),
                Ok(0),
                "NonLlm on {plan:?}"
            );
            assert_eq!(
                plan.cost_qcr_for(EngineCreditTier::Tier1Standard),
                Ok(4),
                "Tier1Standard on {plan:?}"
            );
            assert_eq!(
                plan.cost_qcr_for(EngineCreditTier::Tier2FastSearch),
                Ok(8),
                "Tier2FastSearch on {plan:?}"
            );
            assert_eq!(
                plan.cost_qcr_for(EngineCreditTier::Tier3PremiumSearch),
                Ok(16),
                "Tier3PremiumSearch on {plan:?}"
            );
            assert_eq!(
                plan.cost_qcr_for(EngineCreditTier::ClaimFactCheckAddon),
                Ok(4),
                "ClaimFactCheckAddon on {plan:?}"
            );
            assert_eq!(
                plan.cost_qcr_for(EngineCreditTier::GeminiFlashDirect),
                Ok(12),
                "GeminiFlashDirect on {plan:?}"
            );
            assert_eq!(
                plan.cost_qcr_for(EngineCreditTier::GeminiFlashGrounding),
                Ok(32),
                "GeminiFlashGrounding on {plan:?}"
            );
            assert_eq!(
                plan.cost_qcr_for(EngineCreditTier::SonnetWebSearch),
                Ok(36),
                "SonnetWebSearch on {plan:?}"
            );
            assert_eq!(
                plan.cost_qcr_for(EngineCreditTier::Gpt4oWebSearch),
                Ok(40),
                "Gpt4oWebSearch on {plan:?}"
            );
            assert_eq!(
                plan.cost_qcr_for(EngineCreditTier::FrontierManaged),
                Ok(112),
                "FrontierManaged on {plan:?}"
            );
        }
    }

    #[test]
    fn plan_limits_byok_enabled_agrees_with_allows_byok() {
        for plan in [
            Plan::Free,
            Plan::Starter,
            Plan::Pro,
            Plan::Agency,
            Plan::Enterprise,
        ] {
            let limits = plan_limits(plan);
            assert_eq!(
                limits.byok_enabled,
                plan.allows_byok(),
                "{plan:?}: PlanLimits.byok_enabled must equal Plan::allows_byok()"
            );
        }
    }

    // -----------------------------------------------------------------------
    // EngineCreditTier::classify_managed — Story 60.4 strict classification
    // -----------------------------------------------------------------------

    #[test]
    fn classify_managed_non_llm_providers() {
        for provider in ["crawl", "ingest", "audit"] {
            assert_eq!(
                EngineCreditTier::classify_managed(provider, "anything", false),
                ManagedRunClassification::Charge(EngineCreditTier::NonLlm),
                "{provider}: must be NonLlm"
            );
        }
    }

    #[test]
    fn classify_managed_tier1_exact_allowlist() {
        let cases = [
            ("openai", "gpt-6-luna"),
            ("anthropic", "claude-haiku-5-5"),
            ("anthropic", "claude-haiku-5.5"),
            ("anthropic", "claude-5-5-haiku"),
            ("gemini", "gemini-3.1-flash-lite"),
            ("deepseek", "deepseek-v4.1-flash"),
            ("mistral", "mistral-large"),
            ("mistral", "mistral-large-2411"),
            // OpenRouter native forms
            ("openrouter", "openai/gpt-6-luna"),
            ("openrouter", "google/gemini-3.1-flash-lite"),
            ("openrouter", "anthropic/claude-haiku-5-5"),
            ("openrouter", "deepseek/deepseek-v4.1-flash"),
            ("openrouter", "mistralai/mistral-large-2411"),
            ("openrouter", "mistralai/mistral-large"),
            ("openrouter", "anthropic/claude-haiku-5.5"),
            ("openrouter", "anthropic/claude-5-5-haiku"),
        ];
        for (provider, model) in cases {
            assert_eq!(
                EngineCreditTier::classify_managed(provider, model, false),
                ManagedRunClassification::Charge(EngineCreditTier::Tier1Standard),
                "{provider}/{model}: must be Tier1Standard"
            );
        }
    }

    #[test]
    fn classify_managed_tier1_excludes_legacy_models() {
        // These models were formerly broad-matched Tier1 but must NOT be Tier1 under strict exact matching.
        let cases = [
            ("openai", "gpt-4o-mini"),
            ("openai", "gpt-4o"),
            ("openai", "gpt-3.5-turbo"),
            ("anthropic", "claude-3-5-haiku-20241022"),
            ("anthropic", "claude-haiku-4-5"),
            ("gemini", "gemini-1.5-flash"),
            ("gemini", "gemini-2.0-flash-exp"),
            ("mistral", "mistral-small-latest"),
            ("mistral", "mistral-large-latest"),
            ("openai", "gpt-6-luna-pro"),
            ("openrouter", "openai/gpt-6-luna-pro"),
            ("gemini", "gemini-3.1-flash-lite-image"),
            ("openrouter", "google/gemini-3.1-flash-lite-image"),
            ("anthropic", "claude-haiku"),
            ("gemini", "gemini-flash"),
            ("openai", "gpt-mini"),
            ("mistral", "mistral"),
            ("deepseek", "deepseek-v3"),
        ];
        for (provider, model) in cases {
            let result = EngineCreditTier::classify_managed(provider, model, false);
            assert_ne!(
                result,
                ManagedRunClassification::Charge(EngineCreditTier::Tier1Standard),
                "{provider}/{model}: must NOT be Tier1Standard (strict allowlist)"
            );
        }
    }

    #[test]
    fn classify_managed_tier2_fast_search_models() {
        let cases = [
            ("perplexity", "sonar"),
            ("perplexity", "sonar-small-online-128k"),
            ("perplexity", "llama-3.1-sonar-large-128k-online"),
            ("deepseek", "deepseek-r1"),
            ("deepseek", "deepseek-search"),
            ("openrouter", "perplexity/sonar"),
        ];
        for (provider, model) in cases {
            assert_eq!(
                EngineCreditTier::classify_managed(provider, model, false),
                ManagedRunClassification::Charge(EngineCreditTier::Tier2FastSearch),
                "{provider}/{model}: must be Tier2FastSearch"
            );
        }
    }

    #[test]
    fn classify_managed_tier3_premium_search_models() {
        let cases = [
            ("perplexity", "sonar-reasoning-pro"),
            ("perplexity", "sonar-pro"),
            ("perplexity", "sonar-reasoning"),
        ];
        for (provider, model) in cases {
            assert_eq!(
                EngineCreditTier::classify_managed(provider, model, false),
                ManagedRunClassification::Charge(EngineCreditTier::Tier3PremiumSearch),
                "{provider}/{model}: must be Tier3PremiumSearch"
            );
        }
    }

    #[test]
    fn classify_managed_gemini38_flash_direct() {
        assert_eq!(
            EngineCreditTier::classify_managed("gemini", "gemini-3.8-flash", false),
            ManagedRunClassification::Charge(EngineCreditTier::GeminiFlashDirect)
        );
        assert_eq!(
            EngineCreditTier::GeminiFlashDirect.cost_qcr(),
            12,
            "Gemini 3.8 Flash: 3 cr / 12 qcr"
        );
        assert_eq!(
            EngineCreditTier::classify_managed("openrouter", "google/gemini-3.8-flash", false),
            ManagedRunClassification::Charge(EngineCreditTier::GeminiFlashDirect)
        );
    }

    #[test]
    fn classify_managed_premium_search_weights() {
        // Gemini Flash grounding → 8 cr / 32 qcr
        assert_eq!(
            EngineCreditTier::classify_managed("gemini", "gemini-3.1-flash-lite-grounding", false),
            ManagedRunClassification::Charge(EngineCreditTier::GeminiFlashGrounding)
        );
        assert_eq!(EngineCreditTier::GeminiFlashGrounding.cost_qcr(), 32);

        // Claude Sonnet 5.6 + web_search → 9 cr / 36 qcr
        assert_eq!(
            EngineCreditTier::classify_managed("anthropic", "claude-sonnet-5-6-web_search", false),
            ManagedRunClassification::Charge(EngineCreditTier::SonnetWebSearch)
        );
        assert_eq!(EngineCreditTier::SonnetWebSearch.cost_qcr(), 36);

        // GPT-4o + web_search → 10 cr / 40 qcr
        assert_eq!(
            EngineCreditTier::classify_managed("openai", "gpt-4o-web_search", false),
            ManagedRunClassification::Charge(EngineCreditTier::Gpt4oWebSearch)
        );
        assert_eq!(EngineCreditTier::Gpt4oWebSearch.cost_qcr(), 40);
    }

    #[test]
    fn classify_managed_frontier_rejected_by_default() {
        for model in [
            "gpt-6.3-astra",
            "gpt-6-3-astra",
            "claude-fable",
            "claude-fable-5.2",
            "claude-fable-5-2",
        ] {
            assert_eq!(
                EngineCreditTier::classify_managed("openai", model, false),
                ManagedRunClassification::RejectFrontierRequiresByok,
                "{model}: must be rejected (frontier, managed disabled)"
            );
        }
    }

    #[test]
    fn classify_managed_frontier_enabled_by_flag() {
        for (provider, model) in [("openai", "gpt-6.3-astra"), ("anthropic", "claude-fable")] {
            assert_eq!(
                EngineCreditTier::classify_managed(provider, model, true),
                ManagedRunClassification::Charge(EngineCreditTier::FrontierManaged),
                "{model}: must charge FrontierManaged when allow_frontier=true"
            );
        }
        assert_eq!(EngineCreditTier::FrontierManaged.cost_qcr(), 112);
    }

    #[test]
    fn classify_managed_frontier_alias_and_search_bypass_prevention() {
        // Fix 2: Frontier models with search/modifier suffixes must NEVER
        // fall through to Tier3PremiumSearch — they must still return
        // RejectFrontierRequiresByok (or FrontierManaged when enabled).
        let blocked = [
            ("openai", "gpt-6.3-astra-web_search"),
            ("openai", "gpt-6.3-astra:online"),
            ("anthropic", "claude-fable-5.2-web_search"),
        ];
        for (provider, model) in blocked {
            assert_eq!(
                EngineCreditTier::classify_managed(provider, model, false),
                ManagedRunClassification::RejectFrontierRequiresByok,
                "{provider}/{model}: must be RejectFrontierRequiresByok (not Tier3 bypass)"
            );
            assert_eq!(
                EngineCreditTier::classify_managed(provider, model, true),
                ManagedRunClassification::Charge(EngineCreditTier::FrontierManaged),
                "{provider}/{model}: must be FrontierManaged when allow_frontier=true"
            );
        }
        // OpenRouter-routed frontier with vendor prefix
        assert_eq!(
            EngineCreditTier::classify_managed("openrouter", "openai/gpt-6.3-astra:online", false),
            ManagedRunClassification::RejectFrontierRequiresByok,
            "openai/gpt-6.3-astra:online via openrouter must be RejectFrontierRequiresByok"
        );
        assert_eq!(
            EngineCreditTier::classify_managed("openrouter", "anthropic/claude-fable", false),
            ManagedRunClassification::RejectFrontierRequiresByok,
            "anthropic/claude-fable with vendor prefix must be RejectFrontierRequiresByok"
        );
    }

    #[test]
    fn classify_managed_reject_openrouter_auto() {
        let result = EngineCreditTier::classify_managed("openrouter", "openrouter/auto", false);
        assert!(
            matches!(result, ManagedRunClassification::RejectUnsupported(_)),
            "openrouter/auto must be rejected: {result:?}"
        );
    }

    #[test]
    fn classify_managed_reject_empty_model() {
        let result = EngineCreditTier::classify_managed("openai", "", false);
        assert!(
            matches!(result, ManagedRunClassification::RejectUnsupported(_)),
            "empty model must be rejected"
        );
    }

    #[test]
    fn classify_managed_unknown_llm_returns_reject_unsupported() {
        // AC3: unknown LLM models must fail-closed (RejectUnsupported), never
        // silently fall through to Tier3PremiumSearch.
        let result =
            EngineCreditTier::classify_managed("openai", "gpt-99-ultra-hypothetical", false);
        assert!(
            matches!(result, ManagedRunClassification::RejectUnsupported(_)),
            "unknown model must return RejectUnsupported (AC3 fail-closed); got {result:?}"
        );
    }

    #[test]
    fn classify_managed_openrouter_strips_vendor_prefix() {
        assert_eq!(
            EngineCreditTier::classify_managed("openrouter", "openai/gpt-6-luna", false),
            ManagedRunClassification::Charge(EngineCreditTier::Tier1Standard)
        );
        assert_eq!(
            EngineCreditTier::classify_managed("openrouter", "google/gemini-3.1-flash-lite", false),
            ManagedRunClassification::Charge(EngineCreditTier::Tier1Standard)
        );
        assert_eq!(
            EngineCreditTier::classify_managed("openrouter", "openai/gpt-4o-web_search", false),
            ManagedRunClassification::Charge(EngineCreditTier::Gpt4oWebSearch)
        );
    }

    #[test]
    fn classify_managed_case_insensitive() {
        assert_eq!(
            EngineCreditTier::classify_managed("CRAWL", "ANYTHING", false),
            ManagedRunClassification::Charge(EngineCreditTier::NonLlm)
        );
        assert_eq!(
            EngineCreditTier::classify_managed("OpenAI", "GPT-6-LUNA", false),
            ManagedRunClassification::Charge(EngineCreditTier::Tier1Standard)
        );
    }

    #[test]
    fn classify_managed_web_search_on_allowlisted_model_never_tier1() {
        // AC1: enabling web search on an allowlisted model must NOT charge Tier 1.
        let result = EngineCreditTier::classify_managed("openai", "gpt-6-luna-web_search", false);
        assert_ne!(
            result,
            ManagedRunClassification::Charge(EngineCreditTier::Tier1Standard),
            "GPT-6 Luna + web_search must not be Tier1"
        );
    }

    #[test]
    fn classify_managed_pack_floor_regression() {
        // AC5: agency_6800 must stay at $200 (20_000 cents) for 6_800 cr (27_200 qcr).
        assert_eq!(CreditPackSku::Agency6800.price_cents(), 20_000);
        assert_eq!(CreditPackSku::Agency6800.credits_qcr(), 27_200);
        // Floor check: no pack may sell credits cheaper than agency_6800's rate (integer arithmetic).
        let agency_cents = CreditPackSku::Agency6800.price_cents() as u64;
        let agency_qcr = CreditPackSku::Agency6800.credits_qcr() as u64;
        for sku in [
            CreditPackSku::Boost750,
            CreditPackSku::Growth2400,
            CreditPackSku::Agency6800,
        ] {
            let pack_cents = sku.price_cents() as u64;
            let pack_qcr = sku.credits_qcr() as u64;
            assert!(
                pack_cents * agency_qcr >= agency_cents * pack_qcr,
                "{sku:?}: effective rate is below agency_6800 floor"
            );
        }
    }

    #[test]
    fn classify_managed_with_search_rejects_unverified_combinations() {
        let unverified = [
            ("openai", "gpt-6-luna"),
            ("anthropic", "claude-haiku-5-5"),
            ("anthropic", "claude-haiku-4-5"),
            ("anthropic", "claude-3-5-sonnet"),
            ("anthropic", "claude-3-5-sonnet-20241022"),
            ("gemini", "gemini-1.5-pro"),
            ("gemini", "gemini-1.5-pro-002"),
            ("deepseek", "deepseek-r1"),
            ("deepseek", "deepseek-search"),
            ("deepseek", "deepseek-v4.1-flash"),
            ("mistral", "mistral-large"),
            ("grok", "grok-2-1212"),
            ("openrouter", "openai/gpt-6-luna"),
            ("openrouter", "anthropic/claude-3-5-sonnet-20241022"),
            ("openrouter", "x-ai/grok-beta"),
        ];
        for (provider, model) in unverified {
            let got = EngineCreditTier::classify_managed_with_search(provider, model, true, false);
            assert!(
                matches!(got, ManagedRunClassification::RejectUnsupported(_)),
                "{provider}/{model}: {got:?}"
            );
        }
    }

    #[test]
    fn classify_managed_with_search_gemini_flash_grounding_on_search() {
        // gemini-3.1-flash-lite + search_enabled=true → GeminiFlashGrounding (32 qcr)
        assert_eq!(
            EngineCreditTier::classify_managed_with_search(
                "gemini",
                "gemini-3.1-flash-lite",
                true,
                false
            ),
            ManagedRunClassification::Charge(EngineCreditTier::GeminiFlashGrounding),
            "gemini-3.1-flash-lite + search_enabled=true must upgrade to GeminiFlashGrounding"
        );
    }

    #[test]
    fn classify_managed_with_search_gpt4o_web_search_on_search() {
        // gpt-4o + search_enabled=true → Gpt4oWebSearch (40 qcr)
        assert_eq!(
            EngineCreditTier::classify_managed_with_search("openai", "gpt-4o", true, false),
            ManagedRunClassification::Charge(EngineCreditTier::Gpt4oWebSearch),
        );
        assert_eq!(
            EngineCreditTier::classify_managed_with_search(
                "openai",
                "gpt-4o-2024-08-06",
                true,
                false
            ),
            ManagedRunClassification::Charge(EngineCreditTier::Gpt4oWebSearch),
        );
    }

    #[test]
    fn classify_managed_with_search_sonnet_web_search_on_search() {
        // claude-sonnet-5-6 + search_enabled=true → SonnetWebSearch (36 qcr)
        for model in [
            "claude-sonnet-5-6",
            "claude-sonnet-5.6",
            "claude-5-6-sonnet",
        ] {
            assert_eq!(
                EngineCreditTier::classify_managed_with_search("anthropic", model, true, false),
                ManagedRunClassification::Charge(EngineCreditTier::SonnetWebSearch),
                "{model} + search_enabled=true must be SonnetWebSearch"
            );
        }
    }

    #[test]
    fn classify_managed_explicit_legacy_models_tier3_or_higher() {
        // AC3: explicit legacy defaults must be >= Tier 3 (16 qcr), NEVER Tier 1.
        let legacy = [
            ("openai", "gpt-4o"),
            ("openai", "gpt-4o-2024-08-06"),
            ("anthropic", "claude-3-5-sonnet-20241022"),
            ("anthropic", "claude-haiku-4-5"),
            ("gemini", "gemini-1.5-pro-002"),
        ];
        for (provider, model) in legacy {
            let result = EngineCreditTier::classify_managed(provider, model, false);
            assert_ne!(
                result,
                ManagedRunClassification::Charge(EngineCreditTier::Tier1Standard),
                "{provider}/{model}: must NOT be Tier1Standard"
            );
            match &result {
                ManagedRunClassification::Charge(tier) => {
                    assert!(
                        tier.cost_qcr() >= 16,
                        "{provider}/{model}: must be >= 16 qcr; got {} ({tier:?})",
                        tier.cost_qcr()
                    );
                }
                other => panic!("{provider}/{model}: must Charge (not reject); got {other:?}"),
            }
        }
    }

    #[test]
    fn classify_managed_unknown_plugin_provider_model_rejects() {
        // AC3: unknown model on a plugin/unknown provider must RejectUnsupported.
        let result = EngineCreditTier::classify_managed("openai", "some-unknown-model-xyz", false);
        assert!(
            matches!(result, ManagedRunClassification::RejectUnsupported(_)),
            "unknown model must RejectUnsupported; got {result:?}"
        );
    }

    #[test]
    fn classify_managed_rejects_lookalike_model_ids() {
        for model in [
            "openai/o3-deep-research",
            "x/foo-sonar-bar",
            "custom/my-deepseek-r1",
            "evil/custom-deepseek-r1-100x",
            "foo-grounding-unknown",
            "bar-web_search-unknown",
            "gpt-4o-search-preview-unknown",
            "gpt-6-luna:nitro",
            "mock",
            "mock-model",
        ] {
            for provider in ["openai", "openrouter", "perplexity"] {
                for search in [false, true] {
                    let got = EngineCreditTier::classify_managed_with_search(
                        provider, model, search, false,
                    );
                    assert!(
                        matches!(got, ManagedRunClassification::RejectUnsupported(_)),
                        "{provider}/{model} (search={search}): {got:?}"
                    );
                }
            }
        }
        assert!(matches!(
            EngineCreditTier::classify_managed("openai", "claude-fable-unknown", true),
            ManagedRunClassification::RejectUnsupported(_)
        ));
    }

    #[test]
    fn classify_managed_grok_models_are_tier3() {
        for model in ["grok-2-1212", "grok-2-vision-1212", "grok-beta"] {
            assert_eq!(
                EngineCreditTier::classify_managed("grok", model, false),
                ManagedRunClassification::Charge(EngineCreditTier::Tier3PremiumSearch),
                "{model}"
            );
        }
    }

    #[test]
    fn classify_managed_gpt4o_search_preview_is_gpt4o_web_search() {
        for (provider, model) in [
            ("openai", "gpt-4o-search-preview"),
            ("openai", "gpt-4o-search-preview-2025-03-11"),
            ("openrouter", "openai/gpt-4o-search-preview"),
            ("openrouter", "openai/gpt-4o-search-preview-2025-03-11"),
        ] {
            assert_eq!(
                EngineCreditTier::classify_managed(provider, model, false),
                ManagedRunClassification::Charge(EngineCreditTier::Gpt4oWebSearch),
                "{model}"
            );
        }
    }

    #[test]
    fn classify_managed_requires_exact_provider_model_pairs() {
        for (provider, model) in [
            ("plugin:x", "gpt-6-luna"),
            ("plugin:x", "claude-fable"),
            ("unknown", "gpt-6-luna"),
            ("openrouter", "anyvendor/gpt-6-luna"),
            ("openrouter", "anthropic/gpt-6-luna"),
            ("openrouter", "gpt-6-luna"),
            ("openrouter", "x/openai/gpt-6-luna"),
            ("openai", "openai/gpt-6-luna"),
            ("gemini", "google/gemini-3.1-flash-lite"),
            ("anthropic", "gpt-6-luna"),
            ("openai", "deepseek-r1"),
        ] {
            for search in [false, true] {
                let got =
                    EngineCreditTier::classify_managed_with_search(provider, model, search, false);
                assert!(
                    matches!(got, ManagedRunClassification::RejectUnsupported(_)),
                    "{provider}/{model} (search={search}): {got:?}"
                );
            }
        }
    }

    // -----------------------------------------------------------------------
    // Story 60.4 — margin fixtures (AC2). Money is in micro-dollars.
    // -----------------------------------------------------------------------

    /// (name, price in cents, credits granted) for every paid plan and pack.
    fn paid_skus() -> Vec<(&'static str, u64, u64)> {
        let mut skus = Vec::new();
        for plan in [Plan::Starter, Plan::Pro, Plan::Agency] {
            let qcr = plan_limits(plan).monthly_credits_qcr.expect("metered plan");
            skus.push((
                plan.as_str(),
                u64::from(plan.monthly_price_cents().expect("priced plan")),
                u64::from(qcr) / QCR_PER_CREDIT as u64,
            ));
        }
        for pack in [
            CreditPackSku::Boost750,
            CreditPackSku::Growth2400,
            CreditPackSku::Agency6800,
        ] {
            skus.push((
                pack.as_str(),
                u64::from(pack.price_cents()),
                (pack.credits_qcr() / QCR_PER_CREDIT) as u64,
            ));
        }
        skus
    }

    /// Price minus US Stripe (2.9% + $0.30) and Stripe Tax (0.5%).
    fn net_micros(price_cents: u64) -> u64 {
        let gross = price_cents * 10_000;
        gross - gross * (29 + 5) / 1_000 - 300_000
    }

    /// GM >= 80% <=> COGS <= 20% of net revenue (cross-multiplied, no rounding).
    fn assert_margin(tier: EngineCreditTier, cogs_micros: u64) {
        for (name, price_cents, credits) in paid_skus() {
            let run_credits = (tier.cost_qcr() / QCR_PER_CREDIT) as u64;
            assert!(
                cogs_micros * 5 * credits <= net_micros(price_cents) * run_credits,
                "{name}: {tier:?} at {cogs_micros} micro-USD/run is below 80% GM"
            );
        }
    }

    #[test]
    fn margin_fixtures_net_revenue_per_sku() {
        let got: Vec<_> = paid_skus()
            .into_iter()
            .map(|(name, price, credits)| (name, net_micros(price), credits))
            .collect();
        assert_eq!(
            got,
            vec![
                ("starter", 47_034_000, 1_000),
                ("pro", 143_634_000, 4_200),
                ("agency", 385_134_000, 12_500),
                ("boost_750", 23_850_000, 750),
                ("growth_2400", 72_150_000, 2_400),
                ("agency_6800", 192_900_000, 6_800),
            ]
        );
    }

    #[test]
    fn margin_gemini38_flash_direct_at_2027_price() {
        assert_margin(EngineCreditTier::GeminiFlashDirect, 9_730);
    }

    #[test]
    fn sonar_deep_research_is_rejected() {
        // No per-run cost at 4 cr has been shown to keep 80% GM.
        for (provider, model) in [
            ("perplexity", "sonar-deep-research"),
            ("openrouter", "perplexity/sonar-deep-research"),
        ] {
            assert!(
                matches!(
                    EngineCreditTier::classify_managed(provider, model, false),
                    ManagedRunClassification::RejectUnsupported(_)
                ),
                "{provider} {model}"
            );
        }
    }

    #[test]
    fn margin_legacy_tier3_models_at_1024_tokens() {
        // 500 input + 1024 output tokens, in micro-USD (tokens x USD per M).
        for (provider, model, input_price, output_price, cogs_micros) in [
            ("anthropic", "claude-3-5-sonnet", 3.0, 15.0, 16_860),
            ("openai", "gpt-4o", 2.5, 10.0, 11_490),
        ] {
            assert_eq!(
                (500.0 * input_price + 1024.0 * output_price) as u64,
                cogs_micros,
                "{model}"
            );
            assert_eq!(
                EngineCreditTier::classify_managed(provider, model, false),
                ManagedRunClassification::Charge(EngineCreditTier::Tier3PremiumSearch),
                "{model}"
            );
            assert_margin(EngineCreditTier::Tier3PremiumSearch, cogs_micros);
        }
        assert_eq!(EngineCreditTier::Tier3PremiumSearch.cost_qcr(), 16);
        assert_eq!(paid_skus().len(), 6);
    }

    #[test]
    fn margin_frontier_managed_opt_in() {
        // No vendor per-run cost for frontier models is recorded in this repo.
        // $0.15/run is an ASSUMED budget; the cheapest SKU (agency_6800)
        // tolerates at most $0.1588/run at 28 cr.
        assert_margin(EngineCreditTier::FrontierManaged, 150_000);
    }

    #[test]
    fn gemini38_flash_direct_is_12_qcr_before_and_after_2027() {
        // Pricing takes no clock, so no date can change it. The timestamps
        // document the two sides of the vendor price change.
        let boundary: chrono::DateTime<chrono::Utc> = "2027-01-01T00:00:00Z".parse().unwrap();
        for at in [
            boundary - chrono::Duration::seconds(1),
            boundary,
            boundary + chrono::Duration::days(365),
        ] {
            let ManagedRunClassification::Charge(tier) =
                EngineCreditTier::classify_managed("gemini", "gemini-3.8-flash", false)
            else {
                panic!("{at}: must charge");
            };
            assert_eq!(tier.cost_qcr(), 12, "{at}");
        }
    }

    #[test]
    fn request_enables_web_search_or_grounding_detection() {
        use crate::request_enables_web_search_or_grounding;

        // Positive cases
        assert!(request_enables_web_search_or_grounding(
            &serde_json::json!({"web_search": true})
        ));
        assert!(request_enables_web_search_or_grounding(
            &serde_json::json!({"grounding": true})
        ));
        assert!(request_enables_web_search_or_grounding(
            &serde_json::json!({"google_search": {}})
        ));
        assert!(request_enables_web_search_or_grounding(
            &serde_json::json!({
                "tools": [{"type": "web_search"}]
            })
        ));
        assert!(request_enables_web_search_or_grounding(
            &serde_json::json!({
                "tools": [{"type": "google_search"}]
            })
        ));

        // Negative cases
        assert!(!request_enables_web_search_or_grounding(
            &serde_json::json!({})
        ));
        assert!(!request_enables_web_search_or_grounding(
            &serde_json::json!({"web_search": false})
        ));
        assert!(!request_enables_web_search_or_grounding(
            &serde_json::json!({"web_search": null})
        ));
        assert!(!request_enables_web_search_or_grounding(
            &serde_json::json!({"tier": "premium"})
        ));
        assert!(!request_enables_web_search_or_grounding(
            &serde_json::json!({"tools": []})
        ));
    }
}
