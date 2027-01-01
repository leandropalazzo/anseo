//! Story 66.6 — `POST /v1/workspaces` (and `/api/v1/workspaces`): the only code
//! path that gives a WorkOS identity a workspace.
//!
//! Mounted only in a WorkOS deployment. It runs outside the tenant route flow
//! because the caller has no Anseo identity yet: it verifies the access token
//! itself (the same verifier as every other route) and applies its own rules.
//! Nothing is written to the database unless every check passes.
//!
//! Order: credentials, switch, rate limit, request body, Turnstile, deleted
//! or deactivated caller, WorkOS user and verified email, existing operator,
//! WorkOS memberships and invitations, then join or create. A deleted or
//! deactivated caller is refused before WorkOS is asked anything, so the
//! answer does not depend on what WorkOS says about a user it may no longer
//! know. Both early checks read only the rows of the WorkOS user id in the
//! caller's own verified token, so they tell a caller nothing about anyone
//! else.
//!
//! To create a workspace the request first creates a WorkOS organization and
//! an owner membership there, and no database transaction spans those calls.
//! So a request can end while WorkOS has an organization that no workspace is
//! bound to. Everything from the first look for that organization to the
//! answer runs inside [`OwnWorkspace::attempt`], and [`own_workspace`] hands
//! every result of it, an answer or a refusal, to [`OwnWorkspace::settle`].
//! That one function deletes the organization, names it in the warning
//! `provisioning.workos_organization_left`, or does nothing; its doc has the
//! rules. Both run in a task of their own, so a caller who closes the
//! connection does not cut them off. One case is out of reach: when the API
//! process stops during a request, or the attempt panics, nothing is logged.
//!
//! The membership state read from WorkOS is stored with a time from the API
//! clock, and membership events carry a time from the WorkOS clock. The API
//! host therefore needs a synchronized clock (for example NTP); the storage
//! module `workspace_provisioning` says what a difference does and which
//! margin is applied.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::header::{AUTHORIZATION, RETRY_AFTER};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tracing::Instrument;
use uuid::Uuid;

use anseo_storage::repositories::identity::LinkedOperator;
use anseo_storage::repositories::workos_sync::is_deleted_user;
use anseo_storage::repositories::workspace_provisioning::{
    NewWorkspace, ProvisionOutcome, SeenMembership, WorkosPerson, WorkspaceMembership,
};

use crate::middleware::workos_auth::{
    bearer_token, has_api_key, has_bearer, is_known_role, mixed_credentials, refused, AccessClaims,
    TokenRejected,
};
use crate::provisioning::turnstile::Challenge;
use crate::provisioning::workos_api::{Membership, Unavailable, User, WorkosApi};
use crate::provisioning::Enabled;
use crate::AppState;

const MAX_BODY_BYTES: usize = 8 * 1024;
const MAX_NAME_CHARS: usize = 80;
const OWNER: &str = "owner";

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/workspaces", post(provision_workspace))
        .route("/api/v1/workspaces", post(provision_workspace))
}

#[derive(Debug, Default, Deserialize)]
struct ProvisionRequest {
    workspace_name: Option<String>,
    turnstile_token: Option<String>,
}

#[derive(Debug, Serialize)]
struct WorkspaceResponse {
    org_id: Uuid,
    organization_slug: String,
    role: String,
    /// The WorkOS organization of the workspace, when it has one.
    workos_organization_id: Option<String>,
    /// The token does not name that organization; refresh the session into it.
    session_refresh_required: bool,
}

/// A refusal, already rendered.
type Refusal = Response;

fn forbidden(code: &str, detail: &str) -> Refusal {
    refused(StatusCode::FORBIDDEN, code, detail)
}

fn unauthenticated() -> Refusal {
    refused(
        StatusCode::UNAUTHORIZED,
        "auth_invalid",
        "authentication failed",
    )
}

fn unavailable() -> Refusal {
    refused(
        StatusCode::SERVICE_UNAVAILABLE,
        "service_unavailable",
        "workspace provisioning is temporarily unavailable",
    )
}

fn storage_failed(e: anseo_storage::Error) -> Refusal {
    tracing::error!(event = "provisioning.storage_failed", error = %e);
    unavailable()
}

impl From<Unavailable> for Response {
    fn from(_: Unavailable) -> Self {
        unavailable()
    }
}

fn account_deactivated() -> Refusal {
    forbidden("account_deactivated", "this account is deactivated")
}

