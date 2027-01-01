//! Anseo API surface — read-only endpoints powering the local Dashboard
//! (FR-17..FR-20). Phase 1 keeps the API tightly scoped to what `apps/web`
//! consumes; the public REST surface (Phase 2) builds on these handlers.

pub mod analytics_agent;
pub mod auth_provider;
pub mod billing_gate;
pub mod boot;
pub mod color_validator;
pub mod dashboards;
pub mod extension;
pub mod extractors;
pub mod key_limit;
pub mod middleware;
pub mod project_config;
pub mod provisioning;
pub mod recipe_access;
pub mod routes;
pub mod setup_probe;

use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;

use anseo_billing::{plan_inclusions, Plan};
use anseo_core::access::{AccessPolicy, AllowAll, CallerContext, CallerResolver, NoCaller};
use anseo_core::entitlements::{EntitlementDecision, Entitlements};
use anseo_core::hallucination::{HallucinationEvaluator, NoopEvaluator};
use anseo_core::{Config, ProjectId};
use anseo_providers::ProviderRegistry;
use anseo_scheduler::events::LifecycleEvent;
use anseo_storage::Storage;
use axum::http::Method;
use axum::Router;
use tokio::sync::{broadcast, RwLock};
use tower_http::cors::{Any, CorsLayer};
use ulid::Ulid;

pub use crate::auth_provider::AuthProvider;
use crate::extension::merge_family;
pub use crate::extension::{ApiExtension, LegacyProSurface, LEGACY_PRO_ROUTE_FAMILIES};
use crate::routes::serve_status::ServeInfo;
use crate::routes::setup::InstallState;

use crate::middleware::auth::{require_api_key, require_operator_key};
use crate::middleware::geo_gate::geo_gate_middleware;
use crate::middleware::rate_limit::RateLimitStore;
use crate::middleware::workos_auth::{require_tenant_auth, AccessTokenVerifier};

/// Plan-based entitlements: the transitional default for `AppState.entitlements`.
///
/// Consults `org_entitlements` and `anseo_billing::plan_inclusions` to decide
/// whether a feature slug is available to the caller's org. Reproduces today's
/// billing-based behaviour exactly until story 57.14 swaps in `OssEntitlements`.
///
/// Feature slug → billing field mapping:
///   - `"org.white_label"` → `PlanInclusions::branding_enabled`
///   - all other slugs   → `Granted` (unknown slugs are forward-compatible)
struct PlanEntitlements {
    storage: Arc<Storage>,
}

impl PlanEntitlements {
    fn new(storage: Arc<Storage>) -> Self {
        Self { storage }
    }
}

#[async_trait::async_trait]
impl Entitlements for PlanEntitlements {
    fn kind(&self) -> &'static str {
        "plan"
    }

    async fn check(&self, ctx: &CallerContext, feature: &str) -> EntitlementDecision {
        let entitlement = match self.storage.org_entitlements().get(ctx.org_id).await {
            Ok(e) => e,
            Err(e) => {
                return EntitlementDecision::Unavailable {
                    detail: e.to_string(),
                }
            }
        };
        let plan: Plan = entitlement
            .and_then(|e| e.plan.parse().ok())
            .unwrap_or(Plan::Free);

        let granted = match feature {
            "org.white_label" => plan_inclusions(plan).branding_enabled,
            _ => true,
        };

        if granted {
            EntitlementDecision::Granted
        } else {
            EntitlementDecision::UpgradeRequired
        }
    }
}

