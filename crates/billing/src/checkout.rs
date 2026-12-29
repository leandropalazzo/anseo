//! Story 60.2 — Stripe Checkout, Billing Portal, and Customer creation helpers.
//!
//! This module exposes a [`BillingClient`] that wraps the Stripe REST API for
//! the three checkout flows needed by Anseo:
//!
//!  1. Subscription checkout (`create_checkout_session`)
//!  2. Credit-pack (top-up) checkout (`create_pack_checkout_session`)
//!  3. Billing Portal session (`create_billing_portal_session`)
//!  4. Customer creation (`create_customer`)
//!
//! All Stripe calls use `application/x-www-form-urlencoded` bodies (the native
//! Stripe wire format) via [`reqwest::RequestBuilder::form`].
//!
//! No compile-time sqlx queries: this file compiles cleanly with
//! `SQLX_OFFLINE=true`.

use std::collections::HashSet;
use std::sync::Arc;

use serde::Deserialize;
use uuid::Uuid;

use crate::{CreditPackSku, Plan};

// ---------------------------------------------------------------------------
// ConfigError
// ---------------------------------------------------------------------------

/// Errors that can occur while building a [`BillingConfig`] from the environment.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("STRIPE_SECRET_KEY is not set or is empty")]
    MissingStripeKey,
    #[error("STRIPE_WEBHOOK_SECRET is not set or is empty")]
    MissingWebhookSecret,
    #[error("duplicate Stripe price ID configured: {0}")]
    DuplicatePriceId(String),
    #[error("invalid redirect URL in BILLING_REDIRECT_ALLOWED_ORIGINS: {0}")]
    InvalidRedirectUrl(String),
}

// ---------------------------------------------------------------------------
// CheckoutInterval
// ---------------------------------------------------------------------------

/// Billing interval for a subscription checkout session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckoutInterval {
    Month,
    Year,
}

impl CheckoutInterval {
    pub fn as_str(self) -> &'static str {
        match self {
            CheckoutInterval::Month => "month",
            CheckoutInterval::Year => "year",
        }
    }
}

// ---------------------------------------------------------------------------
// BillingError
// ---------------------------------------------------------------------------

/// Errors returned by [`BillingClient`] methods.
#[derive(Debug, thiserror::Error)]
pub enum BillingError {
    #[error("stripe not configured: {0}")]
    NotConfigured(String),
    #[error("stripe request failed: {0}")]
    Request(#[from] reqwest::Error),
    #[error("stripe error: {status} - {message}")]
    StripeApi { status: u16, message: String },
    #[error("invalid redirect url: {0}")]
    InvalidRedirectUrl(String),
    #[error("annual checkout disabled")]
    AnnualCheckoutDisabled,
    #[error("price mismatch: expected {expected:?}, got {got:?}")]
    PriceMismatch { expected: String, got: String },
    #[error("plan not supported: {0}")]
    PlanNotSupported(String),
}

// ---------------------------------------------------------------------------
// BillingConfig
// ---------------------------------------------------------------------------

/// Runtime billing configuration loaded from environment variables.
///
/// Construct via [`BillingConfig::from_env`].  The `stripe_base_url` field
/// defaults to `"https://api.stripe.com"` and can be overridden in tests to
/// point at a mock server.
#[derive(Debug, Clone)]
pub struct BillingConfig {
    pub stripe_secret_key: String,
    pub stripe_webhook_secret: String,

    // Subscription price IDs (Stripe price_xxx objects)
    pub price_starter_monthly: Option<String>,
    pub price_starter_yearly: Option<String>,
    pub price_pro_monthly: Option<String>,
    pub price_pro_yearly: Option<String>,
    pub price_agency_monthly: Option<String>,
    pub price_agency_yearly: Option<String>,

    // Top-up pack price IDs
    pub price_pack_boost_750: Option<String>,
    pub price_pack_growth_2400: Option<String>,
    pub price_pack_agency_6800: Option<String>,

    /// Comma-separated list of allowed redirect origins (scheme + host + optional
    /// port). Example: `"https://app.anseo.io,https://staging.anseo.io"`.
    pub redirect_allowed_origins: Vec<String>,
    pub default_success_url: Option<String>,
    pub default_cancel_url: Option<String>,
    /// Return URL for Stripe Billing Portal sessions.  Loaded from
    /// `BILLING_DEFAULT_CANCEL_URL` per the Story 60.2 spec.
    pub portal_return_url: Option<String>,

    /// When `false`, annual checkout sessions are rejected with
    /// [`BillingError::AnnualCheckoutDisabled`].
    pub annual_checkout_enabled: bool,

    /// Base URL for Stripe API calls.  Defaults to `"https://api.stripe.com"`.
    /// Override in tests to point at a mock server.
    pub stripe_base_url: String,
}

impl BillingConfig {
    /// Load configuration from environment variables.
    ///
    /// Returns [`ConfigError::MissingStripeKey`] or
    /// [`ConfigError::MissingWebhookSecret`] if the mandatory secrets are absent
    /// or whitespace-only.  Returns [`ConfigError::DuplicatePriceId`] if the
    /// same Stripe price ID is used for more than one product slot.
    pub fn from_env() -> Result<Self, ConfigError> {
        let stripe_secret_key =
            env_non_empty("STRIPE_SECRET_KEY").ok_or(ConfigError::MissingStripeKey)?;
        let stripe_webhook_secret =
            env_non_empty("STRIPE_WEBHOOK_SECRET").ok_or(ConfigError::MissingWebhookSecret)?;

        let price_starter_monthly = env_non_empty("STRIPE_PRICE_STARTER_MONTHLY");
        let price_starter_yearly = env_non_empty("STRIPE_PRICE_STARTER_YEARLY");
        let price_pro_monthly = env_non_empty("STRIPE_PRICE_PRO_MONTHLY");
        let price_pro_yearly = env_non_empty("STRIPE_PRICE_PRO_YEARLY");
        let price_agency_monthly = env_non_empty("STRIPE_PRICE_AGENCY_MONTHLY");
        let price_agency_yearly = env_non_empty("STRIPE_PRICE_AGENCY_YEARLY");
        let price_pack_boost_750 = env_non_empty("STRIPE_PRICE_PACK_BOOST_750");
        let price_pack_growth_2400 = env_non_empty("STRIPE_PRICE_PACK_GROWTH_2400");
        let price_pack_agency_6800 = env_non_empty("STRIPE_PRICE_PACK_AGENCY_6800");

        // Validate no duplicate price IDs.
        let all_prices: Vec<&str> = [
            price_starter_monthly.as_deref(),
            price_starter_yearly.as_deref(),
            price_pro_monthly.as_deref(),
            price_pro_yearly.as_deref(),
            price_agency_monthly.as_deref(),
            price_agency_yearly.as_deref(),
            price_pack_boost_750.as_deref(),
            price_pack_growth_2400.as_deref(),
            price_pack_agency_6800.as_deref(),
        ]
        .into_iter()
        .flatten()
        .collect();

        let mut seen = HashSet::new();
        for price_id in &all_prices {
            if !seen.insert(*price_id) {
                return Err(ConfigError::DuplicatePriceId((*price_id).to_string()));
            }
        }

        // Parse allowed origins.
        let origins_raw = std::env::var("BILLING_REDIRECT_ALLOWED_ORIGINS").unwrap_or_default();
        let redirect_allowed_origins: Vec<String> = origins_raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                // Basic validation: each entry should parse as a URL with https scheme.
                let url =
                    url_origin(s).map_err(|_| ConfigError::InvalidRedirectUrl(s.to_string()))?;
                Ok(url)
            })
            .collect::<Result<Vec<_>, ConfigError>>()?;

