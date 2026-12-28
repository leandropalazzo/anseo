//! Story 66.1 — WorkOS access-token authentication for the tenant `/v1`
//! surface.
//!
//! A request carrying a project API key takes the unchanged API-key path. With
//! a WorkOS verifier configured, a `Bearer` token is verified, mapped to an
//! Anseo operator, organization and role, limited to the routes in
//! [`route_capability`], and run inside a transaction-local tenant scope.
//! `operator` and `viewer` additionally need a brand grant for the project a
//! request reads or changes.

use std::str::FromStr;

use anseo_core::access::{caps, CallerContext, Decision};
use anseo_core::{ProjectId, PromptRunId};
use async_trait::async_trait;
use axum::body::Body;
use axum::extract::{FromRequestParts, MatchedPath, RawPathParams, Request, State};
use axum::http::{header::AUTHORIZATION, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

use crate::extractors::project::{not_found_body, project_header_value};
use crate::extractors::resolve_project;
use crate::middleware::auth::{require_api_key, AuthenticatedProject};
use crate::middleware::authz::CallerRoleSlug;
use crate::AppState;

/// The claims of a verified access token that identity resolution reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessClaims {
    /// Identity provider user id.
    pub sub: String,
    /// Identity provider organization id, when one is selected.
    pub org_id: Option<String>,
    /// Role slug of the selected membership.
    pub role: Option<String>,
}

/// Why a token was refused. Logged, never returned to the caller.
#[derive(Debug, Clone)]
pub struct TokenRejected(pub String);

/// Port for access-token verification. Implementations must validate the
/// signature, issuer, client binding and lifetime before returning claims.
#[async_trait]
pub trait AccessTokenVerifier: Send + Sync {
    async fn verify(&self, token: &str) -> Result<AccessClaims, TokenRejected>;
}

#[cfg(feature = "workos")]
#[async_trait]
impl AccessTokenVerifier for anseo_authn::WorkOsTokenVerifier {
    async fn verify(&self, token: &str) -> Result<AccessClaims, TokenRejected> {
        let claims = anseo_authn::WorkOsTokenVerifier::verify(self, token)
            .await
            .map_err(|e| TokenRejected(e.to_string()))?;
        Ok(AccessClaims {
            sub: claims.sub,
            org_id: claims.org_id,
            role: claims.role,
        })
    }
}

/// Whether `slug` is one of the five canonical Anseo roles.
pub fn is_known_role(slug: &str) -> bool {
    matches!(slug, "owner" | "admin" | "billing" | "operator" | "viewer")
}

/// Every capability slug. Owner and admin grants are bounded by this list, so
/// an unknown slug is refused for every role.
const KNOWN_CAPABILITIES: &[&str] = &[
    caps::ORG_READ,
    caps::ORG_UPDATE,
    caps::ORG_DELETE,
    caps::ORG_MFA_POLICY_SET,
    caps::MEMBER_LIST,
    caps::MEMBER_INVITE,
    caps::MEMBER_DEACTIVATE,
    caps::MEMBER_ROLE_ASSIGN,
    caps::BILLING_READ,
    caps::BILLING_UPDATE,
    caps::BILLING_PORTAL_ACCESS,
    caps::PROJECT_CREATE,
    caps::PROJECT_READ,
    caps::PROJECT_UPDATE,
    caps::PROJECT_DELETE,
    caps::PROJECT_ARCHIVE,
    caps::BRAND_CREATE,
    caps::BRAND_READ,
    caps::BRAND_UPDATE,
    caps::BRAND_DELETE,
    caps::PROMPT_CREATE,
    caps::PROMPT_READ,
    caps::PROMPT_UPDATE,
    caps::PROMPT_DELETE,
    caps::RUN_CREATE,
    caps::RUN_READ,
    caps::API_KEY_CREATE,
    caps::API_KEY_REVOKE,
    caps::API_KEY_LIST,
    caps::WEBHOOK_CREATE,
    caps::WEBHOOK_UPDATE,
    caps::WEBHOOK_DELETE,
    caps::WEBHOOK_READ,
    caps::AUDIT_READ,
    caps::BRAND_GRANT_MANAGE,
];