#[derive(Clone)]
pub struct AppState {
    pub storage: Arc<Storage>,
    /// The "current project" the dashboard is reading. Phase 1 single-project
    /// deployments derive this from the `anseo.yaml`'s brand name.
    pub project_id: ProjectId,
    /// Phase 2 ARCH-16 broadcast — the worker, webhook dispatcher, and
    /// notification channels each publish here; the SSE route subscribes
    /// per-client.
    pub events: broadcast::Sender<LifecycleEvent>,
    /// Project `Config` loaded at boot from `anseo.yaml`. Carries the
    /// prompt + provider declarations needed by the orchestrator's API-
    /// mode entry point in `routes::prompt_runs`. Optional so dev binds
    /// (where the YAML may be absent) still boot for the read-only
    /// surface; the write path returns a clear 503 if missing.
    pub config: Option<Arc<Config>>,
    /// Live `ProviderRegistry` constructed from configured secrets via
    /// `anseo_providers::registry::build_real_registry`. Providers
    /// without a secret are absent here; the orchestrator synthesises a
    /// `failed` record for them on dispatch.
    pub provider_registry: Option<Arc<ProviderRegistry>>,
    /// Boot-derived project wire name (`brand.name` from `anseo.yaml`).
    ///
    /// As of Epic 36 (Story 36.2) the `/v1/*` surface no longer pins to this
    /// value — `extractors::project::project_header_guard` performs real
    /// per-request resolution over the `projects` table (ADR-004 precedence)
    /// and stamps a `ProjectScope` into request extensions. This field now
    /// only serves the legacy single-project `/api/*` dashboard surface (which
    /// carries no project header) as the `EffectiveProject` fallback, plus
    /// boot-time seeding in `main`.
    pub configured_project: Arc<String>,
    /// Story 15.1 — in-memory progress map for `POST /v1/setup/clickhouse/install`.
    /// Keyed by the install `ulid` returned in the 202 response; populated by
    /// the background mock state machine in `routes::setup`. Lives in
    /// `AppState` so the SSE stream handler can find the same install across
    /// requests. The map is intentionally process-local — the install flow
    /// is operator-driven, not multi-instance.
    pub setup_install_state: Arc<RwLock<HashMap<Ulid, InstallState>>>,
    /// Story 37.1 — supervisor metadata injected by `anseo serve` when running
    /// the API and worker in the same process. `None` when the API binary is
    /// used standalone (the `/v1/serve/status` endpoint returns `mode:
    /// "standalone"` in that case).
    pub serve_info: Option<Arc<ServeInfo>>,
    /// Story 41.2 — runtime plugin load report, computed once at boot by
    /// `anseo_plugin_host::loader::scan_and_load`. Each installed plugin carries
    /// its activation status (`loaded | skipped | load_error`); `GET /v1/plugins`
    /// serves this verbatim and `anseo plugin list` renders the same data.
    pub loaded_plugins: Arc<Vec<anseo_plugin_host::loader::LoadedPlugin>>,
    /// Story 27.4 — per-org token-bucket rate limiter. Shared across all
    /// requests; keyed by org_id extracted from the path. Process-local
    /// (restarts reset all buckets) — acceptable for the current single-node
    /// deployment. Multi-node would need a shared store (e.g. Redis).
    pub rate_limit: RateLimitStore,
    /// Story 57.1 — brand-accuracy evaluator. Defaults to [`NoopEvaluator`]
    /// (every evaluation reports that a paid plan is required); a composing
    /// binary replaces it with [`AppState::with_hallucination`] before it
    /// builds the router.
    pub hallucination: Arc<dyn HallucinationEvaluator>,
    /// Story 57.2 — access policy seam. Defaults to [`AllowAll`] (lookup-free,
    /// every call allows without a role). Composed deployments replace it via
    /// [`AppState::with_policy`].
    pub policy: Arc<dyn AccessPolicy>,
    /// The default policy this state was built with. Hosted mode replaces
    /// `policy` only while it is still this one.
    default_policy: Arc<dyn AccessPolicy>,
    /// Story 57.2 — caller resolver seam. Defaults to [`NoCaller`] (always
    /// returns `Ok(None)` so no [`anseo_core::access::CallerContext`] is ever
    /// inserted). Composed deployments replace it via
    /// [`AppState::with_caller_resolver`].
    pub caller_resolver: Arc<dyn CallerResolver>,
    /// Story 57.3 — plan-feature gate seam. Defaults to [`PlanEntitlements`]
    /// (billing-backed, reproduces today's behaviour). Composed deployments
    /// replace it via [`AppState::with_entitlements`].
    pub entitlements: Arc<dyn Entitlements>,
    /// Optional secret-store override for setup API-key handlers. Defaults to
    /// `None`, which uses [`anseo_core::default_chain`] on every call.
    pub secret_store: Option<Arc<dyn anseo_core::SecretStore>>,
    /// Story 60.2 — Stripe billing client for Checkout, portal, and customer
    /// management. `None` when STRIPE_SECRET_KEY is not configured (handlers
    /// return 503 when unset).
    pub billing_client: Option<Arc<anseo_billing::BillingClient>>,
    /// Story 60.3 — pre-flight credit gate for hosted LLM runs. Wired
    /// unconditionally in production boot (optional BYO cipher sourced from
    /// `ANSEO_PROVIDER_KEY_MASTER_KEY`); `None` in self-host / OSS mode.
    /// Handlers that call the orchestrator for hosted orgs must gate on this
    /// field — if `OrgContext` is present but the gate is `None`, the run is
    /// rejected (fail-closed).
    pub credit_gate: Option<Arc<dyn anseo_providers::PreFlightHook>>,
    /// Story 69.1 — Analytics Agent configuration. Unconfigured by default:
    /// `/analytics/ask` answers 503 while governed recipes keep working.
    pub analytics_agent: Arc<analytics_agent::AnalyticsAgentConfig>,
    /// Render limits of the public dashboard share route (Story 69.2).
    pub share_rate_limit: dashboards::share_limit::ShareRateLimiter,
    /// Story 66.1 — `ANSEO_AUTH_PROVIDER`; legacy unless a WorkOS deployment.
    pub auth_provider: AuthProvider,
    /// Story 66.1 — verifies AuthKit access tokens. `None` disables them.
    pub workos: Option<Arc<dyn AccessTokenVerifier>>,
    /// Story 66.1 — why `/healthz` must report not-ready, if it must.
    pub readiness_failure: Option<&'static str>,
    /// Story 66.6 — self-serve workspace provisioning. Disabled by default.
    #[cfg(feature = "workos")]
    pub provisioning: provisioning::Provisioning,
    /// Story 66.3 — WorkOS webhook receiver. `None` (no
    /// `WORKOS_WEBHOOK_SECRET`) answers 503.
    pub workos_webhooks: Option<Arc<routes::workos_webhooks::WorkOsWebhookConfig>>,
    /// Story 66.3 — hosted transactional email. `None` sends nothing.
    pub mailer: Option<Arc<anseo_comms::transactional::Mailer>>,
}