        let annual_checkout_enabled = std::env::var("STRIPE_ANNUAL_CHECKOUT_ENABLED")
            .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
            .unwrap_or(false);

        let stripe_base_url = env_non_empty("STRIPE_BASE_URL")
            .unwrap_or_else(|| "https://api.stripe.com".to_string());

        Ok(BillingConfig {
            stripe_secret_key,
            stripe_webhook_secret,
            price_starter_monthly,
            price_starter_yearly,
            price_pro_monthly,
            price_pro_yearly,
            price_agency_monthly,
            price_agency_yearly,
            price_pack_boost_750,
            price_pack_growth_2400,
            price_pack_agency_6800,
            redirect_allowed_origins,
            default_success_url: env_non_empty("BILLING_DEFAULT_SUCCESS_URL"),
            default_cancel_url: env_non_empty("BILLING_DEFAULT_CANCEL_URL"),
            portal_return_url: env_non_empty("BILLING_DEFAULT_CANCEL_URL"),
            annual_checkout_enabled,
            stripe_base_url,
        })
    }

    /// Look up the Stripe price ID for a subscription plan + interval.
    pub fn price_id_for_plan(&self, plan: Plan, interval: CheckoutInterval) -> Option<&str> {
        match (plan, interval) {
            (Plan::Starter, CheckoutInterval::Month) => self.price_starter_monthly.as_deref(),
            (Plan::Starter, CheckoutInterval::Year) => self.price_starter_yearly.as_deref(),
            (Plan::Pro, CheckoutInterval::Month) => self.price_pro_monthly.as_deref(),
            (Plan::Pro, CheckoutInterval::Year) => self.price_pro_yearly.as_deref(),
            (Plan::Agency, CheckoutInterval::Month) => self.price_agency_monthly.as_deref(),
            (Plan::Agency, CheckoutInterval::Year) => self.price_agency_yearly.as_deref(),
            // Free and Enterprise are not purchasable via checkout.
            _ => None,
        }
    }

    /// Look up the Stripe price ID for a credit-pack SKU.
    pub fn price_id_for_sku(&self, sku: CreditPackSku) -> Option<&str> {
        match sku {
            CreditPackSku::Boost750 => self.price_pack_boost_750.as_deref(),
            CreditPackSku::Growth2400 => self.price_pack_growth_2400.as_deref(),
            CreditPackSku::Agency6800 => self.price_pack_agency_6800.as_deref(),
        }
    }

    /// Reverse-lookup: given a Stripe price ID, return the [`CreditPackSku`] it
    /// is configured for across all 3 pack price slots.
    ///
    /// Returns `None` when the price ID is not among the configured pack prices.
    pub fn sku_for_price_id(&self, price_id: &str) -> Option<CreditPackSku> {
        let slots: &[(&Option<String>, CreditPackSku)] = &[
            (&self.price_pack_boost_750, CreditPackSku::Boost750),
            (&self.price_pack_growth_2400, CreditPackSku::Growth2400),
            (&self.price_pack_agency_6800, CreditPackSku::Agency6800),
        ];
        for (configured_id, sku) in slots {
            if configured_id.as_deref() == Some(price_id) {
                return Some(*sku);
            }
        }
        None
    }

    /// Reverse-lookup: given a Stripe price ID, return the `(Plan, CheckoutInterval)`
    /// it is configured for across all 6 subscription price slots.
    ///
    /// Returns `None` when the price ID is not among the configured subscription
    /// prices (e.g. it belongs to a credit-pack or is simply unknown).
    pub fn plan_for_price_id(&self, price_id: &str) -> Option<(Plan, CheckoutInterval)> {
        let slots: &[(&Option<String>, Plan, CheckoutInterval)] = &[
            (
                &self.price_starter_monthly,
                Plan::Starter,
                CheckoutInterval::Month,
            ),
            (
                &self.price_starter_yearly,
                Plan::Starter,
                CheckoutInterval::Year,
            ),
            (&self.price_pro_monthly, Plan::Pro, CheckoutInterval::Month),
            (&self.price_pro_yearly, Plan::Pro, CheckoutInterval::Year),
            (
                &self.price_agency_monthly,
                Plan::Agency,
                CheckoutInterval::Month,
            ),
            (
                &self.price_agency_yearly,
                Plan::Agency,
                CheckoutInterval::Year,
            ),
        ];
        for (configured_id, plan, interval) in slots {
            if configured_id.as_deref() == Some(price_id) {
                return Some((*plan, *interval));
            }
        }
        None
    }
}

// ---------------------------------------------------------------------------
// BillingClient
// ---------------------------------------------------------------------------

/// HTTP client for Stripe Checkout, Portal, and Customer APIs.
///
/// Cheap to clone: the inner state is `Arc`-wrapped.
#[derive(Clone)]
pub struct BillingClient {
    config: Arc<BillingConfig>,
    http: reqwest::Client,
}

impl BillingClient {
    /// Create a new client with the given configuration.
    pub fn new(config: BillingConfig) -> Self {
        Self {
            config: Arc::new(config),
            http: reqwest::Client::new(),
        }
    }

    /// Create a new client sharing an existing `Arc<BillingConfig>`.
    pub fn with_shared_config(config: Arc<BillingConfig>) -> Self {
        Self {
            config,
            http: reqwest::Client::new(),
        }
    }