/// Whether the role may use the capability. Unknown slugs are refused.
///
/// Mirrors the RBAC matrix; `tests/workos_auth.rs` checks the two agree.
pub fn role_permits(role: &str, capability: &str) -> bool {
    use caps::*;
    if !KNOWN_CAPABILITIES.contains(&capability) {
        return false;
    }
    match role {
        "owner" => true,
        "admin" => !matches!(
            capability,
            ORG_DELETE | BILLING_UPDATE | BILLING_PORTAL_ACCESS
        ),
        "billing" => matches!(
            capability,
            ORG_READ | BILLING_READ | BILLING_UPDATE | BILLING_PORTAL_ACCESS
        ),
        "operator" => matches!(
            capability,
            ORG_READ
                | MEMBER_LIST
                | PROJECT_CREATE
                | PROJECT_READ
                | PROJECT_UPDATE
                | PROJECT_ARCHIVE
                | BRAND_READ
                | PROMPT_CREATE
                | PROMPT_READ
                | PROMPT_UPDATE
                | PROMPT_DELETE
                | RUN_CREATE
                | RUN_READ
                | API_KEY_CREATE
                | API_KEY_REVOKE
                | API_KEY_LIST
                | WEBHOOK_CREATE
                | WEBHOOK_UPDATE
                | WEBHOOK_DELETE
                | WEBHOOK_READ
        ),
        "viewer" => matches!(
            capability,
            ORG_READ
                | MEMBER_LIST
                | PROJECT_READ
                | BRAND_READ
                | PROMPT_READ
                | RUN_READ
                | API_KEY_LIST
                | WEBHOOK_READ
        ),
        _ => false,
    }
}

/// A resolved, authorized-to-enter caller.
struct Identity {
    ctx: CallerContext,
    role_slug: String,
}

#[derive(Debug, Clone, Copy)]
enum Rejection {
    Unauthenticated,
    Forbidden(&'static str),
    OrganizationSelectionRequired,
    Unavailable,
}

impl IntoResponse for Rejection {
    fn into_response(self) -> Response {
        let (status, error, detail) = match self {
            Self::Unauthenticated => (
                StatusCode::UNAUTHORIZED,
                "auth_invalid",
                "authentication failed",
            ),
            Self::Forbidden(detail) => (StatusCode::FORBIDDEN, "auth_forbidden", detail),
            Self::OrganizationSelectionRequired => (
                StatusCode::CONFLICT,
                "organization_selection_required",
                "select an organization and sign in again",
            ),
            Self::Unavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                "service_unavailable",
                "identity lookup failed",
            ),
        };
        (status, Json(json!({ "error": error, "detail": detail }))).into_response()
    }
}

fn unavailable(e: anseo_storage::Error) -> Rejection {
    tracing::error!(event = "auth.identity_lookup_failed", error = %e);
    Rejection::Unavailable
}

/// The routes a signed-in user may call, with the capability each needs.
///
/// Deny by default: a route absent here is closed to access tokens even though
/// API keys can reach it. Only routes whose data access honours the tenant
/// scope belong in this table. `Some(None)` needs membership only.
pub fn route_capability(method: &Method, path: &str) -> Option<Option<&'static str>> {
    use caps::*;
    let method = if method == Method::HEAD {
        "GET"
    } else {
        method.as_str()
    };
    let capability = match (method, path) {
        ("GET", "/v1/healthz") => return Some(None),
        (
            "GET",
            "/v1/runs"
            | "/v1/runs/:id"
            | "/v1/runs/:id/mentions"
            | "/v1/runs/:id/citations"
            | "/v1/runs/:id/provenance"
            | "/v1/runs/:id/responses"
            | "/v1/citations/summary"
            | "/v1/citations/trend"
            | "/v1/visibility/trend"
            | "/v1/visibility/overall"
            | "/v1/visibility/sentiment"
            | "/v1/comparisons"
            | "/v1/anomalies"
            | "/v1/analytics/citation-graph"
            | "/v1/analytics/heatmap"
            | "/v1/analytics/volatility"
            | "/v1/recommendations"
            | "/v1/recommendations/:id"
            | "/v1/recommendations/metrics"
            | "/v1/recommendations/intelligence",
        ) => RUN_READ,
        ("GET", "/v1/brands") => BRAND_READ,
        (
            "GET",
            "/v1/prompts"
            | "/v1/prompts/run-summary"
            | "/v1/prompts/kpi-trend"
            | "/v1/prompts/tag-summary"
            | "/v1/schedules"
            | "/v1/schedules/:id",
        ) => PROMPT_READ,
        ("POST", "/v1/prompts") => PROMPT_CREATE,
        ("PUT", "/v1/prompts/:id") => PROMPT_UPDATE,
        ("DELETE", "/v1/prompts/:id") => PROMPT_DELETE,
        ("GET", "/v1/alert-rules") => WEBHOOK_READ,
        ("POST", "/v1/alert-rules") => WEBHOOK_CREATE,
        ("PATCH", "/v1/alert-rules/:name") => WEBHOOK_UPDATE,
        ("DELETE", "/v1/alert-rules/:name") => WEBHOOK_DELETE,
        ("PATCH", "/v1/recommendations/:id/state") => PROJECT_UPDATE,
        _ => return None,
    };
    Some(Some(capability))
}