fn membership_removed() -> Refusal {
    forbidden(
        "membership_removed",
        "your access to the workspace was removed",
    )
}

fn invitation_pending() -> Refusal {
    (
        StatusCode::CONFLICT,
        Json(json!({
            "error": "invitation_pending",
            "detail": "accept your invitation to join the organization",
            "redirect_to": "/invite",
        })),
    )
        .into_response()
}

fn rate_limited(retry_after: u64) -> Refusal {
    let mut response = refused(
        StatusCode::TOO_MANY_REQUESTS,
        "rate_limited",
        "too many workspace provisioning attempts",
    );
    response
        .headers_mut()
        .insert(RETRY_AFTER, HeaderValue::from(retry_after));
    response
}

async fn provision_workspace(State(state): State<AppState>, request: Request<Body>) -> Response {
    provision(state, request).await.unwrap_or_else(|r| r)
}

/// The single Bearer token of a request that carries no API key. Synchronous:
/// a borrowed request body must not be held across an await.
fn access_token(request: &Request<Body>) -> Result<String, Refusal> {
    if has_api_key(request) {
        return Err(if has_bearer(request) {
            mixed_credentials()
        } else {
            unauthenticated()
        });
    }
    if request.headers().get_all(AUTHORIZATION).iter().count() != 1 {
        return Err(unauthenticated());
    }
    bearer_token(request)
        .map(str::to_owned)
        .ok_or_else(unauthenticated)
}

async fn authenticate(state: &AppState, token: &str) -> Result<AccessClaims, Refusal> {
    let verifier = state.workos.as_ref().ok_or_else(unauthenticated)?;
    verifier
        .verify(token)
        .await
        .map_err(|TokenRejected(reason)| {
            tracing::info!(event = "auth.token_rejected", error = %reason);
            unauthenticated()
        })
}