impl AppState {
    /// Build the state from the fields every deployment supplies. Every other
    /// field starts at its default and is set with the matching `with_*`
    /// method: no config, no provider registry, an empty setup-install map,
    /// no serve metadata, no loaded plugins, a fresh rate limiter and the
    /// [`NoopEvaluator`].
    ///
    /// This is the only place an `AppState` is assembled field by field, so a
    /// new field touches one constructor instead of every test fixture.
    pub fn new(
        storage: Arc<Storage>,
        project_id: ProjectId,
        events: broadcast::Sender<LifecycleEvent>,
        configured_project: Arc<String>,
    ) -> Self {
        let plan_entitlements = Arc::new(PlanEntitlements::new(storage.clone()));
        let default_policy: Arc<dyn AccessPolicy> = Arc::new(AllowAll);
        Self {
            storage,
            project_id,
            events,
            config: None,
            provider_registry: None,
            configured_project,
            setup_install_state: Arc::new(RwLock::new(HashMap::new())),
            serve_info: None,
            loaded_plugins: Arc::new(Vec::new()),
            rate_limit: RateLimitStore::new(),
            hallucination: Arc::new(NoopEvaluator),
            policy: default_policy.clone(),
            default_policy,
            caller_resolver: Arc::new(NoCaller),
            entitlements: plan_entitlements,
            secret_store: None,
            billing_client: None,
            credit_gate: None,
            analytics_agent: Arc::default(),
            share_rate_limit: Default::default(),
            auth_provider: AuthProvider::Legacy,
            workos: None,
            readiness_failure: None,
            #[cfg(feature = "workos")]
            provisioning: Default::default(),
            workos_webhooks: None,
            mailer: None,
        }
    }

    /// Select the authentication provider (default [`AuthProvider::Legacy`]).
    ///
    /// The WorkOS provider replaces the default [`AllowAll`] policy with
    /// [`middleware::hosted_policy::HostedPolicy`], so that roles and brand
    /// access are checked. A policy a deployment installed is left untouched.
    pub fn with_auth_provider(mut self, provider: AuthProvider) -> Self {
        self.auth_provider = provider;
        if provider.is_workos() && Arc::ptr_eq(&self.policy, &self.default_policy) {
            self.policy = Arc::new(middleware::hosted_policy::HostedPolicy::new(
                self.storage.clone(),
            ));
        }
        self
    }

    /// Whether the caller may access the brand. A hosted API key is held to
    /// its own project before the access policy is asked, so no policy can
    /// widen it.
    pub async fn brand_access(
        &self,
        ctx: &CallerContext,
        brand_id: uuid::Uuid,
    ) -> anseo_core::access::Decision {
        if self.auth_provider.is_workos() && ctx.operator_id.is_none() {
            let bound =
                middleware::hosted_policy::key_brand_access(&self.storage, ctx, brand_id).await;
            if !matches!(bound, anseo_core::access::Decision::Allow { .. }) {
                return bound;
            }
        }
        self.policy.can_access_brand(ctx, brand_id).await
    }

    /// Accept WorkOS access tokens on the tenant surface and select the WorkOS
    /// provider. Membership, role capabilities and, for `operator` and
    /// `viewer`, brand grants are checked per request.
    /// [`AppState::with_policy`] can narrow them further.
    pub fn with_workos(mut self, verifier: Arc<dyn AccessTokenVerifier>) -> Self {
        self.workos = Some(verifier);
        self.with_auth_provider(AuthProvider::Workos)
    }

    /// Enable self-serve workspace provisioning (Story 66.6). It only takes
    /// effect under the WorkOS provider.
    #[cfg(feature = "workos")]
    pub fn with_provisioning(mut self, provisioning: provisioning::Provisioning) -> Self {
        self.provisioning = provisioning;
        self
    }

    /// Accept signed WorkOS webhooks (Story 66.3).
    pub fn with_workos_webhooks(
        mut self,
        config: Option<Arc<routes::workos_webhooks::WorkOsWebhookConfig>>,
    ) -> Self {
        self.workos_webhooks = config;
        self
    }

    /// Set the transactional mailer (Story 66.3).
    pub fn with_mailer(mut self, mailer: Option<Arc<anseo_comms::transactional::Mailer>>) -> Self {
        self.mailer = mailer;
        self
    }

    /// Set the project `Config` loaded from `anseo.yaml`.
    pub fn with_config(mut self, config: Option<Arc<Config>>) -> Self {
        self.config = config;
        self
    }

    /// Set the live provider registry.
    pub fn with_provider_registry(mut self, registry: Option<Arc<ProviderRegistry>>) -> Self {
        self.provider_registry = registry;
        self
    }

    /// Share an existing setup-install progress map.
    pub fn with_setup_install_state(
        mut self,
        setup_install_state: Arc<RwLock<HashMap<Ulid, InstallState>>>,
    ) -> Self {
        self.setup_install_state = setup_install_state;
        self
    }

    /// Set the supervisor metadata injected by `anseo serve`.
    pub fn with_serve_info(mut self, serve_info: Option<Arc<ServeInfo>>) -> Self {
        self.serve_info = serve_info;
        self
    }

    /// Set the plugin load report computed at boot.
    pub fn with_loaded_plugins(
        mut self,
        loaded_plugins: Arc<Vec<anseo_plugin_host::loader::LoadedPlugin>>,
    ) -> Self {
        self.loaded_plugins = loaded_plugins;
        self
    }

