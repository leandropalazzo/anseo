//! Story 66.1 and 70.3 — authentication for the tenant surfaces.
//!
//! A self-host (legacy) deployment takes the unchanged project API-key path.
//!
//! A hosted (WorkOS) deployment accepts exactly one credential per request:
//!
//! * a `Bearer` token, verified and mapped to an Anseo operator, organization
//!   and role, run inside a transaction-local tenant scope; `operator` and
//!   `viewer` additionally need a brand grant for the project a request reads
//!   or changes; or
//! * a project API key, which acts with the `operator` role on its own project
//!   only.
//!
//! What either may reach is decided per route by
//! [`route_rule`](crate::middleware::route_access::route_rule).

use std::str::FromStr;

use anseo_core::access::{caps, CallerContext, Decision};
use anseo_core::{ProjectId, PromptRunId};
use anseo_storage::repositories::api_keys::ApiKeyScope;
use async_trait::async_trait;
use axum::body::Body;
use axum::extract::{FromRequestParts, MatchedPath, RawPathParams, Request, State};
use axum::http::{header::AUTHORIZATION, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;
use ulid::Ulid;
use uuid::Uuid;

use crate::extractors::project::{
    not_found_body, project_header_value, OrganizationRoute, ProjectScope, DEFAULT_PROJECT_SENTINEL,
};
use crate::extractors::resolve_project;
use crate::middleware::auth::{authenticate_api_key, require_api_key, AuthenticatedProject};
use crate::middleware::authz::CallerRoleSlug;
use crate::middleware::route_access::{route_rule, Access, ProjectSource, RouteRule};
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

/// Whether a slug is one of the five canonical Anseo roles. Not a second
/// definition: this is `workos_memberships::is_known_role` of the storage
/// crate, over its list `KNOWN_ROLES`, which provisioning, the webhook
/// receiver and the worker's membership sweep use too.
pub use anseo_storage::repositories::workos_memberships::is_known_role;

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
    /// The token verified, but Anseo knows no such user or organization.
    Unmapped,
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
            Self::Unmapped => (
                StatusCode::UNAUTHORIZED,
                "identity_unmapped",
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
        refused(status, error, detail)
    }
}

pub(crate) fn refused(status: StatusCode, error: &str, detail: &str) -> Response {
    (status, Json(json!({ "error": error, "detail": detail }))).into_response()
}

pub(crate) fn mixed_credentials() -> Response {
    refused(
        StatusCode::BAD_REQUEST,
        "mixed_credentials",
        "send either an access token or an API key, not both",
    )
}

fn key_forbidden() -> Response {
    refused(
        StatusCode::FORBIDDEN,
        "project_key_forbidden",
        "this API key is limited to its own project",
    )
}

fn unavailable(e: anseo_storage::Error) -> Rejection {
    tracing::error!(event = "auth.identity_lookup_failed", error = %e);
    Rejection::Unavailable
}

/// The routes a signed-in user may call, with the capability each needs.
///
/// Deny by default: a route with no user-facing [`route_rule`] is closed to
/// access tokens. `Some(None)` needs membership only.
pub fn route_capability(method: &Method, path: &str) -> Option<Option<&'static str>> {
    match route_rule(method, path)?.access {
        Access::Tenant(capability) => Some(capability),
        Access::UsersOnly(capability) => Some(Some(capability)),
        Access::KeysOnly(_)
        | Access::SelfHostOnly
        | Access::Operator
        | Access::OperatorWhenHosted
        | Access::Public => None,
    }
}