async fn provision(state: AppState, request: Request<Body>) -> Result<Response, Refusal> {
    let token = access_token(&request)?;
    let claims = authenticate(&state, &token).await?;
    let Some(enabled) = state.provisioning.shared() else {
        return Err(forbidden(
            "provisioning_disabled",
            "self-serve workspace creation is not open",
        ));
    };

    let peer: Option<IpAddr> = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0.ip());
    let client_ip = enabled.client_ip.client_ip(peer, request.headers());

    // Read before limiting: a user who already has a workspace is replaying,
    // not creating, and gets the generous ceiling.
    let operator = state
        .storage
        .identity()
        .operator_by_workos_user_id(&claims.sub)
        .await
        .map_err(storage_failed)?;
    let existing = match operator {
        Some(operator) if !operator.deactivated => membership(&state, operator, &claims).await?,
        _ => None,
    };
    enabled
        .rate_limit(existing.is_some(), &claims.sub, client_ip)
        .map_err(rate_limited)?;

    let body = axum::body::to_bytes(request.into_body(), MAX_BODY_BYTES)
        .await
        .map_err(|_| invalid_request())?;
    let body: ProvisionRequest = if body.is_empty() {
        ProvisionRequest::default()
    } else {
        serde_json::from_slice(&body).map_err(|_| invalid_request())?
    };
    let requested_name = body
        .workspace_name
        .as_deref()
        .map(validate_name)
        .transpose()?;

    let token = body.turnstile_token.unwrap_or_default();
    match enabled.turnstile.verify(&token, client_ip).await {
        Challenge::Passed => {}
        Challenge::Failed => {
            return Err(forbidden(
                "challenge_failed",
                "the verification challenge failed; try again",
            ))
        }
        Challenge::Unavailable => return Err(unavailable()),
    }

    // Refuse a deleted or deactivated caller before calling WorkOS: WorkOS
    // may no longer know the user, and no organization must be created there.
    // A deactivated operator is refused whatever WorkOS would say. A user
    // deleted in WorkOS before any operator was mapped to them has a tombstone
    // and no operator row. Only the caller's own rows are read, by the user id
    // of their verified token. The write paths check again under the per-user
    // lock, for a deletion that commits during this request.
    let refused_for_good = match operator {
        Some(operator) => operator.deactivated,
        None => is_deleted_user(state.storage.pool(), &claims.sub)
            .await
            .map_err(|e| storage_failed(e.into()))?,
    };
    if refused_for_good {
        return Err(account_deactivated());
    }

    let user = enabled
        .workos
        .user(&claims.sub)
        .await?
        .ok_or_else(unauthenticated)?;
    if !user.email_verified || user.email.trim().is_empty() {
        return Err(forbidden(
            "email_not_verified",
            "verify your email address first",
        ));
    }

    if let Some(operator) = operator {
        let existing = existing.ok_or_else(membership_removed)?;
        return respond(&state, StatusCode::OK, operator, existing, &claims).await;
    }

    let display_name = display_name(&user);
    let person = WorkosPerson {
        workos_user_id: &claims.sub,
        email: user.email.trim(),
        display_name: display_name.as_deref(),
    };

    // The API clock before the first read of WorkOS memberships. This code
    // takes it that every change WorkOS made before this moment is in what it
    // answers from here on (NOT verified against the real WorkOS API). So a
    // membership event created earlier is older than that state, and one
    // created later is newer. The current time at the write would make a real
    // change during the request look old. Storage subtracts a safety margin
    // from it (`SEEN_AT_SAFETY_MARGIN_SECS`), because this clock and the
    // WorkOS clock can differ.
    let seen_at = chrono::Utc::now();
    let memberships = enabled.workos.memberships(&claims.sub).await?;
    let mut invited = invitations(&state, &enabled.workos, &claims, &user, &memberships).await?;

    // Map only known role names. An active membership with an unknown or
    // missing role grants nothing and removes nothing: it is skipped with a
    // warning, and the other memberships are applied as usual.
    let mut unknown_role = false;
    invited.joins.retain(|join| {
        let known = is_known_role(&join.role);
        if !known {
            unknown_role = true;
            tracing::warn!(
                event = "workspace_provisioning.unknown_role",
                workos_user_id = %claims.sub,
                "WorkOS membership role is not recognised; membership not applied"
            );
        }
        known
    });
    if invited.joins.is_empty() && unknown_role {
        return Err(forbidden("unknown_role", "role is not recognised"));
    }

    if !invited.joins.is_empty() {
        let seen: Vec<SeenMembership<'_>> = invited
            .joins
            .iter()
            .map(|join| SeenMembership {
                membership_id: &join.membership_id,
                workos_org_id: &join.workos_org_id,
                role: &join.role,
            })
            .collect();
        let outcome = state
            .storage
            .workspace_provisioning()
            .join_organizations(person, &seen, seen_at)
            .await
            .map_err(storage_failed)?;
        return finish(&state, outcome, StatusCode::OK, &claims).await;
    }
    if invited.pending {
        return Err(invitation_pending());
    }
    if invited.removed {
        return Err(membership_removed());
    }

    let name = requested_name.unwrap_or_else(|| default_name(&user));
    let request = OwnWorkspace {
        enabled,
        email: person.email.to_owned(),
        display_name,
        state,
        claims,
        name,
        memberships,
        seen_at,
    };
    // In a task of its own: axum drops this handler when the caller closes
    // the connection, and the WorkOS organization must be settled even then.
    match tokio::spawn(own_workspace(request).in_current_span()).await {
        Ok(answer) => answer,
        Err(stopped) => match stopped.try_into_panic() {
            Ok(panic) => std::panic::resume_unwind(panic),
            // The runtime is shutting down.
            Err(_) => Err(unavailable()),
        },
    }
}

/// Create the caller's own workspace, then settle what became of the WorkOS
/// organization. Nothing leaves the attempt without passing through
/// [`OwnWorkspace::settle`]: a `?` inside the attempt ends the attempt, not
/// this function.
async fn own_workspace(request: OwnWorkspace) -> Result<Response, Refusal> {
    let workos = &request.enabled.workos;
    let mut trail = Trail::default();
    let answer = request.attempt(workos, &mut trail).await;
    request.settle(workos, &trail, answer.is_ok()).await;
    answer
}

/// A request that creates the caller's own workspace. It owns what it needs,
/// so that it can run in a task of its own.
struct OwnWorkspace {
    state: AppState,
    enabled: Arc<Enabled>,
    claims: AccessClaims,
    /// The verified email address of the WorkOS user.
    email: String,
    display_name: Option<String>,
    name: String,
    /// What WorkOS listed for the user at the start of the request.
    memberships: Vec<Membership>,
    seen_at: chrono::DateTime<chrono::Utc>,
}

