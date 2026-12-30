//! OpenGEO storage layer: SQLx pool, forward-only migrations, and Phase 1
//! repositories.
//!
//! # Migrations
//!
//! Migrations live in `crates/storage/migrations/` as
//! `<YYYYMMDDHHMMSS>_<name>.sql` files and are forward-only (architecture
//! decision D-2). Apply them at runtime via [`Storage::migrate`], or via the
//! `sqlx` CLI:
//!
//! ```text
//! DATABASE_URL=postgres://anseo:anseo@localhost:5432/anseo_test \
//!   sqlx migrate run --source crates/storage/migrations
//! ```
//!
//! # Compile-time-checked queries
//!
//! Repositories use `sqlx::query!` / `sqlx::query_as!`, which validate SQL
//! against the live `DATABASE_URL` at compile time. To build offline (no DB
//! available), the `.sqlx/` query cache must be present. Regenerate it after
//! migrations change:
//!
//! ```text
//! DATABASE_URL=... cargo sqlx prepare --workspace -- --tests
//! ```
//!
//! Commit the resulting `.sqlx/` directory.
//!
//! # Integration testing
//!
//! Tests that touch Postgres use `#[sqlx::test]` against an ephemeral schema
//! that sqlx creates and drops per test (architecture L604). See
//! `crates/storage/tests/migration.rs` for the Story 1.3 smoke test.

pub mod error;
pub mod key_scope;
pub mod models;
pub mod repositories;
pub mod tenant;

use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

pub use error::Error;
pub use tenant::TenantPool;

static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

pub struct Storage {
    pool: PgPool,
}

impl Storage {
    /// Open a connection pool against `url`. The pool size is conservative
    /// (max 20 connections) — Phase 1 deployments are localhost-first and the
    /// API + worker share the pool.
    pub async fn connect(url: &str) -> Result<Self, Error> {
        let pool = PgPoolOptions::new()
            .max_connections(20)
            .connect(url)
            .await?;
        Ok(Self { pool })
    }

    /// Construct a `Storage` from an existing `PgPool`. Useful in
    /// `#[sqlx::test]` bodies where sqlx hands the test a pre-built pool.
    pub fn from_pool(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Apply every embedded migration in forward order. Idempotent: previously
    /// applied migrations are skipped via the `_sqlx_migrations` table.
    pub async fn migrate(&self) -> Result<(), Error> {
        MIGRATOR.run(&self.pool).await?;
        Ok(())
    }

    /// [`Self::migrate`], except that a database already holding exactly the
    /// embedded migrations is left alone. The migrator issues DDL even when it
    /// has nothing to apply, which a restricted runtime role may not do
    /// (Story 66.1).
    pub async fn migrate_if_pending(&self) -> Result<(), Error> {
        if self.is_migrated().await? {
            return Ok(());
        }
        self.migrate().await
    }

    /// Embedded migrations the ledger does not record as applied, as
    /// `<version> <description>` (Story 70.5).
    pub async fn pending_migrations(&self) -> Result<Vec<String>, Error> {
        let recorded: bool =
            sqlx::query_scalar("SELECT to_regclass('_sqlx_migrations') IS NOT NULL")
                .fetch_one(&self.pool)
                .await?;
        let applied: Vec<i64> = if recorded {
            sqlx::query_scalar("SELECT version FROM _sqlx_migrations WHERE success")
                .fetch_all(&self.pool)
                .await?
        } else {
            Vec::new()
        };
        Ok(MIGRATOR
            .iter()
            .filter(|m| !applied.contains(&m.version))
            .map(|m| format!("{} {}", m.version, m.description))
            .collect())
    }

    async fn is_migrated(&self) -> Result<bool, Error> {
        let recorded: bool =
            sqlx::query_scalar("SELECT to_regclass('_sqlx_migrations') IS NOT NULL")
                .fetch_one(&self.pool)
                .await?;
        if !recorded {
            return Ok(false);
        }
        let applied: Vec<(i64, Vec<u8>, bool)> = sqlx::query_as(
            "SELECT version, checksum, success FROM _sqlx_migrations ORDER BY version",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut embedded: Vec<(i64, Vec<u8>, bool)> = MIGRATOR
            .iter()
            .map(|m| (m.version, m.checksum.to_vec(), true))
            .collect();
        embedded.sort();
        Ok(applied == embedded)
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Begin a transaction scoped to `org_id` (sets `app.org` GUC transaction-locally).
    /// Used by API handlers that need to run RLS-gated mutations outside the storage crate.
    pub async fn begin_in_org(
        &self,
        org_id: Uuid,
    ) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
        repositories::org_scope::begin_in_org(self.tenant_pool(), org_id).await
    }

    /// The pool handle that applies the request's tenant scope (Story 66.1).
    pub fn tenant_pool(&self) -> TenantPool<'_> {
        TenantPool::from(&self.pool)
    }

    /// Story 66.1 — external identity mapping and database role posture.
    pub fn identity(&self) -> repositories::identity::IdentityRepo<'_> {
        repositories::identity::IdentityRepo::new(&self.pool)
    }