/// Map verified claims to an Anseo identity. Provisions nothing.
async fn resolve_identity(state: &AppState, claims: &AccessClaims) -> Result<Identity, Rejection> {
    let identity = state.storage.identity();
    let operator = identity
        .operator_by_workos_user_id(&claims.sub)
        .await
        .map_err(unavailable)?
        .ok_or(Rejection::Unmapped)?;
    if operator.deactivated {
        return Err(Rejection::Forbidden("this account is deactivated"));
    }

    // A WorkOS organization id is looked up, never parsed as a UUID.
    let org_id = match claims.org_id.as_deref() {
        Some(workos_org) => identity
            .org_by_workos_org_id(workos_org)
            .await
            .map_err(unavailable)?
            .ok_or(Rejection::Unmapped)?,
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

pub(crate) fn bearer_token(request: &Request<Body>) -> Option<&str> {
    let value = request.headers().get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value
        .trim_start()
        .split_once(|c: char| c.is_ascii_whitespace())?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
}

/// Whether any `Authorization` value uses the Bearer scheme, however it is
/// separated from the token and whether or not a token follows.
pub(crate) fn has_bearer(request: &Request<Body>) -> bool {
    request
        .headers()
        .get_all(AUTHORIZATION)
        .iter()
        .any(|value| {
            let value = value.as_bytes().trim_ascii_start();
            let scheme = value
                .split(|b| b.is_ascii_whitespace())
                .next()
                .unwrap_or_default();
            scheme.eq_ignore_ascii_case(b"bearer")
        })
}

pub(crate) fn has_api_key(request: &Request<Body>) -> bool {
    anseo_core::legacy_compat::header_with_fallback(request.headers(), anseo_core::API_KEY_HEADER)
        .is_some()
}

/// Roles that see only the brands granted to them. `owner` and `admin` see
/// every brand of the organization.
pub(crate) fn needs_brand_grant(role: &str) -> bool {
    matches!(role, "operator" | "viewer")
}

/// The rule of the matched route pattern.
fn matched_rule(request: &Request<Body>) -> Option<RouteRule> {
    let path = request.extensions().get::<MatchedPath>()?;
    route_rule(request.method(), path.as_str())
}

/// The value of the path parameter `name`.
async fn path_param(
    state: &AppState,
    request: Request<Body>,
    name: &str,
) -> Result<(Request<Body>, Option<String>), Response> {
    let (mut parts, body) = request.into_parts();
    let params = RawPathParams::from_request_parts(&mut parts, state)
        .await
        .map_err(IntoResponse::into_response)?;
    let value = params
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, v)| v.to_string());
    Ok((Request::from_parts(parts, body), value))
}

/// A project id written as a UUID or a ULID.
fn parse_project(raw: &str) -> Option<ProjectId> {
    Uuid::parse_str(raw)
        .map(|u| ProjectId(Ulid::from_bytes(*u.as_bytes())))
        .ok()
        .or_else(|| ProjectId::from_str(raw).ok())
}