/// What an attempt left behind in WorkOS, as far as the request knows. The
/// attempt fills it in as it goes; [`OwnWorkspace::settle`] reads it.
#[derive(Default)]
struct Trail {
    /// WorkOS had no organization for the caller and the attempt went on to
    /// the creation call.
    creation_tried: bool,
    /// The organization, once a WorkOS answer showed it.
    own: Option<OwnOrganization>,
    /// The caller cannot come back for the organization: a tombstone or a
    /// deactivated operator was read under the user lock, or WorkOS answered
    /// that it does not know the user any more.
    caller_gone: bool,
}

/// The WorkOS organization of the caller's self-created workspace.
struct OwnOrganization {
    id: String,
    origin: Origin,
}

/// How this request came to the caller's WorkOS organization.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin {
    /// WorkOS had it when this request first looked for it.
    Found,
    /// This request created it: the answer to its creation call showed it.
    Created,
    /// WorkOS did not have it when this request looked, the creation call
    /// gave no answer that showed it, and WorkOS had it afterwards. A
    /// concurrent request of the same user created it, or this request did
    /// and the answer was lost. The two cannot be told apart.
    Appeared,
}

impl OwnWorkspace {
    /// The external id of the caller's WorkOS organization. It is derived
    /// from the user id, so a later request of the same user finds the
    /// organization again.
    fn external_id(&self) -> String {
        format!("anseo-selfserve:{}", self.claims.sub)
    }

    /// Find or create the WorkOS organization, make the caller its owner and
    /// write the workspace. Every step that changes what
    /// [`Self::settle`] must do is recorded in `trail` before the next step.
    async fn attempt(&self, workos: &WorkosApi, trail: &mut Trail) -> Result<Response, Refusal> {
        let external_id = self.external_id();
        let found = workos.organization_by_external_id(&external_id).await?;
        let (organization, origin) = match found {
            Some(organization) => (organization, Origin::Found),
            None => {
                trail.creation_tried = true;
                match workos.create_organization(&self.name, &external_id).await? {
                    (organization, true) => (organization, Origin::Created),
                    (organization, false) => (organization, Origin::Appeared),
                }
            }
        };
        let workos_org_id = organization.id;
        trail.own = Some(OwnOrganization {
            id: workos_org_id.clone(),
            origin,
        });

        let provisioning = self.state.storage.workspace_provisioning();
        let owned = owner_membership(
            &self.state,
            workos,
            &self.claims,
            &workos_org_id,
            &self.memberships,
        )
        .await;
        let owner_membership_id = match owned {
            Ok(Own::Ready(owner_membership_id)) => owner_membership_id,
            // Nothing to create: answer from what is there, read under the
            // user lock.
            Ok(Own::Bound) => {
                let outcome = provisioning
                    .standing(&self.claims.sub)
                    .await
                    .map_err(storage_failed)?;
                return finish(&self.state, outcome, StatusCode::OK, &self.claims).await;
            }
            // The request stops before the locked write. Find out whether
            // the caller can ever come back for the organization.
            Err(stop) => {
                let no_owner = matches!(stop, NotOwner::NoOwnerMembership);
                let refusal = stop.into_refusal();
                let gone = match provisioning.standing(&self.claims.sub).await {
                    // Deleted or deactivated meanwhile, read under the user
                    // lock: every later request is refused.
                    Ok(ProvisionOutcome::Deactivated) => account_deactivated(),
                    // WorkOS gave no owner membership. Ask it for the user
                    // again. Only its own "no such user" counts: the user was
                    // deleted there and the `user.deleted` event has not
                    // arrived yet. The answer is the one a caller WorkOS does
                    // not know gets at the user lookup, which is also what
                    // the next request of this caller gets until the event
                    // arrives. An outage is not "gone".
                    Ok(_) if no_owner => match workos.user(&self.claims.sub).await {
                        Ok(None) => unauthenticated(),
                        Ok(Some(_)) | Err(Unavailable) => return Err(refusal),
                    },
                    // Another refusal, or the standing could not be read:
                    // nothing is deleted without a clear answer.
                    Ok(_) | Err(_) => return Err(refusal),
                };
                trail.caller_gone = true;
                return Err(gone);
            }
        };
        let outcome = provisioning
            .create_workspace(
                WorkosPerson {
                    workos_user_id: &self.claims.sub,
                    email: &self.email,
                    display_name: self.display_name.as_deref(),
                },
                NewWorkspace {
                    slug: &slugify(&self.name),
                    name: &self.name,
                    workos_org_id: &workos_org_id,
                    owner_membership_id: &owner_membership_id,
                    seen_at: self.seen_at,
                    trial_credits_qcr: anseo_billing::FREE_TRIAL_CREDITS_QCR,
                },
            )
            .await
            .map_err(storage_failed)?;
        if outcome == ProvisionOutcome::Deactivated {
            trail.caller_gone = true;
        }
        finish(&self.state, outcome, StatusCode::CREATED, &self.claims).await
    }