    /// Share an existing per-org rate limiter.
    pub fn with_rate_limit(mut self, rate_limit: RateLimitStore) -> Self {
        self.rate_limit = rate_limit;
        self
    }

    /// Replace the brand-accuracy evaluator (default [`NoopEvaluator`]).
    pub fn with_hallucination(mut self, evaluator: Arc<dyn HallucinationEvaluator>) -> Self {
        self.hallucination = evaluator;
        self
    }

    /// Replace the access policy (default [`AllowAll`]).
    pub fn with_policy(mut self, policy: Arc<dyn AccessPolicy>) -> Self {
        self.policy = policy;
        self
    }

    /// Replace the caller resolver (default [`NoCaller`]).
    pub fn with_caller_resolver(mut self, resolver: Arc<dyn CallerResolver>) -> Self {
        self.caller_resolver = resolver;
        self
    }

    /// Replace the entitlements gate (default [`PlanEntitlements`]).
    pub fn with_entitlements(mut self, entitlements: Arc<dyn Entitlements>) -> Self {
        self.entitlements = entitlements;
        self
    }

    /// Replace the render limits of the public dashboard share route.
    pub fn with_share_limits(mut self, limits: dashboards::share_limit::ShareLimits) -> Self {
        self.share_rate_limit = dashboards::share_limit::ShareRateLimiter::new(limits);
        self
    }

    /// Set the Analytics Agent configuration (Story 69.1).
    pub fn with_analytics_agent(
        mut self,
        config: Arc<analytics_agent::AnalyticsAgentConfig>,
    ) -> Self {
        self.analytics_agent = config;
        self
    }

    /// Override the secret store used by the setup API-key set/revoke handlers
    /// (default `None`, which resolves [`anseo_core::default_chain`]).
    pub fn with_secret_store(mut self, store: Arc<dyn anseo_core::SecretStore>) -> Self {
        self.secret_store = Some(store);
        self
    }

    /// Set the Stripe billing client (Story 60.2). `None` leaves billing
    /// endpoints returning 503; set via `BillingClient::from_env()` at boot.
    pub fn with_billing_client(
        mut self,
        client: Option<Arc<anseo_billing::BillingClient>>,
    ) -> Self {
        self.billing_client = client;
        self
    }

    /// Set the pre-flight credit gate (Story 60.3). `None` in self-host mode;
    /// wired by `BillingCreditGate::new` when billing is configured.
    pub fn with_credit_gate(
        mut self,
        gate: Option<Arc<dyn anseo_providers::PreFlightHook>>,
    ) -> Self {
        self.credit_gate = gate;
        self
    }
}

/// Build the public API router: every public route family, no extensions.
///
/// Equivalent to `router_with(state, &[], LegacyProSurface::Include)`.
pub fn router(state: AppState) -> Router {
    router_with(state, &[], LegacyProSurface::Include)
}