/// The project of the run named in `:id`. Those handlers read by run id alone,
/// so the selected project does not bound them. `None` for a malformed id and
/// for a run this organization cannot see; the handler reads nothing for either.
async fn addressed_run_project(
    state: &AppState,
    request: Request<Body>,
) -> Result<(Request<Body>, Option<ProjectId>), Response> {
    let (request, raw) = path_param(state, request, "id").await?;
    let Some(run_id) = raw.and_then(|id| PromptRunId::from_str(&id).ok()) else {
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

/// The live project row as a request scope.
async fn scope_of(state: &AppState, id: ProjectId) -> Result<Option<ProjectScope>, Response> {
    Ok(state
        .storage
        .projects()
        .get_project(id)
        .await
        .map_err(|e| unavailable(e).into_response())?
        .map(|row| ProjectScope {
            id: row.id,
            name: row.name,
        }))
}

async fn owned_by(state: &AppState, org_id: Uuid, id: ProjectId) -> Result<bool, Response> {
    state
        .storage
        .identity()
        .project_in_org(org_id, id)
        .await
        .map_err(|e| unavailable(e).into_response())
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

fn authorize_scope(request: &mut Request<Body>, scope: ProjectScope) {
    request
        .extensions_mut()
        .insert(AuthenticatedProject(scope.id));
    request.extensions_mut().insert(scope);
}

/// Resolve the project a signed-in user's request targets, enforce brand grants
/// on it, and hand it to the handlers. Must run inside the caller's tenant
/// scope.
async fn authorize_project(
    state: &AppState,
    identity: &Identity,
    source: ProjectSource,
    mut request: Request<Body>,
) -> Result<Request<Body>, Response> {
    let restricted = needs_brand_grant(&identity.role_slug);
    let header = project_header_value(request.headers());
    match source {
        // Nothing is read by project before the handler decides. Name one only
        // if the caller may see it, for the handlers that cross-check it.
        ProjectSource::Organization | ProjectSource::Handler | ProjectSource::None => {
            if source == ProjectSource::Organization {
                request.extensions_mut().insert(OrganizationRoute);
            }
            if let Ok(scope) = resolve_project(&state.storage, None, header.as_deref()).await {
                if owned_by(state, identity.ctx.org_id, scope.id).await?
                    && (!restricted || require_brand_grant(state, identity, scope.id).await.is_ok())
                {
                    request
                        .extensions_mut()
                        .insert(AuthenticatedProject(scope.id));
                }
            }
        }
        ProjectSource::Selected | ProjectSource::Run => {
            // Never fall through: the legacy `/api` handlers would otherwise
            // read the boot-configured project.
            let scope = resolve_project(&state.storage, None, header.as_deref())
                .await
                .map_err(|_| not_found_body())?;
            // Named explicitly, as well as bounded by row security.
            if !owned_by(state, identity.ctx.org_id, scope.id).await? {
                return Err(not_found_body());
            }
            if restricted {
                require_brand_grant(state, identity, scope.id).await?;
            }
            authorize_scope(&mut request, scope);
            if source == ProjectSource::Run && restricted {
                let (returned, run_project) = addressed_run_project(state, request).await?;
                request = returned;
                if let Some(project_id) = run_project {
                    require_brand_grant(state, identity, project_id).await?;
                }
            }
        }
        ProjectSource::Path(name) => {
            let (returned, raw) = path_param(state, request, name).await?;
            request = returned;
            let id = raw
                .as_deref()
                .and_then(parse_project)
                .ok_or_else(not_found_body)?;
            if !owned_by(state, identity.ctx.org_id, id).await? {
                return Err(not_found_body());
            }
            if restricted {
                require_brand_grant(state, identity, id).await?;
            }
            request.extensions_mut().insert(AuthenticatedProject(id));
            if let Some(scope) = scope_of(state, id).await? {
                request.extensions_mut().insert(scope);
            }
        }
    }
    Ok(request)
}

/// Hold a hosted API key to its own project, whichever way the request names a
/// project. Must run inside the key's tenant and key scopes.
async fn bind_key_project(
    state: &AppState,
    org_id: Uuid,
    project_id: ProjectId,
    source: ProjectSource,
    mut request: Request<Body>,
) -> Result<Request<Body>, Response> {
    if !owned_by(state, org_id, project_id).await? {
        return Err(key_forbidden());
    }
    let scope = scope_of(state, project_id)
        .await?
        .ok_or_else(not_found_body)?;

    // A header may repeat the key's project and nothing else. A name this
    // organization cannot see resolves to nothing.
    if let Some(header) = project_header_value(request.headers()).filter(|h| {
        let h = h.trim();
        !h.is_empty() && !h.eq_ignore_ascii_case(DEFAULT_PROJECT_SENTINEL)
    }) {
        let named = resolve_project(&state.storage, None, Some(&header))
            .await
            .map_err(|_| not_found_body())?;
        if named.id != project_id {
            return Err(key_forbidden());
        }
    }

    match source {
        ProjectSource::Path(name) => {
            let (returned, raw) = path_param(state, request, name).await?;
            request = returned;
            if raw.as_deref().and_then(parse_project) != Some(project_id) {
                return Err(key_forbidden());
            }
        }
        ProjectSource::Run => {
            let (returned, run_project) = addressed_run_project(state, request).await?;
            request = returned;
            // The answer the run handlers give for a run that does not exist.
            if run_project.is_some_and(|p| p != project_id) {
                return Err(StatusCode::NOT_FOUND.into_response());
            }
        }
        ProjectSource::Organization
        | ProjectSource::Selected
        | ProjectSource::Handler
        | ProjectSource::None => {}
    }

    authorize_scope(&mut request, scope);
    Ok(request)
}

/// Identify the authenticated caller on the request, before any authorization.
fn identify(request: &mut Request<Body>, ctx: CallerContext, role: &str) {
    request.extensions_mut().insert(ctx);
    request
        .extensions_mut()
        .insert(CallerRoleSlug(role.to_string()));
}

/// The caller [`identify`] put on the request.
fn identified(request: &Request<Body>) -> Option<(CallerContext, String)> {
    let ctx = request.extensions().get::<CallerContext>().copied()?;
    let CallerRoleSlug(role) = request.extensions().get::<CallerRoleSlug>()?;
    Some((ctx, role.clone()))
}

/// Check a capability against the role matrix and the deployment's access
/// policy, which may narrow the matrix further.
async fn permit(
    state: &AppState,
    caller: Option<(CallerContext, String)>,
    capability: &str,
    denied: &'static str,
) -> Result<(), Response> {
    let Some((ctx, role)) = caller else {
        return Err(Rejection::Forbidden(denied).into_response());
    };
    if !role_permits(&role, capability) {
        return Err(Rejection::Forbidden(denied).into_response());
    }
    match anseo_storage::tenant::with_org(ctx.org_id, state.policy.authorize(&ctx, capability))
        .await
    {
        Decision::Allow { .. } => Ok(()),
        Decision::Deny { .. } => Err(Rejection::Forbidden(denied).into_response()),
        Decision::Unavailable => Err(Rejection::Unavailable.into_response()),
    }
}

/// A hosted project API key: the `operator` role, on the key's project only.
async fn hosted_key_request(state: AppState, mut request: Request<Body>, next: Next) -> Response {
    let key = match authenticate_api_key(&state, request.headers()).await {
        Ok(key) => key,
        Err(status) => return status.into_response(),
    };
    let ApiKeyScope { org_id, project_id } = key.scope;
    identify(
        &mut request,
        CallerContext {
            org_id,
            operator_id: None,
        },
        "operator",
    );
    const CLOSED: &str = "this route is not available to API keys";
    let Some(rule) = matched_rule(&request) else {
        return Rejection::Forbidden(CLOSED).into_response();
    };
    let capability = match rule.access {
        Access::Tenant(capability) => capability,
        Access::KeysOnly(capability) => Some(capability),
        Access::UsersOnly(_)
        | Access::SelfHostOnly
        | Access::Operator
        | Access::OperatorWhenHosted
        | Access::Public => return Rejection::Forbidden(CLOSED).into_response(),
    };
    if let Some(cap) = capability {
        let denied = "this API key does not permit this action";
        if let Err(response) = permit(&state, identified(&request), cap, denied).await {
            return response;
        }
    }

    let project_uuid = Uuid::from_bytes(project_id.0.to_bytes());
    let inner = state.clone();
    let response = anseo_storage::tenant::with_org(
        org_id,
        anseo_storage::key_scope::with_key_project(project_uuid, async move {
            let request =
                match bind_key_project(&inner, org_id, project_id, rule.project, request).await {
                    Ok(request) => request,
                    Err(response) => return response,
                };
            next.run(request).await
        }),
    )
    .await;
    key.touch_last_used(&state);
    response
}

/// Refuses a Bearer token sent together with an API key. Mounted in front of
/// the operator-key surfaces of a hosted deployment.
pub async fn refuse_mixed_credentials(request: Request<Body>, next: Next) -> Response {
    if has_bearer(&request) && has_api_key(&request) {
        return mixed_credentials();
    }
    next.run(request).await
}

/// Authentication for the tenant surfaces.
pub async fn require_tenant_auth(
    State(state): State<AppState>,
    mut request: Request<Body>,
    next: Next,
) -> Response {
    let token = bearer_token(&request).map(str::to_owned);
    if state.auth_provider.is_workos() && has_api_key(&request) {
        if has_bearer(&request) {
            return mixed_credentials();
        }
        return hosted_key_request(state, request, next).await;
    }
    let (Some(verifier), Some(token), false) = (state.workos.clone(), token, has_api_key(&request))
    else {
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
    identify(&mut request, identity.ctx, &identity.role_slug);

    let rule = matched_rule(&request);
    let capability = request
        .extensions()
        .get::<MatchedPath>()
        .and_then(|path| route_capability(request.method(), path.as_str()));
    let (Some(rule), Some(capability)) = (rule, capability) else {
        return Rejection::Forbidden("this route is not available to signed-in users")
            .into_response();
    };
    let org_id = identity.ctx.org_id;
    if let Some(cap) = capability {
        let denied = "your role does not permit this action";
        if let Err(response) = permit(&state, identified(&request), cap, denied).await {
            return response;
        }
    }

    anseo_storage::tenant::with_org(org_id, async move {
        // Membership-only routes read no brand data.
        if capability.is_some() {
            request = match authorize_project(&state, &identity, rule.project, request).await {
                Ok(request) => request,
                Err(response) => return response,
            };
        } else {
            request.extensions_mut().insert(OrganizationRoute);
        }
        next.run(request).await
    })
    .await
}