/// Map verified claims to an Anseo identity. Provisions nothing.
async fn resolve_identity(state: &AppState, claims: &AccessClaims) -> Result<Identity, Rejection> {
    let identity = state.storage.identity();
    let operator = identity
        .operator_by_workos_user_id(&claims.sub)
        .await
        .map_err(unavailable)?
        .ok_or(Rejection::Unauthenticated)?;
    if operator.deactivated {
        return Err(Rejection::Forbidden("this account is deactivated"));
    }

    // A WorkOS organization id is looked up, never parsed as a UUID.
    let org_id = match claims.org_id.as_deref() {
        Some(workos_org) => identity
            .org_by_workos_org_id(workos_org)
            .await
            .map_err(unavailable)?
            .ok_or(Rejection::Unauthenticated)?,
        None => match identity
            .member_orgs(operator.id, 2)
            .await
            .map_err(unavailable)?
            .as_slice()
        {
            [only] => *only,
            _ => return Err(Rejection::OrganizationSelectionRequired),
        },
    };

    let db_role = state
        .storage
        .orgs()
        .member_role(org_id, operator.id)
        .await
        .map_err(unavailable)?
        .ok_or(Rejection::Forbidden("not a member of this organization"))?;

    // A token naming an organization must carry an approved role. Without an
    // organization AuthKit has no membership role to send.
    match claims.role.as_deref() {
        Some(slug) if !is_known_role(slug) => {
            return Err(Rejection::Forbidden("role is not recognised"))
        }
        None if claims.org_id.is_some() => return Err(Rejection::Forbidden("role is missing")),
        _ => {}
    }
    if !is_known_role(&db_role) {
        return Err(Rejection::Forbidden("role is not recognised"));
    }
    if let Some(token_role) = claims.role.as_deref().filter(|r| *r != db_role) {
        tracing::warn!(
            event = "auth.role_mismatch",
            operator_id = %operator.id,
            org_id = %org_id,
            token_role,
            db_role = %db_role,
            "token role differs from the stored membership; using the stored role"
        );
    }

    Ok(Identity {
        ctx: CallerContext {
            org_id,
            operator_id: Some(operator.id),
        },
        role_slug: db_role,
    })
}

fn bearer_token(request: &Request<Body>) -> Option<&str> {
    let value = request.headers().get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
}

fn has_api_key(request: &Request<Body>) -> bool {
    ["x-anseo-api-key", "x-opengeo-api-key"]
        .iter()
        .any(|h| request.headers().contains_key(*h))
}

/// Roles that see only the brands granted to them. `owner` and `admin` see
/// every brand of the organization.
fn needs_brand_grant(role: &str) -> bool {
    matches!(role, "operator" | "viewer")
}

async fn require_brand_grant(
    state: &AppState,
    identity: &Identity,
    project_id: ProjectId,
) -> Result<(), Response> {
    let Some(operator_id) = identity.ctx.operator_id else {
        return Ok(());
    };
    match state
        .storage
        .identity()
        .has_brand_grant(identity.ctx.org_id, operator_id, project_id)
        .await
    {
        Ok(true) => Ok(()),
        Ok(false) => Err(Rejection::Forbidden("you have no access to this brand").into_response()),
        Err(e) => Err(unavailable(e).into_response()),
    }
}