/// Build the API router with route extensions (Story 57.1).
///
/// Each extension's routes are merged into the surface they belong to before
/// that surface's layers are applied, so they inherit its authentication and
/// middleware (see [`ApiExtension`]). `legacy` controls whether the route
/// families in [`LEGACY_PRO_ROUTE_FAMILIES`] are registered.
pub fn router_with(
    state: AppState,
    extensions: &[Arc<dyn ApiExtension>],
    legacy: LegacyProSurface,
) -> Router {
    // Two coexisting surfaces, both gated by `require_api_key` when active
    // keys exist (operators can still run un-keyed against `127.0.0.1` for
    // dev; the boot-time bind refusal at `apps/api/src/main` covers the
    // public-interface case).
    //
    // - **Root paths** `/api/runs`, `/api/citations`, `/api/visibility`,
    //   `/healthz`. The Phase 1 dashboard at `apps/web` consumes these.
    //   Now auth-gated (Decision 3 of the Story 12.1 review): the
    //   dashboard will need to forward an `X-Anseo-API-Key` header.
    // - **`/v1/*`** — Phase 2 public REST surface. Same handlers,
    //   path-stripped of the legacy `/api/` segment, plus the SSE events
    //   route at `/v1/projects/:project_id/events`. Same auth gate.
    //
    // Phase 4 multi-project will re-scope the reads under
    // `/v1/projects/:project_id/runs` etc — Phase 2 is single-project so
    // the flat shape works. The deviation from architecture-phase2.md
    // §4.1's project-scoped surface is codified as the
    // `AD-Phase2-PathScoping` architecture-delta entry in the same doc
    // (immediately after the §4.1 tables); see that entry for rationale,
    // SDK-consumer impact, and the forward-path / deprecation plan.
    let phase_1_reads_at_root = Router::new()
        .merge(routes::runs::router())
        .merge(routes::run_detail::router())
        .merge(routes::citations::router())
        .merge(routes::visibility::router())
        .merge(routes::health::router());

    let phase_1_reads_under_v1 = Router::new()
        .merge(routes::runs::v1_router())
        .merge(routes::run_detail::v1_router())
        .merge(routes::citations::v1_router())
        .merge(routes::visibility::v1_router())
        .merge(routes::health::v1_router());

    let v1_routes = Router::new()
        .merge(phase_1_reads_under_v1)
        .merge(routes::prompt_runs::v1_router())
        .merge(routes::ingest::v1_router())
        .merge(routes::contributions::v1_router())
        .merge(routes::prompts::v1_router())
        .merge(routes::brands::v1_router())
        .merge(routes::claims::v1_router())
        .merge(routes::brand::v1_router())
        .merge(routes::analytics::v1_router())
        .merge(routes::anomalies::v1_router())
        .merge(routes::comparisons::v1_router())
        .merge(routes::crawlers::v1_router())
        .merge(routes::audit::v1_router())
        .merge(routes::schedules::v1_router())
        .merge(routes::alert_rules::v1_router())
        .merge(routes::setup::v1_router())
        .merge(routes::prompts_similarity::v1_router())
        .merge(routes::providers::v1_router())
        .merge(routes::providers::byo_key_router())
        .merge(routes::recommendations::v1_router())
        .merge(routes::mcp::v1_router())
        .merge(routes::entities::v1_router())
        .merge(routes::verification::v1_router())
        .merge(routes::density_check::v1_router())
        .merge(routes::serve_status::v1_router())
        .merge(routes::account::v1_router())
        .merge(routes::events::router_under_v1_relative());
    let v1_routes = extensions
        .iter()
        .fold(v1_routes, |routes, ext| routes.merge(ext.tenant_routes()));

    let v1_surface = gate_tenant_surface(v1_routes, &state)
        .merge(
            gate_tenant_surface(routes::analytics_agent::byok_router(), &state).layer(
                axum::middleware::from_fn(routes::dashboards::json_unauthorized),
            ),
        )
        .merge(
            gate_governed_analytics(&state).layer(axum::middleware::from_fn(
                routes::dashboards::json_unauthorized,
            )),
        )
        .merge(gate_dashboards(&state).layer(axum::middleware::from_fn(
            routes::dashboards::json_unauthorized,
        )));
    // Story 69.1 and 69.2 — the governed analytics API, BYOK routes and
    // authenticated dashboard routes are also served at `/api/v1`, behind the
    // identical layer stack.
    let analytics_alias_surface =
        gate_tenant_surface(routes::analytics_agent::byok_router(), &state)
            .layer(axum::middleware::from_fn(
                routes::dashboards::json_unauthorized,
            ))
            .merge(
                gate_governed_analytics(&state).layer(axum::middleware::from_fn(
                    routes::dashboards::json_unauthorized,
                )),
            )
            .merge(gate_dashboards(&state).layer(axum::middleware::from_fn(
                routes::dashboards::json_unauthorized,
            )))
            // Story 69.2 — public share view, authorized by its token alone.
            .merge(routes::dashboards::public_router());

    // Story 36.3 — operator-scoped project registry. These endpoints manage
    // the *set* of projects, so they are project-agnostic: gated by
    // `require_api_key` but NOT by the `X-Anseo-Project` guard (you can't
    // select a project before listing/creating one). Nested at `/v1` so they
    // share the prefix without inheriting the per-request resolution layer.
    //
    // Story 41.2 — `GET /v1/plugins` lists the plugins loaded at serve boot,
    // which is global/operator state (not project data). Story 41.3 adds the
    // plugin/marketplace surface (browse + install/remove/upgrade). Both are
    // global, operator-scoped resources (not per-project), so they ride the
    // operator surface alongside the project registry: `require_api_key` but
    // NOT the `X-Anseo-Project` guard.
    let v1_operator_surface = routes::projects::v1_router()
        .merge(routes::suite::v1_router())
        // Story 70.3 — tenant authentication, so signed-in users reach the
        // project registry; it identifies hosted callers itself.
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            require_tenant_auth,
        ));

    // Story 47.4 — site-analytics dashboard reads. Global operator state
    // (public-site traffic aggregates), not per-project data: a project key
    // reads it in self-host, and only the operator key when hosted, where
    // project keys belong to tenants (Story 70.3).
    // The plugin inventory and marketplace are deployment state as well.
    let v1_platform_surface =
        routes::site_analytics::v1_router().merge(routes::plugins::v1_router());
    let v1_platform_surface = if state.auth_provider.is_workos() {
        gate_operator_surface(v1_platform_surface, &state)
    } else {
        v1_platform_surface.route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            require_api_key,
        ))
    };

    // Story 48.4 — operator entity-admin surface (brands & verification admin).
    // Gated by `require_operator_key` (constant-time compare against
    // ANSEO_OPERATOR_API_KEY), a DISTINCT credential from tenant project API
    // keys: a tenant key never satisfies this gate, so tenant projects cannot
    // reach `/v1/operator/entities/*`. NOT under `require_api_key` nor the
    // `X-Anseo-Project` guard — this is global, single-operator state.
    let v1_operator_admin_surface = routes::operator_entities::v1_router()
        // Story 49.0 — Plane-1 OSS substrate (consent/density reads +
        // terms-finalize gate). Same require_operator_key gate as 48.4.
        .merge(routes::operator_plane1::v1_router())
        // Story 34.3 — brand-accuracy verdict list for the admin console
        // (same body as `GET /v1/brands/:id/accuracy`, operator-key gated).
        .merge(routes::claims::operator_router())
        // Story 48.10 — disputes operator review queue + lifecycle actions.
        // Uses operator key (not project API key) so the admin BFF can reach
        // it with ANSEO_OPERATOR_API_KEY; no X-Anseo-Project header needed.
        .merge(routes::disputes::v1_router())
        // Admin BFF surfaces — reached with ANSEO_OPERATOR_API_KEY,
        // no X-Anseo-Project header needed (global operator state).
        .merge(routes::cost::v1_router());
    let v1_operator_admin_surface = merge_family(
        v1_operator_admin_surface,
        legacy,
        "orgs",
        routes::orgs::v1_router,
    );
    let v1_operator_admin_surface = merge_family(
        v1_operator_admin_surface,
        legacy,
        "org_audit",
        routes::org_audit::v1_router,
    );
    let v1_operator_admin_surface = merge_family(
        v1_operator_admin_surface,
        legacy,
        "org_branding",
        routes::org_branding::v1_router,
    );
    let v1_operator_admin_surface = merge_family(
        v1_operator_admin_surface,
        legacy,
        "billing",
        routes::billing::v1_router,
    );
    let v1_operator_admin_surface = extensions
        .iter()
        .fold(v1_operator_admin_surface, |routes, ext| {
            routes.merge(ext.operator_admin_routes())
        })
        .route_layer(axum::middleware::from_fn(
            middleware::org_guc::scope_to_path_org,
        ));
    let v1_operator_admin_surface = gate_operator_surface(v1_operator_admin_surface, &state);

    // Organization administration: per-org impersonation grants, portal
    // grants, DSAR / offboarding, SSO connector config, org notifications and
    // bundle import. These act on the org named in the path, so they are
    // restricted to the operator credential (`require_operator_key`, the same
    // gate as the other `/v1/orgs/*` admin routes): a project API key gets
    // 403, a missing key 401, and an unconfigured operator key 503. They keep
    // the per-org rate limit and the capability check they had before; they
    // are not project-scoped, so the `X-Anseo-Project` guard does not apply.
    // `tests/org_admin_surface_guard.rs` pins every `/v1/orgs/**` and
    // `/v1/admin/**` route to this gate.
    let v1_org_admin_surface = Router::new();
    let v1_org_admin_surface = merge_family(
        v1_org_admin_surface,
        legacy,
        "impersonation",
        routes::impersonation::v1_router,
    );
    let v1_org_admin_surface = merge_family(
        v1_org_admin_surface,
        legacy,
        "portal_grants",
        routes::portal_grants::v1_router,
    );
    let v1_org_admin_surface = v1_org_admin_surface.merge(routes::dsar::v1_router());
    // Story 21.2 — per-org OIDC SSO connector config store.
    let v1_org_admin_surface =
        merge_family(v1_org_admin_surface, legacy, "sso", routes::sso::v1_router);
    let v1_org_admin_surface = v1_org_admin_surface
        .merge(routes::notifications::v1_router())
        .merge(routes::bundle_import::v1_router())
        .route_layer(axum::middleware::from_fn_with_state(
            state.rate_limit.clone(),
            middleware::rate_limit::org_rate_limit,
        ))
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            middleware::authz::check_authz,
        ))
        // Story 57.2 — Caller resolution for org-admin surface.
        // Runs after require_operator_key, before check_authz.
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            middleware::caller::populate_caller,
        ))
        .route_layer(axum::middleware::from_fn(
            middleware::org_guc::scope_to_path_org,
        ));
    let v1_org_admin_surface = gate_operator_surface(v1_org_admin_surface, &state);

    let phase_1_at_root_gated = phase_1_reads_at_root.route_layer(
        axum::middleware::from_fn_with_state(state.clone(), require_tenant_auth),
    );

    // PUBLIC, unauthenticated `/v1` surface — no `require_api_key`, no project
    // guard, no geo-gate. Read-only/anonymous endpoints third parties hit
    // directly:
    //   * Story 43.5 — verified-badge embeds (`<img src=".../v1/badge/...">`
    //     can't send an API key or project header).
    //   * Story 43.6 — dispute submission (`POST /v1/disputes`) + public reads
    //     (`GET /v1/disputes/:id`, `.../events`) per AC-5. The gated operator
    //     surface (review queue + lifecycle actions) stays in `v1_surface`.
    let v1_public_surface = routes::badge::v1_router()
        .merge(routes::disputes::public_router())
        .merge(routes::verification::public_router())
        .merge(routes::site_events::v1_router())
        // Story 66.3 — WorkOS webhooks, authorized by their signature.
        .merge(routes::workos_webhooks::public_router())
        // Story 69.2 — public share view, authorized by its token alone.
        .merge(routes::dashboards::public_router());
    let v1_public_surface = merge_family(
        v1_public_surface,
        legacy,
        "billing",
        routes::billing::public_router,
    );
    // Story 27.1 — public signup + email-verify (no API key required).
    let v1_public_surface = merge_family(
        v1_public_surface,
        legacy,
        "signup",
        if state.auth_provider.is_workos() {
            routes::signup::retired_router
        } else {
            routes::signup::public_router
        },
    );
    // Story 21.2 — public OAuth stub (redirect + callback, no API key).
    let v1_public_surface = merge_family(
        v1_public_surface,
        legacy,
        "sso",
        if state.auth_provider.is_workos() {
            routes::sso::retired_router
        } else {
            routes::sso::public_router
        },
    );
    // Leaderboard is public aggregate data — no API key required.
    // Client-side fetches from the web app hit this unauthenticated.
    let v1_public_surface = v1_public_surface.merge(routes::leaderboard::v1_router());
    let v1_public_surface = extensions.iter().fold(v1_public_surface, |routes, ext| {
        routes.merge(ext.public_routes())
    });

    // Story 60.2 — customer-facing billing surface. Auth: require_tenant_auth →
    // populate_caller → check_authz. No project_header_guard (billing is
    // org-scoped, not project-scoped). Webhook on public_router.
    let v1_billing_self_serve = routes::billing::self_serve_router()
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            middleware::authz::check_authz,
        ))
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            middleware::caller::populate_caller,
        ))
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            require_tenant_auth,
        ));

    let mut base = Router::new()
        .merge(phase_1_at_root_gated)
        .nest("/v1", v1_public_surface)
        .nest("/v1", v1_operator_surface)
        .nest("/v1", v1_platform_surface)
        .nest("/v1", v1_operator_admin_surface)
        .nest("/v1", v1_org_admin_surface)
        .nest("/v1", v1_billing_self_serve)
        .nest("/v1", v1_surface)
        .nest("/api/v1", analytics_alias_surface)
        // Story 43.7 — public, unauthenticated comms preference center +
        // one-click unsubscribe. No API key: authority is the opaque token in
        // the URL (resolves to one recipient). NOT under the /v1 auth gate.
        .merge(routes::comms::public_router());

    // `POST /test/seed` is registered only when ANSEO_TEST_MODE=1. The
    // env-var gate lives at router build time so production binaries never
    // expose the route, regardless of which HTTP layer middleware applies.
    if routes::test_seed::is_enabled_via_env() {
        tracing::warn!(
            event = "service.test_mode_enabled",
            "ANSEO_TEST_MODE=1 detected — mounting POST /test/seed. This MUST NOT be set in production."
        );
        base = base.merge(routes::test_seed::router());
    }

    // Story 66.6 — workspace creation for a WorkOS identity with no Anseo
    // account yet. No tenant layers apply: the handler authenticates itself.
    // Self-host and builds without WorkOS support have no such route.
    #[cfg(feature = "workos")]
    if state.auth_provider.is_workos() {
        base = base.merge(routes::workspaces::router());
    }

    base.with_state(state).layer(
        CorsLayer::new()
            .allow_origin(Any)
            .allow_methods([Method::GET, Method::POST])
            .allow_headers(Any),
    )
}

