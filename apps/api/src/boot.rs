//! Boot assembly for the HTTP API: connect storage, run migrations, apply the
//! DB-authoritative brand overlay, seed bootstrap key + prompts, enforce the
//! bind-acceptability guard, and build the [`AppState`] + router.
//!
//! Hoisted out of `apps/api/src/main.rs` so the exact same assembly is reused
//! **in-process** by `anseo serve` (Story 37.1), which boots the API and the
//! worker in a single binary. The standalone `anseo-api` binary and the
//! folded `anseo serve` supervisor share one implementation instead of
//! duplicating ~150 lines of seeding/guard logic.

use std::sync::Arc;

use anseo_scheduler::transport::listen;
use anseo_scheduler::worker::event_channel;
use anseo_storage::Storage;
use axum::Router;

use crate::extension::{ApiExtension, LegacyProSurface};
use crate::middleware::workos_auth::AccessTokenVerifier;
use crate::routes::serve_status::ServeInfo;
use crate::AuthProvider;
use crate::{
    bootstrap_key_material, check_bind_acceptable, parse_project_id, router_with, AppState,
};

/// A fully-assembled, ready-to-bind API: the validated socket address and the
/// axum router wired to its [`AppState`].
pub struct BootedApi {
    pub socket: std::net::SocketAddr,
    pub app: Router,
    /// Kept so the caller (and the NOTIFY bridge) share the same broadcast
    /// channel the router's SSE subscribers read from.
    pub events: tokio::sync::broadcast::Sender<anseo_scheduler::events::LifecycleEvent>,
}

/// Everything [`build_api`] assembles before it builds the router: the
/// validated socket, the [`AppState`] and the lifecycle broadcast channel.
///
/// Story 57.1 boot seam. A composing binary calls [`build_parts`], adjusts the
/// state with the `AppState::with_*` setters, then builds its router with
/// [`crate::router_with`] and serves it with [`serve_with_shutdown`].
pub struct BootedParts {
    pub socket: std::net::SocketAddr,
    pub state: AppState,
    pub events: tokio::sync::broadcast::Sender<anseo_scheduler::events::LifecycleEvent>,
}

impl BootedParts {
    /// Build the router over these parts and return a ready-to-serve
    /// [`BootedApi`].
    pub fn into_api(
        self,
        extensions: &[Arc<dyn ApiExtension>],
        legacy: LegacyProSurface,
    ) -> BootedApi {
        BootedApi {
            socket: self.socket,
            app: router_with(self.state, extensions, legacy),
            events: self.events,
        }
    }
}

/// Options for [`build_api`]. Mirrors the env-var reads the binary used to do
/// inline so callers (the binary, `anseo serve`) can pass values explicitly.
pub struct ApiBootConfig {
    pub database_url: String,
    pub bind_addr: String,
    pub config_path: String,
    /// Story 37.1 — when `anseo serve` boots the API in-process it injects
    /// supervisor metadata so `GET /v1/serve/status` can report the active
    /// tier and component liveness. `None` for standalone `anseo-api` binary.
    pub serve_info: Option<std::sync::Arc<ServeInfo>>,
}

/// Connect storage, apply migrations, resolve the project + brand overlay, seed
/// bootstrap key/prompts, run the bind guard, and return a [`BootedApi`] serving
/// the public router (no extensions, every public route family).
///
/// Reads the same optional env vars the binary historically honored
/// (`ANSEO_PROJECT_ID`, `ANSEO_TEST_MODE`, `ANSEO_BOOTSTRAP_API_KEY`) so
/// behavior is unchanged for the standalone binary.
pub async fn build_api(opts: ApiBootConfig) -> Result<BootedApi, Box<dyn std::error::Error>> {
    build_api_with(opts, &[], LegacyProSurface::Include).await
}

/// [`build_api`] with route extensions and the legacy route-family switch.
pub async fn build_api_with(
    opts: ApiBootConfig,
    extensions: &[Arc<dyn ApiExtension>],
    legacy: LegacyProSurface,
) -> Result<BootedApi, Box<dyn std::error::Error>> {
    Ok(build_parts(opts).await?.into_api(extensions, legacy))
}