/// The project of the run a `/v1/runs/:id…` request addresses. Those handlers
/// read by run id alone, so the selected project does not bound them. `None`
/// for other routes and for a run this organization cannot see.
async fn addressed_run_project(
    state: &AppState,
    request: Request<Body>,
) -> Result<(Request<Body>, Option<ProjectId>), Response> {
    let is_run_route = request
        .extensions()
        .get::<MatchedPath>()
        .is_some_and(|p| p.as_str().starts_with("/v1/runs/:id"));
    if !is_run_route {
        return Ok((request, None));
    }
    let (mut parts, body) = request.into_parts();
    let params = RawPathParams::from_request_parts(&mut parts, state)
        .await
        .map_err(IntoResponse::into_response)?;
    let run_id = params
        .iter()
        .find(|(name, _)| *name == "id")
        .and_then(|(_, id)| PromptRunId::from_str(id).ok());
    let request = Request::from_parts(parts, body);
    // A malformed id is refused by the handler, which reads nothing for it.
    let Some(run_id) = run_id else {
        return Ok((request, None));
    };
    let Some(run) = state
        .storage
        .prompt_runs()
        .get(run_id)
        .await
        .map_err(|e| unavailable(e).into_response())?
    else {
        return Ok((request, None));
    };
    let prompt = state
        .storage
        .prompts()
        .get(run.prompt_id)
        .await
        .map_err(|e| unavailable(e).into_response())?
        .ok_or_else(|| Rejection::Forbidden("you have no access to this brand").into_response())?;
    Ok((request, Some(prompt.project_id)))
}

/// Resolve the project the request targets, enforce brand grants on it, and
/// hand it to the handlers that read [`AuthenticatedProject`]. Must run inside
/// the caller's tenant scope.
async fn authorize_project(
    state: &AppState,
    identity: &Identity,
    request: Request<Body>,
) -> Result<Request<Body>, Response> {
    let restricted = needs_brand_grant(&identity.role_slug);
    let header = project_header_value(request.headers());
    let mut request = match resolve_project(&state.storage, None, header.as_deref()).await {
        Ok(scope) => {
            if restricted {
                require_brand_grant(state, identity, scope.id).await?;
            }
            let mut request = request;
            request
                .extensions_mut()
                .insert(AuthenticatedProject(scope.id));
            request
        }
        // `project_header_guard` answers the same. A restricted role stops
        // here so that no request reaches a handler without a grant check.
        Err(_) if restricted => return Err(not_found_body()),
        Err(_) => request,
    };
    if restricted {
        let (returned, run_project) = addressed_run_project(state, request).await?;
        request = returned;
        if let Some(project_id) = run_project {
            require_brand_grant(state, identity, project_id).await?;
        }
    }
    Ok(request)
}

/// Authentication for the tenant `/v1` surface.
pub async fn require_tenant_auth(
    State(state): State<AppState>,
    mut request: Request<Body>,
    next: Next,
) -> Response {
    let verifier = state.workos.clone();
    let token = bearer_token(&request).map(str::to_owned);
    let (Some(verifier), Some(token), false) = (verifier, token, has_api_key(&request)) else {
        return require_api_key(State(state), request, next)
            .await
            .into_response();
    };

    let claims = match verifier.verify(&token).await {
        Ok(claims) => claims,
        Err(TokenRejected(reason)) => {
            tracing::info!(event = "auth.token_rejected", error = %reason);
            return Rejection::Unauthenticated.into_response();
        }
    };
    let identity = match resolve_identity(&state, &claims).await {
        Ok(identity) => identity,
        Err(rejection) => return rejection.into_response(),
    };

    let path = request.extensions().get::<MatchedPath>();
    let Some(capability) = path.and_then(|path| route_capability(request.method(), path.as_str()))
    else {
        return Rejection::Forbidden("this route is not available to signed-in users")
            .into_response();
    };
    let org_id = identity.ctx.org_id;
    if let Some(cap) = capability {
        if !role_permits(&identity.role_slug, cap) {
            return Rejection::Forbidden("your role does not permit this action").into_response();
        }
        // The deployment's access policy may narrow the matrix further.
        let decision =
            anseo_storage::tenant::with_org(org_id, state.policy.authorize(&identity.ctx, cap))
                .await;
        match decision {
            Decision::Allow { .. } => {}
            Decision::Deny { .. } => {
                return Rejection::Forbidden("your role does not permit this action")
                    .into_response()
            }
            Decision::Unavailable => return Rejection::Unavailable.into_response(),
        }
    }

    anseo_storage::tenant::with_org(org_id, async move {
        // Membership-only routes read no brand data.
        if capability.is_some() {
            request = match authorize_project(&state, &identity, request).await {
                Ok(request) => request,
                Err(response) => return response,
            };
        }
        request.extensions_mut().insert(identity.ctx);
        request
            .extensions_mut()
            .insert(CallerRoleSlug(identity.role_slug));
        next.run(request).await
    })
    .await
}