/// The operator-key gate. A hosted deployment also refuses a request that
/// carries a Bearer token beside the key.
fn gate_operator_surface(routes: Router<AppState>, state: &AppState) -> Router<AppState> {
    let routes = routes.route_layer(axum::middleware::from_fn(require_operator_key));
    if state.auth_provider.is_workos() {
        routes.route_layer(axum::middleware::from_fn(
            middleware::workos_auth::refuse_mixed_credentials,
        ))
    } else {
        routes
    }
}

/// The tenant-surface layer stack: tenant authentication (API key, or a WorkOS
/// access token when a verifier is configured), caller resolution, project
/// guard, geo gate, capability check and per-org rate limit.
fn gate_tenant_surface(routes: Router<AppState>, state: &AppState) -> Router<AppState> {
    gate_authenticated(routes, state, ProjectGuard::Brand)
}

/// Story 69.1 — the governed analytics reads: the tenant stack, except that the
/// project is resolved without requiring brand visibility. Brand-scoped data is
/// checked by the handlers.
fn gate_governed_analytics(state: &AppState) -> Router<AppState> {
    gate_authenticated(
        routes::analytics_agent::governed_router(),
        state,
        ProjectGuard::ResolveOnly,
    )
}

/// Story 69.2 — dashboards are organization-wide, so they use the same stack as
/// the governed analytics reads; handlers check capabilities and brand access.
fn gate_dashboards(state: &AppState) -> Router<AppState> {
    gate_authenticated(
        routes::dashboards::router(),
        state,
        ProjectGuard::ResolveOnly,
    )
}