/// Everything [`build_api`] does up to (not including) building the router.
pub async fn build_parts(opts: ApiBootConfig) -> Result<BootedParts, Box<dyn std::error::Error>> {
    let ApiBootConfig {
        database_url,
        bind_addr,
        config_path,
        serve_info,
    } = opts;

    // Story 66.1 — fail before touching the database on a bad auth setup.
    let auth_provider = AuthProvider::from_env().map_err(|msg| anyhow::anyhow!(msg))?;
    let workos = if auth_provider.is_workos() {
        // First, so a build without WorkOS support says so before anything else.
        let verifier = workos_verifier().await?;
        if anseo_comms::resend::ResendTransport::from_env()?.is_none() {
            return Err(anseo_comms::resend::MailConfigError::MissingApiKey.into());
        }
        Some(verifier)
    } else {
        None
    };

    let loaded_config: Option<anseo_core::Config> = std::fs::read_to_string(&config_path)
        .ok()
        .and_then(|yaml| anseo_core::Config::from_yaml_str(&yaml).ok());

    let project_id = match std::env::var("ANSEO_PROJECT_ID") {
        Ok(s) => parse_project_id(&s)?,
        Err(_) => loaded_config
            .as_ref()
            .map(|c| c.project_id())
            .unwrap_or_default(),
    };

    let provider_registry = match loaded_config.as_ref() {
        Some(cfg) => match anseo_providers::registry::build_real_registry(cfg) {
            Ok(reg) => Some(Arc::new(reg)),
            Err(err) => {
                tracing::warn!(
                    event = "service.provider_registry_unavailable",
                    error = %err,
                    "failed to build provider registry; live POST /v1/prompt-runs will 503 until resolved"
                );
                None
            }
        },
        None => None,
    };

    let configured_project = loaded_config
        .as_ref()
        .map(|c| c.brand.name.clone())
        .unwrap_or_else(|| "default".to_string());
    let storage = Arc::new(Storage::connect(&database_url).await?);
    storage.migrate_if_pending().await?;

    // Story 66.1 — a role that bypasses row security voids tenant isolation.
    let production =
        auth_provider.is_workos() || std::env::var("ANSEO_ENV").as_deref() == Ok("production");
    let readiness_failure = db_role_readiness(&storage, production).await?;

    // Story 66.1 — under a role subject to row security these reads and seeds
    // need a tenant: they belong to the default organization.
    let default_org: uuid::Uuid = sqlx::query_scalar("SELECT default_org_id()")
        .fetch_one(storage.pool())
        .await?;
    // Story 70.5 — under the restricted runtime role the brand overlay and the
    // key count must still cover every organization. Self-host roles, which
    // bypass row security or own the tables, keep the plain queries.
    let restricted = storage.identity().current_db_role().await?.is_restricted();
    let explicit_project = std::env::var("ANSEO_PROJECT_ID").is_ok() || loaded_config.is_some();
    let lookups = if restricted {
        BootLookups::AcrossOrgs { explicit_project }
    } else {
        BootLookups::Direct
    };
    let seeded = anseo_storage::tenant::with_org(
        default_org,
        load_and_seed(
            &storage,
            lookups,
            project_id,
            configured_project,
            loaded_config,
        ),
    )
    .await?;
    let SeededProject {
        project_id,
        configured_project,
        loaded_config,
        active_keys,
    } = seeded;

    let test_mode_enabled = std::env::var("ANSEO_TEST_MODE").as_deref() == Ok("1");
    let socket = check_bind_acceptable(&bind_addr, test_mode_enabled, active_keys)
        .map_err(|msg| anyhow::anyhow!(msg))?;

    // Story 41.2 — runtime plugin activation. Eagerly scan the install
    // directory *before* the server accepts requests so every installed plugin's
    // load decision (loaded | skipped | load_error) is resolved up front.
    // Signature + platform-sandbox gates are honoured inside the loader; a
    // corrupted plugin is recorded as `load_error` and skipped — never fatal.
    let loaded_plugins = match anseo_plugin_host::loader::resolve_plugin_home() {
        Some(home) => anseo_plugin_host::loader::scan_and_load(
            &home,
            &anseo_plugin_host::loader::LoadPolicy::default(),
        ),
        None => {
            tracing::warn!(
                event = "service.plugin_home_unresolved",
                "could not resolve plugin home (no HOME/XDG_CONFIG_HOME); no plugins loaded"
            );
            Vec::new()
        }
    };
    let loaded_plugins = Arc::new(loaded_plugins);

    let (events_tx, _rx) = event_channel();
    spawn_notify_bridge(database_url.clone(), events_tx.clone());

    // D1: Wire BillingClient at production boot.  Logs at WARN on misconfiguration
    // so the API starts successfully even without Stripe credentials (billing
    // endpoints return 503 when billing_client is None).
    let billing_client = match anseo_billing::BillingConfig::from_env() {
        Ok(cfg) => {
            tracing::info!(
                event = "billing.client_initialized",
                "Stripe billing client ready"
            );
            Some(Arc::new(anseo_billing::BillingClient::new(cfg)))
        }
        Err(err) => {
            tracing::warn!(
                event = "billing.client_unavailable",
                error = %err,
                "Stripe billing not configured; billing endpoints will return 503"
            );
            None
        }
    };

    // Story 60.3 — always wire the credit gate (AC7: must NEVER be left None
    // in production). The gate itself short-circuits at zero cost for non-LLM
    // calls, so wiring it unconditionally is safe for self-host too.
    // Also try to load the BYO vault cipher; a missing/invalid key leaves
    // cipher disabled so BYO routes fail closed (503) while the credit gate
    // remains fully active.
    let credit_gate: Option<std::sync::Arc<dyn anseo_providers::PreFlightHook>> =
        Some(std::sync::Arc::new(
            crate::billing_gate::BillingCreditGate::new(Arc::clone(&storage)),
        ));
    // Log whether the vault cipher is available so operators can diagnose a
    // missing ANSEO_PROVIDER_KEY_MASTER_KEY without decrypting anything.
    match anseo_core::vault_cipher::master_key_from_env() {
        Ok(_) => tracing::info!(
            event = "vault.cipher_ready",
            "BYO vault cipher loaded from ANSEO_PROVIDER_KEY_MASTER_KEY"
        ),
        Err(e) => tracing::warn!(
            event = "vault.cipher_unavailable",
            error = %e,
            "ANSEO_PROVIDER_KEY_MASTER_KEY missing or invalid; \
             BYO key routes will return 503 until the env var is set"
        ),
    }

    let state = AppState::new(storage, project_id, events_tx.clone(), configured_project)
        .with_config(loaded_config)
        .with_provider_registry(provider_registry)
        .with_serve_info(serve_info)
        .with_loaded_plugins(loaded_plugins)
        .with_billing_client(billing_client)
        .with_credit_gate(credit_gate)
        .with_analytics_agent(Arc::new(
            crate::analytics_agent::AnalyticsAgentConfig::from_env(),
        ))
        .with_share_limits(crate::dashboards::share_limit::ShareLimits::from_env());
    // A malformed embedded catalog is a build defect: refuse to boot.
    anseo_analytics::semantic::catalog()
        .map_err(|e| anyhow::anyhow!("semantic catalog is invalid: {e}"))?;
    let mut state = match workos {
        Some(verifier) => state.with_workos(verifier),
        None => state,
    };
    state.readiness_failure = readiness_failure;

    Ok(BootedParts {
        socket,
        state,
        events: events_tx,
    })
}