    /// The one place that decides what becomes of the caller's WorkOS
    /// organization when an attempt is over. `answered` says whether the
    /// attempt ended with an answer (200 or 201) or with a refusal.
    ///
    /// 1. The attempt never got as far as the creation call and saw no
    ///    organization: nothing exists because of this request. Nothing is
    ///    done.
    /// 2. The creation call was tried and no WorkOS answer showed an
    ///    organization (the creation gave no usable answer, and the lookup
    ///    after it failed or found nothing): an organization may exist. Its
    ///    id is not known. One warning with the reason `creation_unanswered`
    ///    carries the user id and the external id.
    /// 3. A workspace is bound to the organization (by this request, or by a
    ///    concurrent request of the same user): it is never touched and
    ///    nothing is logged.
    /// 4. The database cannot say whether a workspace is bound: the
    ///    organization is kept, with a warning (`binding_unknown`), in every
    ///    case in which rule 5, 6 or 7 would delete or warn.
    /// 5. No workspace is bound and the caller is gone ([`Trail::caller_gone`]):
    ///    the organization is deleted if this request created it
    ///    ([`Origin::Created`]). Any other one (left by an earlier attempt,
    ///    created by a concurrent request, or created by this request with a
    ///    lost answer) is kept, with a warning (`not_created_by_request`). The
    ///    deletion is best effort: one that WorkOS does not confirm can leave
    ///    the organization, and is logged as
    ///    `provisioning.workos_organization_cleanup_failed`.
    /// 6. No workspace is bound and the attempt ended with an answer: the
    ///    caller has a workspace elsewhere (a concurrent request joined them
    ///    to another organization) and no later request will bind this one.
    ///    It is kept, with a warning (`workspace_elsewhere`), whatever its
    ///    origin.
    /// 7. No workspace is bound, the attempt ended with a refusal and
    ///    nothing says that the caller is gone: the organization is kept for
    ///    a later request, which finds it by its external id. When WorkOS got
    ///    it during this request, a warning names it (`request_failed` for
    ///    [`Origin::Created`], `creation_unconfirmed` for
    ///    [`Origin::Appeared`]). When this request found it
    ///    ([`Origin::Found`]), nothing is logged, so that a retry that fails
    ///    again does not repeat the warning of the request that created it.
    ///
    /// At most one warning is written per request.
    ///
    /// Rule 5 has one limit. After a tombstone or a deactivation no workspace
    /// can be bound to the organization afterwards, because the locked write
    /// refuses the user. After "no such user" from WorkOS alone that is not
    /// so: a concurrent request of the same user that already holds an owner
    /// membership can still commit between the check for a bound workspace
    /// and the deletion, and its workspace is then bound to an organization
    /// that WorkOS no longer has. The user is deleted in WorkOS in that case,
    /// so the operator is deactivated when `user.deleted` arrives.
    async fn settle(&self, workos: &WorkosApi, trail: &Trail, answered: bool) {
        let Some(own) = &trail.own else {
            if trail.creation_tried {
                tracing::warn!(
                    event = "provisioning.workos_organization_left",
                    workos_user_id = %self.claims.sub,
                    external_id = %self.external_id(),
                    created_by_request = false,
                    reason = "creation_unanswered",
                    "a WorkOS organization for a self-serve workspace may exist: the creation call gave no usable answer and the organization could not be read; see docs/hosted-web-auth.md"
                );
            }
            return;
        };
        let unbound = if trail.caller_gone {
            match own.origin {
                Origin::Created => Unbound::Delete,
                Origin::Found | Origin::Appeared => Unbound::Warn("not_created_by_request"),
            }
        } else if answered {
            Unbound::Warn("workspace_elsewhere")
        } else {
            match own.origin {
                Origin::Created => Unbound::Warn("request_failed"),
                Origin::Appeared => Unbound::Warn("creation_unconfirmed"),
                Origin::Found => return,
            }
        };
        let reason = match (mapped_org(&self.state, &own.id).await, unbound) {
            (Ok(Some(_)), _) => return,
            (Err(_), _) => "binding_unknown",
            (Ok(None), Unbound::Warn(reason)) => reason,
            (Ok(None), Unbound::Delete) => {
                return match workos.delete_organization(&own.id).await {
                    Ok(()) => tracing::info!(
                        event = "provisioning.workos_organization_discarded",
                        workos_user_id = %self.claims.sub,
                        workos_org_id = %own.id,
                    ),
                    Err(Unavailable) => tracing::warn!(
                        event = "provisioning.workos_organization_cleanup_failed",
                        workos_user_id = %self.claims.sub,
                        workos_org_id = %own.id,
                        "WorkOS did not confirm the deletion of the organization created for a user who is gone; follow the steps in docs/hosted-web-auth.md before deleting it"
                    ),
                };
            }
        };
        tracing::warn!(
            event = "provisioning.workos_organization_left",
            workos_user_id = %self.claims.sub,
            workos_org_id = %own.id,
            created_by_request = own.origin == Origin::Created,
            reason,
            "a WorkOS organization for a self-serve workspace was left without a known workspace; see docs/hosted-web-auth.md"
        );
    }
}