#[derive(Clone, Copy)]
enum ProjectGuard {
    /// Resolve the project and require the caller to see its brand.
    Brand,
    /// Resolve the project only.
    ResolveOnly,
}

fn gate_authenticated(
    routes: Router<AppState>,
    state: &AppState,
    guard: ProjectGuard,
) -> Router<AppState> {
    let routes = routes
        // Story 27.4 — Per-org token-bucket rate limiter. Applied FIRST (outermost)
        // so requests from a flooded org are rejected before any downstream work.
        // Only org-scoped paths (/orgs/:org_id/…) are limited; global paths pass through.
        .route_layer(axum::middleware::from_fn_with_state(
            state.rate_limit.clone(),
            middleware::rate_limit::org_rate_limit,
        ))
        // Story 22.2 — RBAC capability check (single policy point).
        // Runs AFTER auth (has OrgContext); BEFORE the project-header guard.
        // Routes that need a specific capability inject `RequiredCapability`
        // into extensions; routes without it pass through (API-key self-host).
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            middleware::authz::check_authz,
        ))
        // Story 44.4 — Geo-gating for identified-tier (class-c) endpoints.
        // Applied BEFORE auth so jurisdiction rejections are visible without
        // a valid API key. Only identified-tier paths are blocked; the
        // middleware fast-paths anonymous/aggregate endpoints.
        .route_layer(axum::middleware::from_fn(geo_gate_middleware));
    // Story 0.11 — X-Anseo-Project header substrate. Layered
    // INSIDE the auth gate so unauthenticated callers still get a
    // 401 before any project-header consideration. Each layer is
    // applied bottom-up by Axum, so this guard runs AFTER
    // `require_tenant_auth` on each request.
    let routes = match guard {
        ProjectGuard::Brand => routes.route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            extractors::project_header_guard,
        )),
        ProjectGuard::ResolveOnly => routes.route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            extractors::project_scope_guard,
        )),
    };
    routes
        // Story 57.2 — Caller resolution. Runs after auth (has AuthenticatedProject)
        // and before project_header_guard / check_authz.
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            middleware::caller::populate_caller,
        ))
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            require_tenant_auth,
        ))
}

