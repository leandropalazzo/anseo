//! Story 70.3 — who may call each route, and how its project is chosen.
//!
//! Every route the public router mounts has one explicit entry in
//! [`route_rule`]. There is no catch-all: a route with no entry is closed to
//! access tokens and to hosted project API keys, and `tests/route_access.rs`
//! fails until it is classified. Self-host legacy deployments do not consult
//! this table.

use anseo_core::access::caps::*;
use axum::http::Method;

/// Which credentials reach a route in a hosted deployment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Signed-in users holding the capability (`None`: any member), and hosted
    /// project API keys whose `operator` role permits it.
    Tenant(Option<&'static str>),
    /// Signed-in users only. Hosted project API keys are refused.
    UsersOnly(&'static str),
    /// Hosted project API keys only. Closed to access tokens.
    KeysOnly(&'static str),
    /// Self-host legacy only: deployment-wide state no tenant may touch.
    SelfHostOnly,
    /// Operator key (`require_operator_key`) in every deployment.
    Operator,
    /// Operator key when hosted; project API key in self-host.
    OperatorWhenHosted,
    /// No tenant credential.
    Public,
}

/// How a tenant request selects the project it acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectSource {
    /// Organization-wide: no project has to be selected.
    Organization,
    /// `X-Anseo-Project`, or the organization's only project.
    Selected,
    /// Like `Selected`, plus the project of the run named in `:id`.
    Run,
    /// The project id in this path parameter.
    Path(&'static str),
    /// The handler checks each brand it reads or writes.
    Handler,
    /// Not a tenant-authenticated route.
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteRule {
    pub access: Access,
    pub project: ProjectSource,
}

const fn rule(access: Access, project: ProjectSource) -> Option<RouteRule> {
    Some(RouteRule { access, project })
}

/// The rule for a method and matched path pattern. `HEAD` follows `GET`.
pub fn route_rule(method: &Method, path: &str) -> Option<RouteRule> {
    use Access::{KeysOnly, Operator, OperatorWhenHosted, Public, SelfHostOnly, Tenant, UsersOnly};
    use ProjectSource::{Handler, Organization, Path, Run, Selected};
    const NONE: ProjectSource = ProjectSource::None;

    let method = if method == Method::HEAD {
        "GET"
    } else {
        method.as_str()
    };
    match (method, path) {
        // ---- health and runs ------------------------------------------------
        ("GET", "/healthz" | "/v1/healthz") => rule(Tenant(None), Organization),
        (
            "GET",
            "/api/runs"
            | "/v1/runs"
            | "/api/citations/summary"
            | "/v1/citations/summary"
            | "/api/citations/trend"
            | "/v1/citations/trend"
            | "/api/visibility/trend"
            | "/v1/visibility/trend"
            | "/api/visibility/overall"
            | "/v1/visibility/overall"
            | "/api/visibility/sentiment"
            | "/v1/visibility/sentiment"
            | "/v1/comparisons"
            | "/v1/anomalies"
            | "/v1/analytics/citation-graph"
            | "/v1/analytics/heatmap"
            | "/v1/analytics/volatility"
            | "/v1/recommendations"
            | "/v1/recommendations/:id"
            | "/v1/recommendations/metrics"
            | "/v1/recommendations/intelligence"
            | "/v1/audit/runs"
            | "/v1/crawlers/metrics"
            | "/v1/crawlers/ratio",
        ) => rule(Tenant(Some(RUN_READ)), Selected),
        (
            "GET",
            "/api/runs/:id"
            | "/v1/runs/:id"
            | "/api/runs/:id/mentions"
            | "/v1/runs/:id/mentions"
            | "/api/runs/:id/citations"
            | "/v1/runs/:id/citations"
            | "/api/runs/:id/provenance"
            | "/v1/runs/:id/provenance"
            | "/api/runs/:id/responses"
            | "/v1/runs/:id/responses",
        ) => rule(Tenant(Some(RUN_READ)), Run),
        ("GET", "/v1/projects/:project_id/events") => {
            rule(Tenant(Some(RUN_READ)), Path("project_id"))
        }

        // ---- billable work ---------------------------------------------------
        ("POST", "/v1/prompt-runs" | "/v1/schedules/:id/run") => {
            rule(Tenant(Some(RUN_CREATE)), Selected)
        }
        ("POST", "/v1/setup/brand/suggest-competitors") => {
            rule(Tenant(Some(RUN_CREATE)), Selected)
        }
        ("POST", "/v1/prompts/suggest") => rule(Tenant(Some(PROMPT_CREATE)), Selected),

        // ---- analysis that calls no provider ---------------------------------
        ("POST", "/v1/recommendations/generate" | "/v1/audit") => {
            rule(Tenant(Some(RUN_CREATE)), Selected)
        }
        ("PATCH", "/v1/recommendations/:id/state") => rule(Tenant(Some(PROJECT_UPDATE)), Selected),

        // ---- brands, prompts, schedules, alert rules --------------------------
        ("GET", "/v1/brands" | "/v1/setup/brand") => rule(Tenant(Some(BRAND_READ)), Selected),
        ("PUT", "/v1/setup/brand") => rule(Tenant(Some(BRAND_UPDATE)), Selected),
        (
            "GET",
            "/v1/prompts"
            | "/v1/prompts/run-summary"
            | "/v1/prompts/kpi-trend"
            | "/v1/prompts/tag-summary"
            | "/v1/prompts/similarity-index"
            | "/v1/schedules"
            | "/v1/schedules/:id",
        ) => rule(Tenant(Some(PROMPT_READ)), Selected),
        ("POST", "/v1/prompts" | "/v1/schedules") => rule(Tenant(Some(PROMPT_CREATE)), Selected),
        ("PUT", "/v1/prompts/:id" | "/v1/schedules/:id") => {
            rule(Tenant(Some(PROMPT_UPDATE)), Selected)
        }
        ("DELETE", "/v1/prompts/:id" | "/v1/schedules/:id") => {
            rule(Tenant(Some(PROMPT_DELETE)), Selected)
        }
        ("GET", "/v1/alert-rules") => rule(Tenant(Some(WEBHOOK_READ)), Selected),
        ("POST", "/v1/alert-rules") => rule(Tenant(Some(WEBHOOK_CREATE)), Selected),
        ("PATCH", "/v1/alert-rules/:name") => rule(Tenant(Some(WEBHOOK_UPDATE)), Selected),
        ("DELETE", "/v1/alert-rules/:name") => rule(Tenant(Some(WEBHOOK_DELETE)), Selected),

        // ---- organization-wide reads ------------------------------------------
        ("GET", "/v1/setup/status") => rule(Tenant(Some(ORG_READ)), Organization),
        ("GET", "/v1/providers/openrouter/models") => rule(Tenant(Some(ORG_READ)), Organization),
        ("GET", "/v1/mcp/tools") => rule(Tenant(Some(ORG_READ)), Organization),
        // A static, read-only catalog: every member and hosted key may read it.
        ("GET", "/v1/suite/prompts") => rule(Tenant(Some(ORG_READ)), Organization),
        ("GET", "/v1/serve/status") => rule(Tenant(None), Organization),

        // ---- projects ---------------------------------------------------------
        ("GET", "/v1/projects") => rule(Tenant(Some(PROJECT_READ)), Organization),
        ("POST", "/v1/projects") => rule(UsersOnly(PROJECT_CREATE), Organization),
        ("GET", "/v1/projects/:id") => rule(Tenant(Some(PROJECT_READ)), Path("id")),
        ("POST", "/v1/projects/:id/archive") => rule(UsersOnly(PROJECT_ARCHIVE), Path("id")),

        // ---- billing and provider keys ----------------------------------------
        ("GET", "/v1/billing/credits") => rule(Tenant(Some(BILLING_READ)), Organization),
        ("POST", "/v1/billing/checkout" | "/v1/billing/credit-packs/checkout") => {
            rule(Tenant(Some(BILLING_UPDATE)), Organization)
        }
        ("POST", "/v1/billing/portal") => {
            rule(Tenant(Some(BILLING_PORTAL_ACCESS)), Organization)
        }
        ("GET", "/v1/projects/:project_id/providers/byo-key") => {
            rule(Tenant(Some(API_KEY_LIST)), Path("project_id"))
        }
        ("POST", "/v1/projects/:project_id/providers/byo-key") => {
            rule(UsersOnly(API_KEY_CREATE), Path("project_id"))
        }
        ("DELETE", "/v1/projects/:project_id/providers/byo-key") => {
            rule(UsersOnly(API_KEY_REVOKE), Path("project_id"))
        }
        ("GET", "/v1/analytics/byok" | "/api/v1/analytics/byok") => {
            rule(Tenant(Some(API_KEY_LIST)), Organization)
        }
        ("POST", "/v1/analytics/byok" | "/api/v1/analytics/byok") => {
            rule(UsersOnly(API_KEY_CREATE), Organization)
        }
        ("DELETE", "/v1/analytics/byok" | "/api/v1/analytics/byok") => {
            rule(UsersOnly(API_KEY_REVOKE), Organization)
        }
        (
            "POST",
            "/v1/analytics/byok/use-managed-default"
            | "/api/v1/analytics/byok/use-managed-default",
        ) => rule(UsersOnly(ORG_UPDATE), Organization),

        // ---- governed analytics ------------------------------------------------
        (
            "GET",
            "/v1/analytics/metrics"
            | "/api/v1/analytics/metrics"
            | "/v1/analytics/recipes"
            | "/api/v1/analytics/recipes"
            | "/v1/analytics/recipes/:recipe_id"
            | "/api/v1/analytics/recipes/:recipe_id",
        ) => rule(Tenant(Some(ORG_READ)), Handler),
        (
            "POST",
            "/v1/analytics/recipes/:recipe_id/run"
            | "/api/v1/analytics/recipes/:recipe_id/run"
            | "/v1/analytics/ask"
            | "/api/v1/analytics/ask",
        ) => rule(Tenant(Some(ORG_READ)), Handler),

        // ---- dashboards ---------------------------------------------------------
        (
            "GET",
            "/v1/dashboard-templates"
            | "/api/v1/dashboard-templates"
            | "/v1/dashboards"
            | "/api/v1/dashboards"
            | "/v1/dashboards/:id"
            | "/api/v1/dashboards/:id"
            | "/v1/dashboards/:id/data"
            | "/api/v1/dashboards/:id/data"
            | "/v1/dashboards/:id/share-links"
            | "/api/v1/dashboards/:id/share-links",
        ) => rule(Tenant(Some(ORG_READ)), Handler),
        (
            "POST",
            "/v1/dashboards"
            | "/api/v1/dashboards"
            | "/v1/dashboards/:id/duplicate"
            | "/api/v1/dashboards/:id/duplicate"
            | "/v1/dashboards/:id/pin"
            | "/api/v1/dashboards/:id/pin"
            | "/v1/dashboards/:id/unpin"
            | "/api/v1/dashboards/:id/unpin"
            | "/v1/dashboards/:id/widgets"
            | "/api/v1/dashboards/:id/widgets",
        ) => rule(Tenant(Some(PROJECT_UPDATE)), Handler),
        ("PATCH", "/v1/dashboards/:id" | "/api/v1/dashboards/:id")
        | (
            "PATCH",
            "/v1/dashboards/:id/widgets/:widget_id" | "/api/v1/dashboards/:id/widgets/:widget_id",
        )
        | ("PUT", "/v1/dashboards/:id/layout" | "/api/v1/dashboards/:id/layout")
        | ("DELETE", "/v1/dashboards/:id" | "/api/v1/dashboards/:id")
        | (
            "DELETE",
            "/v1/dashboards/:id/widgets/:widget_id" | "/api/v1/dashboards/:id/widgets/:widget_id",
        ) => rule(Tenant(Some(PROJECT_UPDATE)), Handler),
        ("POST", "/v1/dashboards/:id/share-links" | "/api/v1/dashboards/:id/share-links")
        | (
            "DELETE",
            "/v1/dashboards/:id/share-links/:link_id"
            | "/api/v1/dashboards/:id/share-links/:link_id",
        ) => rule(UsersOnly(PROJECT_UPDATE), Handler),

        // ---- hosted API keys only ------------------------------------------------
        ("POST", "/v1/crawlers/ingest") => rule(KeysOnly(PROJECT_UPDATE), Selected),
        ("POST", "/v1/grafana/crawlers/query") => rule(KeysOnly(RUN_READ), Selected),
        ("POST", "/v1/ingest/run") => rule(KeysOnly(RUN_CREATE), Selected),
        ("POST", "/v1/benchmark/contributions") => rule(KeysOnly(PROJECT_UPDATE), Selected),
        ("GET", "/v1/benchmark/leaderboard" | "/v1/benchmark/profile/:domain") => {
            rule(KeysOnly(ORG_READ), Organization)
        }
        ("GET", "/v1/entities/:domain") => rule(KeysOnly(ORG_READ), Organization),
        ("GET", "/v1/brands/:brand_id/accuracy") => rule(KeysOnly(BRAND_READ), Path("brand_id")),
        ("POST", "/v1/brands/:brand_id/accuracy/evaluate") => {
            rule(KeysOnly(RUN_CREATE), Path("brand_id"))
        }

        // ---- deployment-wide state ------------------------------------------------
        // A tenant's project key is not a deployment credential. ClickHouse
        // setup and the setup webhook probe (which signs
        // a request to any URL) belong to whoever runs the server; the density
        // check reports across every tenant.
        ("GET", "/v1/setup/clickhouse/status" | "/v1/benchmark/density-check")
        | ("POST", "/v1/setup/clickhouse/resume" | "/v1/setup/webhook/test")
        // Writes to the shared entity registry and domain claims: nothing ties
        // the named domain to the caller, and starting a claim expires other
        // open challenges for it.
        | ("POST", "/v1/entities" | "/v1/verification/start" | "/v1/verification/check") => {
            rule(SelfHostOnly, NONE)
        }
        (
            "POST",
            "/v1/setup/api-keys/:provider"
            | "/v1/setup/api-keys/:provider/revoke"
            | "/v1/setup/clickhouse/install"
            | "/v1/setup/clickhouse/connect",
        )
        | ("GET", "/v1/setup/clickhouse/install-stream" | "/v1/mcp/calls" | "/v1/mcp/stats")
        | ("GET", "/v1/account/sessions" | "/v1/account/mfa")
        | ("DELETE", "/v1/account/sessions/:session_id" | "/v1/account/mfa") => {
            rule(SelfHostOnly, NONE)
        }

        // ---- platform state: site analytics and the server's plugins -------------
        (
            "GET",
            "/v1/analytics/site-overview"
            | "/v1/analytics/funnels"
            | "/v1/plugins"
            | "/v1/marketplace/plugins",
        )
        | ("POST", "/v1/plugins/install" | "/v1/plugins/:id/upgrade")
        | ("DELETE", "/v1/plugins/:id") => rule(OperatorWhenHosted, NONE),

        // ---- operator key ----------------------------------------------------------
        (
            "GET",
            "/v1/operator/brands/:brand_id/accuracy"
            | "/v1/operator/config/benchmark-gate"
            | "/v1/operator/consent/events"
            | "/v1/operator/consent/kek-status"
            | "/v1/operator/consent/records"
            | "/v1/operator/contributions/density"
            | "/v1/operator/entities"
            | "/v1/operator/entities/:domain"
            | "/v1/operator/verification/throughput"
            | "/v1/disputes"
            | "/v1/orgs"
            | "/v1/orgs/:org_id"
            | "/v1/orgs/:org_id/billing"
            | "/v1/orgs/:org_id/billing/dunning"
            | "/v1/orgs/:org_id/billing/usage"
            | "/v1/orgs/:org_id/branding"
            | "/v1/orgs/:org_id/branding/domain/status"
            | "/v1/orgs/:org_id/brands"
            | "/v1/orgs/:org_id/cost"
            | "/v1/orgs/:org_id/notifications"
            | "/v1/orgs/:org_id/portal-scope"
            | "/v1/orgs/:org_id/sso"
            | "/v1/orgs/{org_id}/audit-log"
            | "/v1/orgs/{org_id}/audit-log/export"
            | "/v1/orgs/{org_id}/audit-log/retention"
            | "/v1/admin/orgs/:org_id/dsar"
            | "/v1/admin/orgs/:org_id/dsar/:request_id/export"
            | "/v1/admin/orgs/:org_id/impersonate"
            | "/v1/admin/orgs/:org_id/offboard",
        )
        | (
            "POST",
            "/v1/operator/entities/:domain/erase"
            | "/v1/operator/entities/:domain/override-verify"
            | "/v1/operator/entities/:domain/retrigger"
            | "/v1/operator/entities/:domain/revoke"
            | "/v1/disputes/:id/adjudicate"
            | "/v1/disputes/:id/approve"
            | "/v1/disputes/:id/gdpr-assess"
            | "/v1/disputes/:id/reject"
            | "/v1/disputes/:id/transfer"
            | "/v1/orgs"
            | "/v1/orgs/:org_id/branding/domain/verify"
            | "/v1/orgs/:org_id/brands/:brand_id/portal-grants"
            | "/v1/orgs/:org_id/import/bundle"
            | "/v1/orgs/:org_id/sso"
            | "/v1/admin/orgs/:org_id/dsar"
            | "/v1/admin/orgs/:org_id/dsar/:request_id/execute"
            | "/v1/admin/orgs/:org_id/impersonate"
            | "/v1/admin/orgs/:org_id/offboard"
            | "/v1/admin/orgs/:org_id/offboard/complete"
            | "/v1/admin/orgs/:org_id/offboard/shred",
        )
        | (
            "PUT",
            "/v1/operator/config/benchmark-gate"
            | "/v1/orgs/:org_id/branding"
            | "/v1/orgs/:org_id/branding/domain",
        )
        | ("PATCH", "/v1/orgs/:org_id/notifications/:notif_id/read")
        | (
            "DELETE",
            "/v1/admin/orgs/:org_id/impersonate/:grant_id"
            | "/v1/orgs/:org_id/branding/domain"
            | "/v1/orgs/:org_id/brands/:brand_id/portal-grants/:operator_id"
            | "/v1/orgs/:org_id/sso/:connector_id",
        ) => rule(Operator, NONE),

        // ---- workspace provisioning (Story 66.6) -------------------------------------
        // No tenant credential: the caller has no Anseo identity yet, so the
        // handler verifies the access token itself. Never behind tenant auth.
        ("POST", "/v1/workspaces" | "/api/v1/workspaces") => rule(Public, NONE),

        // ---- public -----------------------------------------------------------------
        (
            "GET",
            "/preferences/:token"
            | "/u/:token"
            | "/v1/auth/sso/callback"
            | "/v1/auth/sso/redirect"
            | "/v1/badge/:domain/:variant"
            | "/v1/badge/:domain/:variant/embed"
            | "/v1/benchmark/brands/leaderboard"
            | "/v1/disputes/:id"
            | "/v1/disputes/:id/events"
            | "/v1/shared/dashboards/:token"
            | "/api/v1/shared/dashboards/:token"
            | "/v1/verify/:token",
        )
        | (
            "POST",
            "/preferences/:token"
            | "/u/:token"
            | "/v1/auth/signup"
            | "/v1/auth/verify-email"
            | "/v1/disputes"
            | "/v1/site-events"
            | "/v1/verify/:token"
            | "/v1/webhooks/stripe"
            | "/v1/webhooks/workos"
            | "/v1/orgs/:org_id/billing/stripe-webhook",
        ) => rule(Public, NONE),
        _ => Option::None,
    }
}