/// The project the server boots with, after the database has had its say.
struct SeededProject {
    project_id: anseo_core::ProjectId,
    configured_project: Arc<String>,
    loaded_config: Option<Arc<anseo_core::Config>>,
    active_keys: i64,
}

/// How boot reads the stored brand and counts active keys.
#[derive(Clone, Copy)]
enum BootLookups {
    /// Self-host: the role bypasses row security or owns the tables. Plain
    /// queries see every row, or only the default organization's rows when
    /// FORCE ROW LEVEL SECURITY binds the owner.
    Direct,
    /// The restricted runtime role (Story 70.5). `explicit_project` is set when
    /// `ANSEO_PROJECT_ID` or `anseo.yaml` names the boot project.
    AcrossOrgs { explicit_project: bool },
}

/// Apply the stored brand over `anseo.yaml`, then seed the bootstrap key and
/// the declared prompts.
async fn load_and_seed(
    storage: &Storage,
    lookups: BootLookups,
    mut project_id: anseo_core::ProjectId,
    mut configured_project: String,
    mut loaded_config: Option<anseo_core::Config>,
) -> Result<SeededProject, Box<dyn std::error::Error>> {
    // DB-authoritative brand config: once a project row exists, its
    // name/variants/competitors win over the bootstrap `anseo.yaml`.
    let brand = match lookups {
        BootLookups::Direct => storage.projects().get_single_brand().await?,
        BootLookups::AcrossOrgs { .. } => storage.projects().boot_get_single_brand().await?,
    };
    let stored_brand = brand.is_some();
    if let Some(brand) = brand {
        project_id = anseo_core::project_id_for_name(&brand.name);
        configured_project = brand.name.clone();
        if let Some(cfg) = loaded_config.as_mut() {
            cfg.brand.name = brand.name.clone();
            cfg.brand.variants = brand.variants.clone();
            cfg.competitors = serde_json::from_value(brand.competitors).unwrap_or_default();
        }
        tracing::info!(
            event = "service.brand_db_authoritative",
            project = %project_id,
            brand = %brand.name,
            "brand config loaded from DB (overrides anseo.yaml)"
        );
    }

    let configured_project = Arc::new(configured_project);
    let loaded_config = loaded_config.map(Arc::new);

    // Story 12.1 NFR — boot-time bind acceptability check.
    let mut active_keys = match lookups {
        BootLookups::Direct => {
            storage
                .api_keys()
                .count_active_for_project(project_id)
                .await?
        }
        BootLookups::AcrossOrgs { explicit_project } => {
            // With no project named and none resolved from the database, the
            // deployment is multi-tenant: any organization's key counts.
            let boot_project = (explicit_project || stored_brand).then_some(project_id);
            storage.api_keys().boot_count_active(boot_project).await?
        }
    };
    if active_keys == 0 {
        if let Ok(plaintext) = std::env::var("ANSEO_BOOTSTRAP_API_KEY") {
            let plaintext = plaintext.trim();
            if !plaintext.is_empty() {
                let (hash, prefix) =
                    bootstrap_key_material(plaintext).map_err(|msg| anyhow::anyhow!(msg))?;
                if storage.projects().get(project_id).await?.is_none() {
                    storage
                        .projects()
                        .insert(&anseo_storage::models::ProjectRow {
                            id: project_id,
                            name: (*configured_project).clone(),
                            organization_id: None,
                            tenant_id: None,
                            created_at: chrono::Utc::now(),
                        })
                        .await?;
                    tracing::info!(
                        event = "service.bootstrap_project_seeded",
                        project = %project_id,
                        "seeded projects row for bootstrap key (project did not exist)"
                    );
                }
                storage
                    .api_keys()
                    .insert(project_id, "bootstrap", &hash, &prefix)
                    .await?;
                tracing::info!(
                    event = "service.bootstrap_key_seeded",
                    project = %project_id,
                    "seeded bootstrap API key from ANSEO_BOOTSTRAP_API_KEY (project had no active keys)"
                );
                if anseo_core::legacy_compat::is_well_known_dev_bootstrap_default(plaintext) {
                    tracing::warn!(
                        event = "service.bootstrap_key_well_known",
                        "the bootstrap API key is a published dev default; \
                         set your own ANSEO_BOOTSTRAP_API_KEY before exposing this stack"
                    );
                }
                active_keys = 1;
            }
        }
    }
    // Seed declared prompts from `anseo.yaml` into the DB (DB-authoritative).
    if let Some(cfg) = loaded_config.as_ref() {
        if !cfg.prompts.is_empty()
            && storage.projects().get(project_id).await?.is_some()
            && storage
                .prompts()
                .list_by_project(project_id)
                .await?
                .is_empty()
        {
            for p in &cfg.prompts {
                let id = anseo_core::prompt_id_for(configured_project.as_str(), &p.name);
                storage
                    .prompts()
                    .insert(&anseo_storage::models::PromptRow {
                        id,
                        project_id,
                        name: p.name.clone(),
                        text: p.text.clone(),
                        tags: Vec::new(),
                        organization_id: None,
                        tenant_id: None,
                        created_at: chrono::Utc::now(),
                    })
                    .await?;
            }
            tracing::info!(
                event = "service.prompts_seeded",
                project = %project_id,
                count = cfg.prompts.len(),
                "seeded prompts from anseo.yaml (project had none)"
            );
        }
    }

    Ok(SeededProject {
        project_id,
        configured_project,
        loaded_config,
        active_keys,
    })
}