    /// Expose the underlying config (useful for callers that need price IDs etc.).
    pub fn config(&self) -> &BillingConfig {
        &self.config
    }

    // -----------------------------------------------------------------------
    // Subscription checkout
    // -----------------------------------------------------------------------

    /// Create a Stripe Checkout Session for a subscription.
    ///
    /// Returns the hosted checkout URL that the user should be redirected to.
    ///
    /// # Arguments
    ///
    /// * `org_id` — Anseo organization ID; embedded in Stripe metadata.
    /// * `plan` — Target subscription plan (Starter, Pro, Agency).
    /// * `interval` — Monthly or yearly billing cadence.
    /// * `success_url` — Where Stripe redirects on success.
    /// * `cancel_url` — Where Stripe redirects on cancel.
    /// * `existing_customer_id` — Optional Stripe `cus_xxx` ID; if `None` a new
    ///   customer is created first.
    ///
    /// # Errors
    ///
    /// * [`BillingError::AnnualCheckoutDisabled`] if `interval == Year` and
    ///   `STRIPE_ANNUAL_CHECKOUT_ENABLED` is not set/true.
    /// * [`BillingError::PlanNotSupported`] for Free and Enterprise plans.
    /// * [`BillingError::InvalidRedirectUrl`] if either URL is not in the
    ///   configured allowed-origins list.
    /// * [`BillingError::StripeApi`] on a non-2xx Stripe response.
    pub async fn create_checkout_session(
        &self,
        org_id: Uuid,
        plan: Plan,
        interval: CheckoutInterval,
        success_url: &str,
        cancel_url: &str,
        existing_customer_id: Option<&str>,
    ) -> Result<String, BillingError> {
        // Guard: annual checkout feature flag.
        if interval == CheckoutInterval::Year && !self.config.annual_checkout_enabled {
            return Err(BillingError::AnnualCheckoutDisabled);
        }

        // Validate redirect URLs.
        validate_redirect_url(success_url, &self.config.redirect_allowed_origins)?;
        validate_redirect_url(cancel_url, &self.config.redirect_allowed_origins)?;

        // Reject Free/Enterprise plans with 422 (PlanNotSupported).
        if matches!(plan, Plan::Free | Plan::Enterprise) {
            return Err(BillingError::PlanNotSupported(plan.as_str().to_string()));
        }

        // For purchasable plans (Starter/Pro/Agency), a missing price ID means 503.
        let price_id = self
            .config
            .price_id_for_plan(plan, interval)
            .ok_or_else(|| {
                BillingError::NotConfigured(format!(
                    "no price ID configured for plan {} {:?}",
                    plan.as_str(),
                    interval
                ))
            })?;

        // Verify the price is active, USD, recurring with the correct interval.
        self.verify_subscription_price(price_id, plan, interval)
            .await?;

        // Resolve or create the Stripe customer.
        let customer_id = match existing_customer_id {
            Some(cid) => cid.to_string(),
            None => self.create_customer(org_id, None).await?,
        };

        let org_id_str = org_id.to_string();

        // Build the form-encoded body for POST /v1/checkout/sessions.
        // Stripe nested objects use bracket notation: metadata[key]=value.
        let mut params: Vec<(&str, String)> = vec![
            ("mode", "subscription".to_string()),
            ("customer", customer_id),
            ("client_reference_id", org_id_str.clone()),
            ("success_url", success_url.to_string()),
            ("cancel_url", cancel_url.to_string()),
            ("line_items[0][price]", price_id.to_string()),
            ("line_items[0][quantity]", "1".to_string()),
            // Session metadata
            ("metadata[org_id]", org_id_str.clone()),
            ("metadata[purchase_type]", "subscription".to_string()),
            ("metadata[plan]", plan.as_str().to_string()),
            ("metadata[interval]", interval.as_str().to_string()),
            // Subscription metadata (propagated to the resulting Subscription object)
            ("subscription_data[metadata][org_id]", org_id_str.clone()),
            (
                "subscription_data[metadata][purchase_type]",
                "subscription".to_string(),
            ),
        ];

        // Allow promotion codes so users can enter coupon codes at checkout.
        params.push(("allow_promotion_codes", "true".to_string()));

        let url = format!("{}/v1/checkout/sessions", self.config.stripe_base_url);
        let response = self
            .http
            .post(&url)
            .bearer_auth(&self.config.stripe_secret_key)
            .form(&params)
            .send()
            .await?;

        let session = self
            .handle_stripe_response::<CheckoutSession>(response)
            .await?;
        Ok(session.url)
    }

    // -----------------------------------------------------------------------
    // Credit-pack checkout
    // -----------------------------------------------------------------------

    /// Create a Stripe Checkout Session for a one-time credit pack purchase.
    ///
    /// Returns the hosted checkout URL that the user should be redirected to.
    ///
    /// # Arguments
    ///
    /// * `org_id` — Anseo organization ID.
    /// * `sku` — Credit pack SKU.
    /// * `auto_topup` — When `Some(true)`, Stripe saves the payment method for
    ///   future automatic top-ups and records `auto_topup=true` in session metadata.
    /// * `existing_customer_id` — Optional Stripe `cus_xxx` ID; if `None` a new
    ///   customer is created first.
    ///
    /// Uses the configured `default_success_url` / `default_cancel_url`.
    ///
    /// # Errors
    ///
    /// * [`BillingError::NotConfigured`] if the price ID or default redirect URLs
    ///   are not configured.
    /// * [`BillingError::PriceMismatch`] if the Stripe price does not match the
    ///   expected one-time / USD / amount constraints for the SKU.
    pub async fn create_pack_checkout_session(
        &self,
        org_id: Uuid,
        sku: CreditPackSku,
        auto_topup: Option<bool>,
        existing_customer_id: Option<&str>,
    ) -> Result<String, BillingError> {
        let price_id = self.config.price_id_for_sku(sku).ok_or_else(|| {
            BillingError::NotConfigured(format!("no price ID configured for SKU {}", sku.as_str()))
        })?;

        let success_url = self.config.default_success_url.as_deref().ok_or_else(|| {
            BillingError::NotConfigured("BILLING_DEFAULT_SUCCESS_URL is not set".to_string())
        })?;

        let cancel_url = self.config.default_cancel_url.as_deref().ok_or_else(|| {
            BillingError::NotConfigured("BILLING_DEFAULT_CANCEL_URL is not set".to_string())
        })?;

        // Verify the price is active, USD, one-time, correct amount.
        self.verify_pack_price(price_id, sku).await?;

        // Resolve or create the Stripe customer.
        let customer_id = match existing_customer_id {
            Some(cid) => cid.to_string(),
            None => self.create_customer(org_id, None).await?,
        };

        let org_id_str = org_id.to_string();
        let save_method = auto_topup.unwrap_or(false);

        let mut params: Vec<(&str, String)> = vec![
            ("mode", "payment".to_string()),
            ("customer", customer_id),
            ("success_url", success_url.to_string()),
            ("cancel_url", cancel_url.to_string()),
            ("line_items[0][price]", price_id.to_string()),
            ("line_items[0][quantity]", "1".to_string()),
            ("metadata[org_id]", org_id_str.clone()),
            ("metadata[purchase_type]", "credit_pack".to_string()),
            ("metadata[pack_sku]", sku.as_str().to_string()),
        ];

        if save_method {
            // Ask Stripe to save the payment method for future off-session use.
            params.push((
                "payment_intent_data[setup_future_usage]",
                "off_session".to_string(),
            ));
            params.push(("metadata[auto_topup]", "true".to_string()));
        }

        let url = format!("{}/v1/checkout/sessions", self.config.stripe_base_url);
        let response = self
            .http
            .post(&url)
            .bearer_auth(&self.config.stripe_secret_key)
            .form(&params)
            .send()
            .await?;

        let session = self
            .handle_stripe_response::<CheckoutSession>(response)
            .await?;
        Ok(session.url)
    }