/// What [`OwnWorkspace::settle`] does with an organization that no workspace
/// is bound to.
enum Unbound {
    Delete,
    /// Keep it and name it in the warning, with this reason.
    Warn(&'static str),
}

/// What [`owner_membership`] found.
enum Own {
    /// The id of the user's membership in their WorkOS organization. A WorkOS
    /// answer showed it as an active membership of this user in this
    /// organization with the role `owner`: the listing at the start of the
    /// request, the answer to the creation or to the role change, or the one
    /// listing after such an answer. No workspace is bound to the
    /// organization.
    Ready(String),
    /// A workspace is bound to the organization already, and an operator is
    /// mapped to the user: a concurrent request committed.
    Bound,
}

/// Why [`owner_membership`] gave no owner membership.
enum NotOwner {
    /// The answer is about the caller's standing, or storage failed.
    Refused(Refusal),
    /// WorkOS did not create the membership or did not change its role, and
    /// its listing shows no active owner membership either (or failed).
    NoOwnerMembership,
}

impl NotOwner {
    fn into_refusal(self) -> Refusal {
        match self {
            NotOwner::Refused(refusal) => refusal,
            NotOwner::NoOwnerMembership => unavailable(),
        }
    }
}

impl From<Refusal> for NotOwner {
    fn from(refusal: Refusal) -> Self {
        NotOwner::Refused(refusal)
    }
}

/// One active WorkOS membership in an organization Anseo knows.
struct Join {
    membership_id: String,
    workos_org_id: String,
    /// The role slug as WorkOS reports it; empty when there is none.
    role: String,
}

fn invalid_request() -> Refusal {
    refused(
        StatusCode::BAD_REQUEST,
        "invalid_request",
        "the request body is not valid",
    )
}

/// What WorkOS says about organizations that already exist in Anseo.
#[derive(Default)]
struct Invited {
    /// Active memberships in organizations Anseo knows. The organization the
    /// token names comes first.
    joins: Vec<Join>,
    pending: bool,
    /// A membership or accepted invitation that no longer gives access.
    removed: bool,
}

async fn mapped_org(state: &AppState, workos_org_id: &str) -> Result<Option<Uuid>, Refusal> {
    state
        .storage
        .identity()
        .org_by_workos_org_id(workos_org_id)
        .await
        .map_err(storage_failed)
}

async fn invitations(
    state: &AppState,
    workos: &WorkosApi,
    claims: &AccessClaims,
    user: &User,
    memberships: &[Membership],
) -> Result<Invited, Refusal> {
    let mut invited = Invited::default();
    for m in memberships {
        if mapped_org(state, &m.organization_id).await?.is_none() {
            continue;
        }
        match m.status.as_str() {
            "active" => {
                let join = Join {
                    membership_id: m.id.clone(),
                    workos_org_id: m.organization_id.clone(),
                    // A missing role is refused with the unknown ones.
                    role: m.role.as_ref().map(|r| r.slug.clone()).unwrap_or_default(),
                };
                if claims.org_id.as_deref() == Some(m.organization_id.as_str()) {
                    invited.joins.insert(0, join);
                } else {
                    invited.joins.push(join);
                }
            }
            "pending" => invited.pending = true,
            _ => invited.removed = true,
        }
    }
    // The email is verified, so invitations addressed to it are this user's.
    for i in workos.invitations(user.email.trim()).await? {
        let Some(workos_org) = i.organization_id.as_deref() else {
            continue;
        };
        if mapped_org(state, workos_org).await?.is_none() {
            continue;
        }
        match i.state.as_str() {
            "pending" if i.expires_at.is_none_or(|at| at > chrono::Utc::now()) => {
                invited.pending = true
            }
            "accepted"
                if i.accepted_user_id
                    .as_deref()
                    .is_none_or(|id| id == claims.sub) =>
            {
                invited.removed = true
            }
            _ => {}
        }
    }
    Ok(invited)
}

/// The id of the membership in `list` that is this user's membership in the
/// organization, when it is active with the role `owner`.
fn active_owner(list: &[Membership], claims: &AccessClaims, workos_org_id: &str) -> Option<String> {
    list.iter()
        .find(|m| m.user_id == claims.sub && m.organization_id == workos_org_id)
        .filter(|m| m.status == "active" && m.role.as_ref().is_some_and(|r| r.slug == OWNER))
        .map(|m| m.id.clone())
}

/// The owner membership after a call that should have produced it: the
/// creation of the membership, or the change of its role. The answer to that
/// call counts only when it says everything itself: this user, this
/// organization, active, the role `owner`. A success status alone proves
/// nothing, and which fields the real WorkOS API returns is NOT verified.
///
/// When the call failed (a concurrent request may have created the membership
/// first) or its answer does not show that, WorkOS is asked once what is
/// there now. Anything but an active owner membership stops the request with
/// 503 and nothing written; a later request starts from the membership WorkOS
/// lists then and gets the answer for it.
async fn confirmed_owner(
    workos: &WorkosApi,
    claims: &AccessClaims,
    workos_org_id: &str,
    answer: Result<Membership, Unavailable>,
) -> Result<String, NotOwner> {
    let answered = answer
        .ok()
        .and_then(|m| active_owner(&[m], claims, workos_org_id));
    if let Some(id) = answered {
        return Ok(id);
    }
    let listed = workos
        .memberships(&claims.sub)
        .await
        .map_err(|Unavailable| NotOwner::NoOwnerMembership)?;
    active_owner(&listed, claims, workos_org_id).ok_or(NotOwner::NoOwnerMembership)
}

/// Make the user the owner of their WorkOS organization, unless a workspace
/// is bound to it already. `memberships` is what WorkOS listed for the user
/// at the start of the request.
async fn owner_membership(
    state: &AppState,
    workos: &WorkosApi,
    claims: &AccessClaims,
    workos_org_id: &str,
    memberships: &[Membership],
) -> Result<Own, NotOwner> {
    if mapped_org(state, workos_org_id).await?.is_some() {
        // A concurrent request may have committed since this one looked for the
        // operator. Both rows commit together, so look again: the caller then
        // answers with that workspace and writes nothing.
        let committed = state
            .storage
            .identity()
            .operator_by_workos_user_id(&claims.sub)
            .await
            .map_err(storage_failed)?
            .is_some();
        if committed {
            return Ok(Own::Bound);
        }
        // Bound, with no operator: the workspace is no longer theirs. Do not
        // restore their WorkOS membership.
        return Err(membership_removed().into());
    }
    let held = memberships
        .iter()
        .find(|m| m.user_id == claims.sub && m.organization_id == workos_org_id);
    let owner_membership_id = match held {
        None => {
            let created = workos
                .create_membership(&claims.sub, workos_org_id, OWNER)
                .await;
            confirmed_owner(workos, claims, workos_org_id, created).await?
        }
        Some(m) if m.status == "active" => {
            if m.role.as_ref().is_some_and(|r| r.slug == OWNER) {
                m.id.clone()
            } else {
                let changed = workos.set_membership_role(&m.id, OWNER).await;
                confirmed_owner(workos, claims, workos_org_id, changed).await?
            }
        }
        Some(m) if m.status == "pending" => return Err(invitation_pending().into()),
        Some(_) => return Err(membership_removed().into()),
    };
    Ok(Own::Ready(owner_membership_id))
}

async fn membership(
    state: &AppState,
    operator: LinkedOperator,
    claims: &AccessClaims,
) -> Result<Option<WorkspaceMembership>, Refusal> {
    state
        .storage
        .workspace_provisioning()
        .membership(operator.id, claims.org_id.as_deref())
        .await
        .map_err(storage_failed)
}

/// Answer for the outcome of the writing transaction. `written` is the status
/// when this request wrote the rows.
async fn finish(
    state: &AppState,
    outcome: ProvisionOutcome,
    written: StatusCode,
    claims: &AccessClaims,
) -> Result<Response, Refusal> {
    let status = match outcome {
        ProvisionOutcome::Written => written,
        ProvisionOutcome::AlreadyMember => StatusCode::OK,
        ProvisionOutcome::Deactivated => return Err(account_deactivated()),
        ProvisionOutcome::Removed => return Err(membership_removed()),
        // Nothing was written. The next request reads WorkOS again and gets
        // the answer for the membership as it is by then.
        ProvisionOutcome::Superseded => {
            tracing::info!(
                event = "provisioning.superseded",
                workos_user_id = %claims.sub,
                "newer membership events are stored than the state read from WorkOS; nothing written"
            );
            return Err(unavailable());
        }
    };
    let operator = state
        .storage
        .identity()
        .operator_by_workos_user_id(&claims.sub)
        .await
        .map_err(storage_failed)?
        .ok_or_else(unavailable)?;
    let current = membership(state, operator, claims)
        .await?
        .ok_or_else(membership_removed)?;
    if outcome == ProvisionOutcome::Written {
        tracing::info!(
            event = "provisioning.completed",
            operator_id = %operator.id,
            org_id = %current.org_id,
            created = written == StatusCode::CREATED,
        );
    }
    respond(state, status, operator, current, claims).await
}

/// The workspace with the role the database holds for the caller there.
async fn respond(
    state: &AppState,
    status: StatusCode,
    operator: LinkedOperator,
    current: WorkspaceMembership,
    claims: &AccessClaims,
) -> Result<Response, Refusal> {
    let role = state
        .storage
        .orgs()
        .member_role(current.org_id, operator.id)
        .await
        .map_err(storage_failed)?
        .ok_or_else(membership_removed)?;
    let session_refresh_required = current
        .workos_org_id
        .as_deref()
        .is_some_and(|org| claims.org_id.as_deref() != Some(org));
    Ok((
        status,
        Json(WorkspaceResponse {
            org_id: current.org_id,
            organization_slug: current.slug,
            role,
            workos_organization_id: current.workos_org_id,
            session_refresh_required,
        }),
    )
        .into_response())
}

fn validate_name(raw: &str) -> Result<String, Refusal> {
    let name = raw.trim();
    if name.is_empty()
        || name.chars().count() > MAX_NAME_CHARS
        || name.chars().any(char::is_control)
    {
        return Err(refused(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_workspace_name",
            "workspace_name must be 1 to 80 characters",
        ));
    }
    Ok(name.to_string())
}

/// Printable and at most [`MAX_NAME_CHARS`] long.
fn clean(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_CHARS)
        .collect::<String>()
        .trim()
        .to_string()
}