/// Parse a hex/ULID string into a `ProjectId`. Helper used by main + tests.
pub fn parse_project_id(s: &str) -> anyhow::Result<ProjectId> {
    ProjectId::from_str(s).map_err(|e| anyhow::anyhow!("invalid project id: {e}"))
}

/// Pure boot-time bind-refusal logic (Story 12.1 NFR-AuthHardenedByDefault).
/// Returns `Ok(())` if the bind is acceptable, `Err(message)` otherwise.
/// Extracted from `apps/api/src/main.rs` so the policy is unit-testable
/// without standing up a server.
///
/// Rules:
/// 1. Bind address must parse as a `SocketAddr` (IP literal + port).
/// 2. If the address is a loopback IP, accept (no auth gate needed).
/// 3. If non-loopback AND `ANSEO_TEST_MODE=1`, refuse — `/test/seed` is
///    unauthenticated by design and must never reach the open internet.
/// 4. If non-loopback AND zero active keys exist for this project, refuse —
///    a public bind with no keys is unauthenticated by definition.
pub fn check_bind_acceptable(
    bind_addr: &str,
    test_mode_enabled: bool,
    active_keys_for_project: i64,
) -> Result<std::net::SocketAddr, String> {
    let socket = std::net::SocketAddr::from_str(bind_addr)
        .map_err(|e| format!("invalid ANSEO_API_BIND `{bind_addr}`: {e}"))?;
    if socket.ip().is_loopback() {
        return Ok(socket);
    }
    if test_mode_enabled {
        return Err(format!(
            "ANSEO_API_BIND=`{bind_addr}` is non-loopback AND ANSEO_TEST_MODE=1 — \
             refusing to start. The /test/seed surface is unauthenticated by design; \
             it must never be reachable on a public interface."
        ));
    }
    if active_keys_for_project == 0 {
        return Err(format!(
            "ANSEO_API_BIND=`{bind_addr}` is non-loopback but no active API keys exist \
             for this project. Generate one with `anseo api key create --name <slug>` \
             before binding to a public interface, set ANSEO_BOOTSTRAP_API_KEY for \
             trusted private-network stacks, or bind to 127.0.0.1 / ::1 for local-only \
             access."
        ));
    }
    Ok(socket)
}

/// Derive the persisted `(sha256_hash, display_prefix)` for a bootstrap API
/// key supplied verbatim via `ANSEO_BOOTSTRAP_API_KEY`.
///
/// The boot path (`apps/api/src/main.rs`) seeds this key when a project has
/// zero active keys, so a trusted private-network deployment — the Docker
/// Compose stack, where the api binds `0.0.0.0` so the sibling `web`
/// container can reach it but no operator has run `anseo api key create` —
/// satisfies [`check_bind_acceptable`] without hand-seeding the database.
///
/// Returns `Err` when the plaintext doesn't match the canonical
/// `anseo_<32 base62>` wire shape (or its pre-rename form) that the
/// auth middleware's `looks_like_key` gate requires; seeding a malformed value would persist a key that can
/// never authenticate a request, so we fail loudly at boot instead. Keeping
/// the derivation pure (no DB) mirrors `check_bind_acceptable` so the policy
/// is unit-testable without a live Postgres.
pub fn bootstrap_key_material(plaintext: &str) -> Result<(String, String), String> {
    use anseo_core::api_key::{looks_like_key, sha256_hex, DISPLAY_PREFIX_LEN};
    let random = anseo_core::legacy_compat::strip_key_prefix(plaintext)
        .filter(|_| looks_like_key(plaintext));
    let Some(random) = random else {
        return Err(
            "ANSEO_BOOTSTRAP_API_KEY does not match the required `anseo_<32 base62>` \
             shape; generate a valid value with `anseo api key create` (or omit the env \
             var to keep the keyless-bind refusal)."
                .to_string(),
        );
    };
    let display_prefix: String = random.chars().take(DISPLAY_PREFIX_LEN).collect();
    Ok((sha256_hex(plaintext), display_prefix))
}

#[cfg(test)]
mod plan_entitlements_tests {
    use super::*;

    /// A failed plan lookup is reported as Unavailable (the handler keeps its
    /// 500 response), never as a grant or an upgrade prompt.
    #[tokio::test]
    async fn plan_entitlements_lookup_failure_is_unavailable() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(100))
            .connect_lazy("postgres://anseo:anseo@127.0.0.1:1/__entitlements_test__")
            .expect("connect_lazy does no IO");
        let ents = PlanEntitlements::new(Arc::new(Storage::from_pool(pool)));
        let ctx = CallerContext {
            org_id: uuid::Uuid::new_v4(),
            operator_id: None,
        };
        let decision = ents.check(&ctx, "org.white_label").await;
        assert!(
            matches!(decision, EntitlementDecision::Unavailable { .. }),
            "expected Unavailable, got {decision:?}"
        );
    }
}