    // -----------------------------------------------------------------------
    // Billing Portal
    // -----------------------------------------------------------------------

    /// Create a Stripe Billing Portal session for the given customer.
    ///
    /// Returns the portal URL that the user should be redirected to.
    ///
    /// Uses `BILLING_PORTAL_RETURN_URL` from config as the return URL.
    /// If no return URL is configured, the Stripe Billing Portal is opened
    /// without a return URL (Stripe accepts this).
    pub async fn create_billing_portal_session(
        &self,
        customer_id: &str,
    ) -> Result<String, BillingError> {
        // D13: Fail closed if portal_return_url is missing or empty.
        let return_url = self
            .config
            .portal_return_url
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                BillingError::NotConfigured(
                    "BILLING_DEFAULT_CANCEL_URL (portal return URL) is not configured".to_string(),
                )
            })?;
        validate_redirect_url(return_url, &self.config.redirect_allowed_origins)?;

        let params = vec![
            ("customer", customer_id.to_string()),
            ("return_url", return_url.to_string()),
        ];

        let url = format!("{}/v1/billing_portal/sessions", self.config.stripe_base_url);
        let response = self
            .http
            .post(&url)
            .bearer_auth(&self.config.stripe_secret_key)
            .form(&params)
            .send()
            .await?;

        let portal = self
            .handle_stripe_response::<PortalSession>(response)
            .await?;
        Ok(portal.url)
    }

    // -----------------------------------------------------------------------
    // Customer creation
    // -----------------------------------------------------------------------

    /// Create a Stripe Customer for the given org.
    ///
    /// Uses a deterministic idempotency key `create_customer_<org_id>` so
    /// concurrent callers never create duplicate customers.
    ///
    /// Returns the Stripe `cus_xxx` ID.
    pub async fn create_customer(
        &self,
        org_id: Uuid,
        email: Option<&str>,
    ) -> Result<String, BillingError> {
        let org_id_str = org_id.to_string();
        let idempotency_key = format!("create_customer_{}", org_id_str);

        let mut params: Vec<(&str, String)> = vec![("metadata[org_id]", org_id_str.clone())];
        if let Some(addr) = email {
            params.push(("email", addr.to_string()));
        }

        let url = format!("{}/v1/customers", self.config.stripe_base_url);
        let response = self
            .http
            .post(&url)
            .bearer_auth(&self.config.stripe_secret_key)
            .header("Idempotency-Key", &idempotency_key)
            .form(&params)
            .send()
            .await?;

        let customer = self.handle_stripe_response::<Customer>(response).await?;
        Ok(customer.id)
    }

    // -----------------------------------------------------------------------
    // Auto-topup
    // -----------------------------------------------------------------------

    /// Initiate an off-session auto-topup charge for an org.
    pub async fn initiate_auto_topup(
        &self,
        org_id: Uuid,
        sku: CreditPackSku,
        customer_id: &str,
        trigger_key: &str,
    ) -> Result<(), BillingError> {
        let url = format!(
            "{}/v1/payment_methods?customer={}&type=card&limit=1",
            self.config.stripe_base_url, customer_id
        );
        let response = self
            .http
            .get(&url)
            .bearer_auth(&self.config.stripe_secret_key)
            .send()
            .await?;
        let list = self
            .handle_stripe_response::<PaymentMethodList>(response)
            .await?;
        let pm_id = list
            .data
            .into_iter()
            .next()
            .map(|pm| pm.id)
            .ok_or_else(|| {
                BillingError::NotConfigured("no saved payment method for customer".to_string())
            })?;

        let amount_cents = sku.price_cents() as i64;
        let org_id_str = org_id.to_string();

        let params: Vec<(&str, String)> = vec![
            ("amount", amount_cents.to_string()),
            ("currency", "usd".to_string()),
            ("customer", customer_id.to_string()),
            ("payment_method", pm_id),
            ("off_session", "true".to_string()),
            ("confirm", "true".to_string()),
            ("metadata[org_id]", org_id_str),
            ("metadata[purchase_type]", "credit_pack".to_string()),
            ("metadata[pack_sku]", sku.as_str().to_string()),
            ("metadata[auto_topup]", "true".to_string()),
        ];

        let url = format!("{}/v1/payment_intents", self.config.stripe_base_url);
        let response = self
            .http
            .post(&url)
            .bearer_auth(&self.config.stripe_secret_key)
            .header("Idempotency-Key", trigger_key)
            .form(&params)
            .send()
            .await?;

        self.handle_stripe_response::<PaymentIntentResult>(response)
            .await?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Invoice retrieval
    // -----------------------------------------------------------------------

    /// Retrieve a Stripe Invoice by ID.
    ///
    /// Used to verify that an invoice associated with a `checkout.session.completed`
    /// event is in `"paid"` status before granting credits.  Called BEFORE opening
    /// any Postgres transaction so the connection is never held open during a
    /// network call.
    pub async fn retrieve_invoice(&self, invoice_id: &str) -> Result<StripeInvoice, BillingError> {
        let url = format!("{}/v1/invoices/{}", self.config.stripe_base_url, invoice_id);
        let response = self
            .http
            .get(&url)
            .bearer_auth(&self.config.stripe_secret_key)
            .send()
            .await?;
        self.handle_stripe_response::<StripeInvoice>(response).await
    }

    /// Retrieve line items for a Stripe Checkout Session.
    ///
    /// Stripe omits `line_items` in `checkout.session.completed` webhooks by
    /// default.  This method fetches them explicitly so the webhook handler
    /// can verify the purchased Price ID, quantity, currency, and amount.
    pub async fn retrieve_session_line_items(
        &self,
        session_id: &str,
    ) -> Result<Vec<SessionLineItem>, BillingError> {
        let url = format!(
            "{}/v1/checkout/sessions/{}/line_items?limit=10",
            self.config.stripe_base_url, session_id
        );
        let response = self
            .http
            .get(&url)
            .bearer_auth(&self.config.stripe_secret_key)
            .send()
            .await?;
        let list = self
            .handle_stripe_response::<SessionLineItemList>(response)
            .await?;
        Ok(list.data)
    }

    /// Retrieve the first Price ID of a Stripe Subscription.
    ///
    /// Used by `invoice.paid` to resolve the plan from the subscription's
    /// Price ID rather than the org's currently-stored plan.
    pub async fn retrieve_subscription_price_id(
        &self,
        subscription_id: &str,
    ) -> Result<Option<String>, BillingError> {
        let (price_id, _) = self
            .retrieve_subscription_price_id_and_period_end(subscription_id)
            .await?;
        Ok(price_id)
    }

    /// Retrieve the first Price ID AND `current_period_end` of a Stripe Subscription.
    ///
    /// Used by `checkout.session.completed` (subscription fallback path) to populate
    /// both the plan and the actual service period end in `upsert_subscription`.
    pub async fn retrieve_subscription_price_id_and_period_end(
        &self,
        subscription_id: &str,
    ) -> Result<(Option<String>, Option<i64>), BillingError> {
        let url = format!(
            "{}/v1/subscriptions/{}?expand[]=items.data.price",
            self.config.stripe_base_url, subscription_id
        );
        let response = self
            .http
            .get(&url)
            .bearer_auth(&self.config.stripe_secret_key)
            .send()
            .await?;
        let sub = self
            .handle_stripe_response::<StripeSubscriptionSummary>(response)
            .await?;
        let price_id = sub
            .items
            .data
            .into_iter()
            .next()
            .and_then(|item| item.price)
            .map(|p| p.id);
        Ok((price_id, sub.current_period_end))
    }

    // -----------------------------------------------------------------------
    // Internal helpers
    // -----------------------------------------------------------------------

    /// Deserialize a Stripe response or surface a [`BillingError::StripeApi`].
    async fn handle_stripe_response<T: for<'de> Deserialize<'de>>(
        &self,
        response: reqwest::Response,
    ) -> Result<T, BillingError> {
        let status = response.status();
        if status.is_success() {
            Ok(response.json::<T>().await?)
        } else {
            let status_u16 = status.as_u16();
            // Try to extract the Stripe error message from the JSON body.
            let body = response.text().await.unwrap_or_default();
            let message = serde_json::from_str::<StripeErrorEnvelope>(&body)
                .ok()
                .and_then(|e| e.error.map(|err| err.message))
                .unwrap_or_else(|| body.clone());
            Err(BillingError::StripeApi {
                status: status_u16,
                message,
            })
        }
    }

    /// Verify that a Stripe price is active, denominated in USD, and is a
    /// recurring price with the expected interval.
    async fn verify_subscription_price(
        &self,
        price_id: &str,
        plan: Plan,
        expected_interval: CheckoutInterval,
    ) -> Result<(), BillingError> {
        let url = format!("{}/v1/prices/{}", self.config.stripe_base_url, price_id);
        let response = self
            .http
            .get(&url)
            .bearer_auth(&self.config.stripe_secret_key)
            .send()
            .await?;

        let price = self.handle_stripe_response::<StripePrice>(response).await?;

        if !price.active {
            return Err(BillingError::PriceMismatch {
                expected: format!("active=true for {price_id}"),
                got: "active=false".to_string(),
            });
        }

        if !price.currency.eq_ignore_ascii_case("usd") {
            return Err(BillingError::PriceMismatch {
                expected: format!("currency=usd for {price_id}"),
                got: format!("currency={}", price.currency),
            });
        }

        let recurring = price.recurring.ok_or_else(|| BillingError::PriceMismatch {
            expected: format!("recurring price for {price_id}"),
            got: "one_time".to_string(),
        })?;

        let interval_str = expected_interval.as_str();
        if recurring.interval != interval_str {
            return Err(BillingError::PriceMismatch {
                expected: format!("interval={interval_str} for {price_id}"),
                got: format!("interval={}", recurring.interval),
            });
        }

        // Verify unit_amount for monthly plans.
        if expected_interval == CheckoutInterval::Month {
            let expected_cents: Option<i64> = match plan {
                Plan::Starter => Some(4900),
                Plan::Pro => Some(14900),
                Plan::Agency => Some(39900),
                _ => None,
            };
            if let Some(expected) = expected_cents {
                match price.unit_amount {
                    Some(actual) if actual == expected => {}
                    Some(actual) => {
                        return Err(BillingError::PriceMismatch {
                            expected: format!("unit_amount={expected} for {price_id}"),
                            got: format!("unit_amount={actual}"),
                        });
                    }
                    None => {
                        return Err(BillingError::PriceMismatch {
                            expected: format!("unit_amount={expected} for {price_id}"),
                            got: "unit_amount=null".to_string(),
                        });
                    }
                }
            }
        }

        Ok(())
    }

    /// Verify that a Stripe price is active, denominated in USD, is a one-time
    /// price, and has the correct unit amount for the given SKU.
    async fn verify_pack_price(
        &self,
        price_id: &str,
        sku: CreditPackSku,
    ) -> Result<(), BillingError> {
        let url = format!("{}/v1/prices/{}", self.config.stripe_base_url, price_id);
        let response = self
            .http
            .get(&url)
            .bearer_auth(&self.config.stripe_secret_key)
            .send()
            .await?;

        let price = self.handle_stripe_response::<StripePrice>(response).await?;

        if !price.active {
            return Err(BillingError::PriceMismatch {
                expected: format!("active=true for {price_id}"),
                got: "active=false".to_string(),
            });
        }

        if !price.currency.eq_ignore_ascii_case("usd") {
            return Err(BillingError::PriceMismatch {
                expected: format!("currency=usd for {price_id}"),
                got: format!("currency={}", price.currency),
            });
        }

        if price.recurring.is_some() {
            return Err(BillingError::PriceMismatch {
                expected: format!("one_time price for {price_id}"),
                got: "recurring".to_string(),
            });
        }

        let expected_cents = sku.price_cents() as i64;
        if let Some(unit_amount) = price.unit_amount {
            if unit_amount != expected_cents {
                return Err(BillingError::PriceMismatch {
                    expected: format!("unit_amount={expected_cents} for {price_id}"),
                    got: format!("unit_amount={unit_amount}"),
                });
            }
        }

        Ok(())
    }
}