#[cfg(feature = "workos")]
async fn workos_verifier() -> Result<Arc<dyn AccessTokenVerifier>, Box<dyn std::error::Error>> {
    let config = anseo_authn::WorkOsConfig::from_env()?;
    Ok(Arc::new(
        anseo_authn::WorkOsTokenVerifier::from_config(config).await?,
    ))
}

#[cfg(not(feature = "workos"))]
async fn workos_verifier() -> Result<Arc<dyn AccessTokenVerifier>, Box<dyn std::error::Error>> {
    Err(anyhow::anyhow!(
        "ANSEO_AUTH_PROVIDER=workos, but this binary has no WorkOS support; \
         build anseo-api with `--features workos`"
    )
    .into())
}

/// The readiness failure caused by the database role, if any. Only the role
/// name is logged.
pub async fn db_role_readiness(
    storage: &Storage,
    production: bool,
) -> Result<Option<&'static str>, anseo_storage::Error> {
    let role = storage.identity().current_db_role().await?;
    if !role.bypasses_row_security() {
        return Ok(None);
    }
    if production {
        tracing::error!(
            event = "service.db_role_bypasses_rls",
            role = %role.rolname,
            "database role is a superuser or has BYPASSRLS; row-level security is not enforced"
        );
        Ok(Some("database role bypasses row-level security"))
    } else {
        tracing::warn!(
            event = "service.db_role_bypasses_rls",
            role = %role.rolname,
            "database role bypasses row-level security (allowed outside production)"
        );
        Ok(None)
    }
}

