//! Repository surface for the Phase 1 tables.
//!
//! Each repo borrows a `&PgPool` from [`crate::Storage`] and exposes the
//! minimal `insert` + `get` shape required by Story 1.3 AC-5. Higher-level
//! query methods (lists, filters, joins) land in later stories alongside the
//! features that need them.

pub mod alert_rules;
pub mod analytics_agent;
pub mod anonymous_contributions;
pub mod api_keys;
pub mod audit;
pub mod benchmark_consent;
pub mod benchmark_gate;
pub mod billing;
pub mod brand_accuracy;
pub mod citations;
pub mod contributions;
pub mod cost;
pub mod credits;
pub mod dashboards;
pub mod disputes;
pub mod dsar;
pub mod email_outbox;
pub mod entities;
pub mod identity;
pub mod impersonation;
pub mod mentions;
pub mod notifications;
pub mod offboarding;
pub mod oidc_sso;
pub mod org_audit;
pub mod org_branding;
pub mod org_dunning;
pub mod org_entitlements;
pub mod org_provider_keys;
pub(crate) mod org_scope;
pub mod organizations;
pub mod plugin_installs;
pub mod projects;
pub mod prompt_runs;
pub mod prompts;
pub mod provisioning_saga;
pub mod recommendations;
pub mod run_provenance;
pub mod site_events;
pub mod verification;
pub mod webhook_deliveries;
pub mod webhooks;
pub mod workos_memberships;
pub mod workos_sync;
pub mod workspace_provisioning;