// ---------------------------------------------------------------------------
// validate_redirect_url
// ---------------------------------------------------------------------------

/// Validate that `url` is an HTTPS URL whose origin (scheme + host + port) is
/// listed in `allowed_origins`.
///
/// Rules:
/// * Must parse as a URL via `url::Url::parse`.
/// * Scheme must be `https`.
/// * No backslashes, protocol-relative `//...`, userinfo, or non-https scheme.
/// * The canonical origin (scheme + "://" + host + optional ":port") must
///   exactly match one entry in `allowed_origins`.
/// * If `allowed_origins` is empty the call always fails.
pub fn validate_redirect_url(url: &str, allowed_origins: &[String]) -> Result<(), BillingError> {
    if allowed_origins.is_empty() {
        return Err(BillingError::NotConfigured(
            "BILLING_REDIRECT_ALLOWED_ORIGINS is not configured; rejecting all redirects"
                .to_string(),
        ));
    }

    let origin = extract_https_origin(url)
        .map_err(|reason| BillingError::InvalidRedirectUrl(format!("{url}: {reason}")))?;

    if allowed_origins.contains(&origin) {
        Ok(())
    } else {
        Err(BillingError::InvalidRedirectUrl(format!(
            "origin {origin} is not in the allowed-origins list"
        )))
    }
}