/// Bind the booted API to its validated socket and serve until `shutdown`
/// resolves, then drain in-flight requests (axum graceful shutdown).
///
/// Keeps `axum` confined to this crate so `anseo serve` (which has no axum dep)
/// can drive the HTTP server through a plain future-based seam.
pub async fn serve_with_shutdown(
    booted: BootedApi,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> Result<(), Box<dyn std::error::Error>> {
    let listener = tokio::net::TcpListener::bind(booted.socket).await?;
    axum::serve(listener, booted.app)
        .with_graceful_shutdown(shutdown)
        .await?;
    Ok(())
}

/// Bridge Postgres NOTIFY (emitted by the worker) into this process's broadcast
/// channel so SSE subscribers see worker lifecycle events. Restarts on error
/// with a 5s backoff so a transient DB blip never permanently disables SSE.
///
/// Public so `anseo serve` reuses the exact same bridge when it runs the API and
/// worker in one process.
pub fn spawn_notify_bridge(
    database_url: String,
    events_tx: tokio::sync::broadcast::Sender<anseo_scheduler::events::LifecycleEvent>,
) {
    tokio::spawn(async move {
        loop {
            if let Err(err) = listen(&database_url, events_tx.clone()).await {
                tracing::warn!(
                    event = "transport.listener_failed",
                    error = %err,
                    "lifecycle listener crashed; restarting in 5s"
                );
            }
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        }
    });
}