    pub fn projects(&self) -> repositories::projects::ProjectRepo<'_> {
        repositories::projects::ProjectRepo::new(&self.pool)
    }

    pub fn orgs(&self) -> repositories::organizations::OrgsRepo<'_> {
        repositories::organizations::OrgsRepo::new(&self.pool)
    }

    pub fn org_entitlements(&self) -> repositories::org_entitlements::OrgEntitlementsRepo<'_> {
        repositories::org_entitlements::OrgEntitlementsRepo::new(&self.pool)
    }

    /// Story 60.1 — atomic run-credit ledger (balances, debits, refunds, Stripe idempotency).
    pub fn credits(&self) -> repositories::credits::CreditsRepo<'_> {
        repositories::credits::CreditsRepo::new(&self.pool)
    }

    /// Story 60.2 — Stripe billing lifecycle (customer binding, payment dedup,
    /// trial grants, top-up allocation lifecycle, subscription upsert, dunning).
    pub fn billing(&self) -> repositories::billing::BillingRepo<'_> {
        repositories::billing::BillingRepo::new(&self.pool)
    }

    /// Story 26.1 — actor-attributed append-only org management audit trail.
    pub fn org_audit(&self) -> repositories::org_audit::OrgAuditRepo<'_> {
        repositories::org_audit::OrgAuditRepo::new(&self.pool)
    }

    pub fn audit(&self) -> repositories::audit::AuditRepo<'_> {
        repositories::audit::AuditRepo::new(&self.pool)
    }

    pub fn prompts(&self) -> repositories::prompts::PromptRepo<'_> {
        repositories::prompts::PromptRepo::new(&self.pool)
    }

    pub fn prompt_runs(&self) -> repositories::prompt_runs::PromptRunRepo<'_> {
        repositories::prompt_runs::PromptRunRepo::new(&self.pool)
    }

    pub fn mentions(&self) -> repositories::mentions::MentionRepo<'_> {
        repositories::mentions::MentionRepo::new(&self.pool)
    }

    pub fn citations(&self) -> repositories::citations::CitationRepo<'_> {
        repositories::citations::CitationRepo::new(&self.pool)
    }

    /// Epic 34 — OSS claim + ground-truth storage. Premium evaluation lives in
    /// the commercial hallucination crate and depends on this surface, not the
    /// other way around.
    pub fn brand_accuracy(&self) -> repositories::brand_accuracy::BrandAccuracyRepo<'_> {
        repositories::brand_accuracy::BrandAccuracyRepo::new(&self.pool)
    }

    pub fn api_keys(&self) -> repositories::api_keys::ApiKeyRepo<'_> {
        repositories::api_keys::ApiKeyRepo::new(&self.pool)
    }

    /// Epic 40 / Story 40.4 — anonymous ingest contribution outbox. Stores the
    /// envelope-sealed benchmark payload for opt-in ingest requests so the
    /// durable benchmark path matches native runs.
    pub fn anonymous_contributions(
        &self,
    ) -> repositories::anonymous_contributions::AnonymousContributionRepo<'_> {
        repositories::anonymous_contributions::AnonymousContributionRepo::new(&self.pool)
    }

    pub fn webhook_deliveries(&self) -> repositories::webhook_deliveries::WebhookDeliveryRepo<'_> {
        repositories::webhook_deliveries::WebhookDeliveryRepo::new(&self.pool)
    }

    pub fn webhooks(&self) -> repositories::webhooks::WebhookRepo<'_> {
        repositories::webhooks::WebhookRepo::new(&self.pool)
    }

    pub fn benchmark_consent(&self) -> repositories::benchmark_consent::BenchmarkConsentRepo<'_> {
        repositories::benchmark_consent::BenchmarkConsentRepo::new(&self.pool)
    }

    /// Story 49.0 (D2) — OSS-owned terms-finalize gate config (source of truth
    /// for the terms-finalized toggle / active terms version / density floor).
    pub fn benchmark_gate(&self) -> repositories::benchmark_gate::BenchmarkGateRepo<'_> {
        repositories::benchmark_gate::BenchmarkGateRepo::new(&self.pool)
    }

    /// Story 0.12 — Epic 17 GEO Recommendations substrate. No callers
    /// yet; Epic 17 stories wire up the recommender producers.
    pub fn recommendations(&self) -> repositories::recommendations::RecommendationsRepo<'_> {
        repositories::recommendations::RecommendationsRepo::new(&self.pool)
    }

    /// Story 0.12 — Epic 19 Plugin SDK install/uninstall audit log.
    pub fn plugin_installs(&self) -> repositories::plugin_installs::PluginInstallsRepo<'_> {
        repositories::plugin_installs::PluginInstallsRepo::new(&self.pool)
    }

    /// Story 31-3 — per-run provenance / lifecycle-step audit log. Written by
    /// the orchestrator write path (`persist_records`), read by
    /// `GET /runs/:id/provenance`.
    pub fn run_provenance(&self) -> repositories::run_provenance::RunProvenanceRepo<'_> {
        repositories::run_provenance::RunProvenanceRepo::new(&self.pool)
    }

    /// Epic 43 — Entity registry (domain → display-name + claim state).
    /// Also exposes dedup-review-queue operations (Story 43.3).
    pub fn entities(&self) -> repositories::entities::EntityRepo<'_> {
        repositories::entities::EntityRepo::new(&self.pool)
    }

    /// Epic 43 / Story 43.6 — Full disputes lifecycle (corrections,
    /// claim-conflict adjudication, GDPR Art.21, change-of-control, removal).
    pub fn disputes(&self) -> repositories::disputes::DisputeRepo<'_> {
        repositories::disputes::DisputeRepo::new(&self.pool)
    }

    /// Epic 43 / Story 43.2 — Domain-ownership verification (DNS-TXT challenge
    /// minting, single-use consume, rate-limit window, revocation scan).
    pub fn verification(&self) -> repositories::verification::VerificationRepo<'_> {
        repositories::verification::VerificationRepo::new(&self.pool)
    }

    /// Epic 44 / Story 44.2 — Identified-contribution persistence + server-side
    /// brand resolution (verification_token → verified domain → registry FK).
    pub fn contributions(&self) -> repositories::contributions::ContributionRepo<'_> {
        repositories::contributions::ContributionRepo::new(&self.pool)
    }

    /// Epic 47 / Story 47.1 — Privacy-safe public site-event ingest (no PII),
    /// nightly rollups, and 30-day raw retention.
    pub fn site_events(&self) -> repositories::site_events::SiteEventRepo<'_> {
        repositories::site_events::SiteEventRepo::new(&self.pool)
    }

    /// Story 25.1 — per-org branding (logo URL + accent color).
    pub fn org_branding(&self) -> repositories::org_branding::OrgBrandingRepo<'_> {
        repositories::org_branding::OrgBrandingRepo::new(&self.pool)
    }

    /// Story 24.4 — dunning state machine (grace / suspend / pending_delete).
    pub fn org_dunning(&self) -> repositories::org_dunning::OrgDunningRepo<'_> {
        repositories::org_dunning::OrgDunningRepo::new(&self.pool)
    }

    /// Story 27.1 — idempotent org provisioning saga (signup → email verify → trial).
    pub fn provisioning_sagas(&self) -> repositories::provisioning_saga::ProvisioningSagaRepo<'_> {
        repositories::provisioning_saga::ProvisioningSagaRepo::new(&self.pool)
    }

    pub fn notifications(&self) -> repositories::notifications::NotificationsRepo<'_> {
        repositories::notifications::NotificationsRepo::new(&self.pool)
    }

    /// Story 27.5 — per-brand cost attribution ([p4-cost-1]).
    pub fn cost(&self) -> repositories::cost::CostRepo<'_> {
        repositories::cost::CostRepo::new(&self.pool)
    }

    /// Story 27.6 — governed admin impersonation grants.
    pub fn impersonation(&self) -> repositories::impersonation::ImpersonationRepo<'_> {
        repositories::impersonation::ImpersonationRepo::new(&self.pool)
    }

    pub fn dsar(&self) -> repositories::dsar::DsarRepo<'_> {
        repositories::dsar::DsarRepo::new(&self.pool)
    }

    pub fn offboarding(&self) -> repositories::offboarding::OffboardingRepo<'_> {
        repositories::offboarding::OffboardingRepo::new(&self.pool)
    }

    /// Story 21.2 — per-org OIDC SSO connector config store ([mock-OK]).
    pub fn oidc_sso(&self) -> repositories::oidc_sso::OidcSsoRepo<'_> {
        repositories::oidc_sso::OidcSsoRepo::new(&self.pool)
    }

    /// Story 69.2 — Citation Intelligence custom dashboards, widgets, and share links.
    pub fn dashboards(&self) -> repositories::dashboards::DashboardsRepo<'_> {
        repositories::dashboards::DashboardsRepo::new(&self.pool)
    }

    /// Story 69.1 — Analytics Agent fair-use counters and BYOK endpoint.
    pub fn analytics_agent(&self) -> repositories::analytics_agent::AnalyticsAgentRepo<'_> {
        repositories::analytics_agent::AnalyticsAgentRepo::new(&self.pool)
    }

    /// Story 60.3 — Encrypted BYO provider API key vault.  Keys are AES-256-GCM
    /// encrypted at rest; the master key is sourced from `ANSEO_PROVIDER_KEY_MASTER_KEY`.
    pub fn org_provider_keys(&self) -> repositories::org_provider_keys::OrgProviderKeysRepo<'_> {
        repositories::org_provider_keys::OrgProviderKeysRepo::new(&self.pool)
    }
}