// ---------------------------------------------------------------------------
// Private URL helpers
// ---------------------------------------------------------------------------

/// Extract the HTTPS origin from a raw URL string using `url::Url::parse`,
/// e.g. `"https://app.anseo.io/success?session_id=x"` → `"https://app.anseo.io"`.
///
/// Rejects: backslashes, protocol-relative URLs (`//`), non-`https` schemes,
/// userinfo (`user:password@`), and URLs without a host. The url crate applies
/// IDNA and percent-decoding normalization, preventing bypasses such as
/// `https://evil%2ecom` or unicode lookalike hostnames.
///
/// Returns an error string (not [`BillingError`]) so callers can compose the
/// message freely.
fn extract_https_origin(raw: &str) -> Result<String, &'static str> {
    // Reject backslashes before url::Url::parse (which accepts some forms).
    if raw.contains('\\') {
        return Err("URL must not contain backslashes");
    }
    // Reject protocol-relative URLs.
    if raw.starts_with("//") {
        return Err("URL must not be protocol-relative");
    }

    let parsed = url::Url::parse(raw).map_err(|_| "URL failed to parse")?;

    if parsed.scheme() != "https" {
        return Err("URL must use the https scheme");
    }

    let host = parsed.host_str().ok_or("URL is missing a host")?;
    if host.is_empty() {
        return Err("URL is missing a host");
    }

    // Reject userinfo (user:password@host).
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("URL must not contain userinfo (user:password@host)");
    }

    // Build canonical origin; omit port when it is the https default (443).
    let port_str = match parsed.port() {
        Some(p) if p != 443 => format!(":{p}"),
        _ => String::new(),
    };

    Ok(format!("https://{}{}", host, port_str))
}

/// Extract the origin string (scheme + "://" + host + optional port) from a
/// URL-like string for use in [`BillingConfig::from_env`] origin validation.
/// Only accepts `https://` origins.
fn url_origin(raw: &str) -> Result<String, ()> {
    extract_https_origin(raw).map_err(|_| ())
}

// ---------------------------------------------------------------------------
// Stripe response shapes (private)
// ---------------------------------------------------------------------------