fn display_name(user: &User) -> Option<String> {
    let full = [&user.first_name, &user.last_name]
        .into_iter()
        .flatten()
        .map(|part| part.trim())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    Some(clean(&full)).filter(|name| !name.is_empty())
}

/// From the user's first name, else the verified email domain.
fn default_name(user: &User) -> String {
    let first = user.first_name.as_deref().map(clean).unwrap_or_default();
    let name = if first.is_empty() {
        clean(user.email.rsplit_once('@').map_or("", |(_, domain)| domain))
    } else {
        clean(&format!("{first}'s workspace"))
    };
    if name.is_empty() {
        "My workspace".to_string()
    } else {
        name
    }
}

/// An `organizations.slug`: ASCII letters, digits and hyphens, with a random
/// suffix against collisions.
fn slugify(name: &str) -> String {
    let base = name
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let base: String = base.chars().take(48).collect();
    let base = base.trim_end_matches('-');
    let base = if base.is_empty() { "workspace" } else { base };
    let suffix = Uuid::new_v4().simple().to_string();
    format!("{base}-{}", &suffix[..8])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_satisfy_the_organization_constraint() {
        for name in ["Acme, Inc.", "Żółć 東京", "-- --", &"x".repeat(80), "a"] {
            let slug = slugify(name);
            assert!((2..=63).contains(&slug.len()), "{slug}");
            assert!(!slug.starts_with('-') && !slug.ends_with('-'), "{slug}");
            assert!(
                slug.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                "{slug}"
            );
        }
    }
}