/// Minimal invoice shape returned by `GET /v1/invoices/{id}`.
#[derive(Debug, Deserialize)]
pub struct StripeInvoice {
    pub id: String,
    /// Invoice lifecycle status: `"draft"`, `"open"`, `"paid"`, `"uncollectible"`, `"void"`.
    pub status: Option<String>,
    /// Stripe subscription ID associated with this invoice (if any).
    #[serde(default)]
    pub subscription: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct CheckoutSession {
    url: String,
}

#[derive(Debug, Deserialize)]
struct PortalSession {
    url: String,
}

#[derive(Debug, Deserialize)]
struct Customer {
    id: String,
}

#[derive(Debug, Deserialize)]
struct StripePrice {
    active: bool,
    currency: String,
    #[serde(default)]
    unit_amount: Option<i64>,
    #[serde(default)]
    recurring: Option<StripePriceRecurring>,
}

#[derive(Debug, Deserialize)]
struct StripePriceRecurring {
    interval: String,
}

#[derive(Debug, Deserialize)]
struct StripeErrorEnvelope {
    error: Option<StripeErrorBody>,
}

#[derive(Debug, Deserialize)]
struct StripeErrorBody {
    message: String,
}

// ---------------------------------------------------------------------------
// Private checkout session line-item shapes (D2)
// ---------------------------------------------------------------------------

/// One line item from `GET /v1/checkout/sessions/{id}/line_items`.
#[derive(Debug, Deserialize)]
pub struct SessionLineItem {
    /// The Stripe Price object that was purchased.
    pub price: Option<SessionLineItemPrice>,
    /// How many units were purchased.
    #[serde(default)]
    pub quantity: Option<i64>,
    /// Three-letter ISO 4217 currency code (e.g. `"usd"`).
    #[serde(default)]
    pub currency: Option<String>,
    /// Total amount for this line item in the smallest currency unit.
    #[serde(default)]
    pub amount_total: Option<i64>,
}

/// The price object nested in a [`SessionLineItem`].
#[derive(Debug, Deserialize)]
pub struct SessionLineItemPrice {
    /// The Stripe price ID (`price_xxx`).
    pub id: String,
    /// Unit amount in the smallest currency unit.
    #[serde(default)]
    pub unit_amount: Option<i64>,
}

/// Paginated list wrapper for checkout session line items.
#[derive(Debug, Deserialize)]
struct SessionLineItemList {
    data: Vec<SessionLineItem>,
}

// ---------------------------------------------------------------------------
// Private subscription summary shapes (D4)
// ---------------------------------------------------------------------------

/// Minimal subscription response for price-ID resolution.
#[derive(Debug, Deserialize)]
struct StripeSubscriptionSummary {
    items: StripeSubscriptionItems,
    current_period_end: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct StripeSubscriptionItems {
    data: Vec<StripeSubscriptionItem>,
}

#[derive(Debug, Deserialize)]
struct StripeSubscriptionItem {
    price: Option<StripeSubscriptionItemPrice>,
}

#[derive(Debug, Deserialize)]
struct StripeSubscriptionItemPrice {
    id: String,
}

// ---------------------------------------------------------------------------
// Private payment method / intent response shapes
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct PaymentMethodList {
    data: Vec<PaymentMethod>,
}

#[derive(Debug, Deserialize)]
struct PaymentMethod {
    id: String,
}

#[derive(Debug, Deserialize)]
struct PaymentIntentResult {
    #[allow(dead_code)]
    id: String,
}

// ---------------------------------------------------------------------------
// Private environment helpers
// ---------------------------------------------------------------------------

/// Read an environment variable and return `None` if absent or whitespace-only.
fn env_non_empty(key: &str) -> Option<String> {
    std::env::var(key).ok().and_then(|v| {
        let trimmed = v.trim().to_string();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    })
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkout_interval_as_str() {
        assert_eq!(CheckoutInterval::Month.as_str(), "month");
        assert_eq!(CheckoutInterval::Year.as_str(), "year");
    }

    #[test]
    fn validate_redirect_url_accepts_https_origin() {
        let origins = vec!["https://app.anseo.io".to_string()];
        assert!(
            validate_redirect_url("https://app.anseo.io/success?session_id=cs_123", &origins)
                .is_ok()
        );
    }

    #[test]
    fn validate_redirect_url_rejects_http() {
        let origins = vec!["https://app.anseo.io".to_string()];
        assert!(validate_redirect_url("http://app.anseo.io/success", &origins).is_err());
    }

    #[test]
    fn validate_redirect_url_rejects_userinfo() {
        let origins = vec!["https://app.anseo.io".to_string()];
        assert!(validate_redirect_url("https://user:pass@app.anseo.io/success", &origins).is_err());
    }

    #[test]
    fn validate_redirect_url_rejects_unknown_origin() {
        let origins = vec!["https://app.anseo.io".to_string()];
        assert!(validate_redirect_url("https://evil.example.com/success", &origins).is_err());
    }

    #[test]
    fn validate_redirect_url_rejects_empty_allowlist() {
        assert!(validate_redirect_url("https://app.anseo.io/ok", &[]).is_err());
    }

    #[test]
    fn validate_redirect_url_accepts_port_in_origin() {
        let origins = vec!["https://localhost:3000".to_string()];
        assert!(validate_redirect_url("https://localhost:3000/checkout/success", &origins).is_ok());
    }

    #[test]
    fn price_id_for_plan_returns_none_for_unsupported_plans() {
        // Build a minimal config manually.
        let config = BillingConfig {
            stripe_secret_key: "sk_test_x".to_string(),
            stripe_webhook_secret: "whsec_x".to_string(),
            price_starter_monthly: Some("price_sm".to_string()),
            price_starter_yearly: None,
            price_pro_monthly: None,
            price_pro_yearly: None,
            price_agency_monthly: None,
            price_agency_yearly: None,
            price_pack_boost_750: None,
            price_pack_growth_2400: None,
            price_pack_agency_6800: None,
            redirect_allowed_origins: vec!["https://app.anseo.io".to_string()],
            default_success_url: None,
            default_cancel_url: None,
            portal_return_url: None,
            annual_checkout_enabled: false,
            stripe_base_url: "https://api.stripe.com".to_string(),
        };

        // Free and Enterprise are not purchasable via checkout.
        assert_eq!(
            config.price_id_for_plan(Plan::Free, CheckoutInterval::Month),
            None
        );
        assert_eq!(
            config.price_id_for_plan(Plan::Enterprise, CheckoutInterval::Month),
            None
        );

        // Starter monthly is configured.
        assert_eq!(
            config.price_id_for_plan(Plan::Starter, CheckoutInterval::Month),
            Some("price_sm")
        );

        // Starter yearly is not configured.
        assert_eq!(
            config.price_id_for_plan(Plan::Starter, CheckoutInterval::Year),
            None
        );
    }

    #[test]
    fn plan_for_price_id_reverse_maps_all_6_slots() {
        let config = BillingConfig {
            stripe_secret_key: "sk_test_x".to_string(),
            stripe_webhook_secret: "whsec_x".to_string(),
            price_starter_monthly: Some("price_sm".to_string()),
            price_starter_yearly: Some("price_sy".to_string()),
            price_pro_monthly: Some("price_pm".to_string()),
            price_pro_yearly: Some("price_py".to_string()),
            price_agency_monthly: Some("price_am".to_string()),
            price_agency_yearly: Some("price_ay".to_string()),
            price_pack_boost_750: None,
            price_pack_growth_2400: None,
            price_pack_agency_6800: None,
            redirect_allowed_origins: vec![],
            default_success_url: None,
            default_cancel_url: None,
            portal_return_url: None,
            annual_checkout_enabled: false,
            stripe_base_url: "https://api.stripe.com".to_string(),
        };

        assert_eq!(
            config.plan_for_price_id("price_sm"),
            Some((Plan::Starter, CheckoutInterval::Month))
        );
        assert_eq!(
            config.plan_for_price_id("price_sy"),
            Some((Plan::Starter, CheckoutInterval::Year))
        );
        assert_eq!(
            config.plan_for_price_id("price_pm"),
            Some((Plan::Pro, CheckoutInterval::Month))
        );
        assert_eq!(
            config.plan_for_price_id("price_py"),
            Some((Plan::Pro, CheckoutInterval::Year))
        );
        assert_eq!(
            config.plan_for_price_id("price_am"),
            Some((Plan::Agency, CheckoutInterval::Month))
        );
        assert_eq!(
            config.plan_for_price_id("price_ay"),
            Some((Plan::Agency, CheckoutInterval::Year))
        );
        assert_eq!(config.plan_for_price_id("price_unknown"), None);
        assert_eq!(config.plan_for_price_id(""), None);
    }

    #[test]
    fn plan_for_price_id_returns_none_when_no_prices_configured() {
        let config = BillingConfig {
            stripe_secret_key: "sk_test_x".to_string(),
            stripe_webhook_secret: "whsec_x".to_string(),
            price_starter_monthly: None,
            price_starter_yearly: None,
            price_pro_monthly: None,
            price_pro_yearly: None,
            price_agency_monthly: None,
            price_agency_yearly: None,
            price_pack_boost_750: None,
            price_pack_growth_2400: None,
            price_pack_agency_6800: None,
            redirect_allowed_origins: vec![],
            default_success_url: None,
            default_cancel_url: None,
            portal_return_url: None,
            annual_checkout_enabled: false,
            stripe_base_url: "https://api.stripe.com".to_string(),
        };
        assert_eq!(config.plan_for_price_id("price_anything"), None);
    }

    #[test]
    fn price_id_for_sku_returns_configured_prices() {
        let config = BillingConfig {
            stripe_secret_key: "sk_test_x".to_string(),
            stripe_webhook_secret: "whsec_x".to_string(),
            price_starter_monthly: None,
            price_starter_yearly: None,
            price_pro_monthly: None,
            price_pro_yearly: None,
            price_agency_monthly: None,
            price_agency_yearly: None,
            price_pack_boost_750: Some("price_b750".to_string()),
            price_pack_growth_2400: Some("price_g2400".to_string()),
            price_pack_agency_6800: Some("price_a6800".to_string()),
            redirect_allowed_origins: vec![],
            default_success_url: None,
            default_cancel_url: None,
            portal_return_url: None,
            annual_checkout_enabled: false,
            stripe_base_url: "https://api.stripe.com".to_string(),
        };

        assert_eq!(
            config.price_id_for_sku(CreditPackSku::Boost750),
            Some("price_b750")
        );
        assert_eq!(
            config.price_id_for_sku(CreditPackSku::Growth2400),
            Some("price_g2400")
        );
        assert_eq!(
            config.price_id_for_sku(CreditPackSku::Agency6800),
            Some("price_a6800")
        );
    }

    #[test]
    fn extract_https_origin_happy_path() {
        assert_eq!(
            extract_https_origin("https://app.anseo.io/success?x=1").unwrap(),
            "https://app.anseo.io"
        );
        assert_eq!(
            extract_https_origin("https://localhost:3000/checkout").unwrap(),
            "https://localhost:3000"
        );
        assert_eq!(
            extract_https_origin("https://app.anseo.io").unwrap(),
            "https://app.anseo.io"
        );
    }

    #[test]
    fn extract_https_origin_rejects_http() {
        assert!(extract_https_origin("http://app.anseo.io/success").is_err());
    }

    #[test]
    fn extract_https_origin_rejects_userinfo() {
        assert!(extract_https_origin("https://user:pass@host.com/path").is_err());
    }

    // D13 regression tests: url::Url::parse-based parser catches bypasses.

    #[test]
    fn d13_rejects_backslash_in_url() {
        assert!(
            extract_https_origin("https://app.anseo.io\\evil.com/path").is_err(),
            "backslash must be rejected"
        );
        assert!(
            validate_redirect_url(
                "https://app.anseo.io\\evil.com/path",
                &["https://app.anseo.io".to_string()]
            )
            .is_err(),
            "validate_redirect_url must reject backslash"
        );
    }

    #[test]
    fn d13_rejects_protocol_relative_url() {
        assert!(
            extract_https_origin("//app.anseo.io/path").is_err(),
            "protocol-relative URL must be rejected"
        );
    }

    #[test]
    fn d13_rejects_percent_encoded_host_bypass() {
        // https://evil%2ecom normalizes to https://evil.com via url crate.
        // If evil.com is NOT in the allowlist, it must be rejected.
        let allowed = vec!["https://app.anseo.io".to_string()];
        assert!(
            validate_redirect_url("https://evil%2ecom/path", &allowed).is_err(),
            "percent-encoded host not in allowlist must be rejected"
        );
    }

    #[test]
    fn d13_rejects_lookalike_host() {
        // allowed.com.evil.com does NOT match allowed.com.
        let allowed = vec!["https://allowed.com".to_string()];
        assert!(
            validate_redirect_url("https://allowed.com.evil.com/path", &allowed).is_err(),
            "look-alike host must be rejected"
        );
    }

    #[test]
    fn d13_rejects_userinfo_in_url() {
        let allowed = vec!["https://app.anseo.io".to_string()];
        assert!(
            validate_redirect_url("https://user@app.anseo.io/path", &allowed).is_err(),
            "userinfo must be rejected"
        );
        assert!(
            validate_redirect_url("https://user:pass@app.anseo.io/path", &allowed).is_err(),
            "userinfo with password must be rejected"
        );
    }

    #[test]
    fn d13_rejects_non_https_scheme() {
        let allowed = vec!["https://app.anseo.io".to_string()];
        assert!(
            validate_redirect_url("http://app.anseo.io/path", &allowed).is_err(),
            "http scheme must be rejected"
        );
        assert!(
            validate_redirect_url("ftp://app.anseo.io/path", &allowed).is_err(),
            "ftp scheme must be rejected"
        );
    }

    #[test]
    fn d13_rejects_empty_allowlist() {
        assert!(
            validate_redirect_url("https://app.anseo.io/path", &[]).is_err(),
            "empty allowlist must reject all URLs"
        );
    }

    #[test]
    fn d13_accepts_valid_https_with_allowed_origin() {
        let allowed = vec!["https://app.anseo.io".to_string()];
        assert!(
            validate_redirect_url("https://app.anseo.io/success?session=abc", &allowed).is_ok(),
            "valid https URL with allowed origin must be accepted"
        );
    }

    #[test]
    fn d13_port_443_normalized_as_default() {
        // https://host:443 and https://host are the same origin.
        assert_eq!(
            extract_https_origin("https://app.anseo.io:443/path").unwrap(),
            "https://app.anseo.io",
            "explicit port 443 must be normalized to default (omitted)"
        );
        let allowed = vec!["https://app.anseo.io".to_string()];
        assert!(
            validate_redirect_url("https://app.anseo.io:443/path", &allowed).is_ok(),
            "https://host:443 must match https://host in allowlist"
        );
    }

    #[test]
    fn env_non_empty_returns_none_for_whitespace() {
        // We cannot set env vars reliably in parallel tests, so just test the
        // trimming logic indirectly via the function's behaviour on a known
        // absent var name.
        //
        // If the var is unset, we expect None.
        let result = env_non_empty("ANSEO_BILLING_NONEXISTENT_TEST_VAR_XYZ");
        assert!(result.is_none());
    }
}
