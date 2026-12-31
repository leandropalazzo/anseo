//! Story 66.3 — `POST /v1/webhooks/workos`.
//!
//! Public: the `WorkOS-Signature` header is the only credential, and nothing is
//! read or written before it verifies. Each event is handled once; an event
//! whose handling fails stays unprocessed so WorkOS can deliver it again.
//!
//! Locks: the membership and `user.deleted` handlers take the advisory locks
//! of `anseo_storage::repositories::workos_sync`, always the user lock first.
//!
//! Codes, tokens, links and keys are never logged or returned: errors carry a
//! fixed label only.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use anseo_comms::dispatch::{DispatchResult, Dispatcher};
use anseo_comms::recipient_hash;
use anseo_comms::transactional::{Mailer, TransactionalTemplate, Vars};
use anseo_storage::repositories::workos_memberships::{self, MembershipEvent, RoleDecision};
use anseo_storage::repositories::workos_sync::{is_deleted_user, lock_user};
use anseo_storage::repositories::workspace_provisioning::{record_deleted_user_in_tx, Tombstone};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::middleware::workos_auth::is_known_role;
use crate::AppState;

/// Accepted age (and clock skew) of a signature.
pub const SIGNATURE_TOLERANCE_SECS: i64 = 300;
/// A claim older than this belongs to a delivery that died; take it over.
const CLAIM_SECS: f64 = 120.0;
const DEFAULT_API_BASE_URL: &str = "https://api.workos.com";

pub struct WorkOsWebhookConfig {
    secret: String,
    api_key: Option<String>,
    api_base_url: String,
}

impl fmt::Debug for WorkOsWebhookConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkOsWebhookConfig")
            .field("api_base_url", &self.api_base_url)
            .finish_non_exhaustive()
    }
}

impl WorkOsWebhookConfig {
    /// `None` when the secret is blank.
    pub fn new(secret: &str, api_key: Option<&str>, api_base_url: Option<&str>) -> Option<Self> {
        fn set(v: Option<&str>) -> Option<&str> {
            v.map(str::trim).filter(|v| !v.is_empty())
        }
        Some(Self {
            secret: set(Some(secret))?.to_string(),
            api_key: set(api_key).map(str::to_string),
            api_base_url: set(api_base_url)
                .unwrap_or(DEFAULT_API_BASE_URL)
                .trim_end_matches('/')
                .to_string(),
        })
    }

    /// From `WORKOS_WEBHOOK_SECRET`, `WORKOS_API_KEY` and
    /// `WORKOS_API_BASE_URL`.
    pub fn from_env() -> Option<Self> {
        let var = |name| std::env::var(name).ok();
        Self::new(
            &var("WORKOS_WEBHOOK_SECRET")?,
            var("WORKOS_API_KEY").as_deref(),
            var("WORKOS_API_BASE_URL").as_deref(),
        )
    }
}

pub fn public_router() -> Router<AppState> {
    Router::new().route("/webhooks/workos", post(receive))
}

/// Why an event was not handled. The label is all that is ever exposed.
#[derive(Debug)]
struct Failure(StatusCode, &'static str);

impl Failure {
    fn database(error: impl fmt::Display) -> Self {
        tracing::error!(event = "workos_webhook.database", error = %error);
        Self(StatusCode::INTERNAL_SERVER_ERROR, "internal")
    }
}

impl From<sqlx::Error> for Failure {
    fn from(error: sqlx::Error) -> Self {
        Self::database(error)
    }
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

fn done(status: &str) -> Response {
    (StatusCode::OK, Json(json!({ "status": status }))).into_response()
}

/// Verify `t=<time>, v1=<hex HMAC-SHA256 of "<time>.<body>">`. WorkOS sends
/// milliseconds; seconds are accepted too.
pub fn verify_signature(secret: &str, header: &str, body: &[u8], now: DateTime<Utc>) -> bool {
    let (mut timestamp, mut signature) = (None, None);
    for part in header.split(',') {
        match part.trim().split_once('=') {
            Some(("t", value)) => timestamp = Some(value),
            Some(("v1", value)) => signature = hex::decode(value).ok(),
            _ => {}
        }
    }
    let (Some(timestamp), Some(signature)) = (timestamp, signature) else {
        return false;
    };
    let Ok(sent) = timestamp.parse::<i64>() else {
        return false;
    };
    let sent = if sent > 100_000_000_000 {
        sent / 1000
    } else {
        sent
    };
    if now.timestamp().abs_diff(sent) > SIGNATURE_TOLERANCE_SECS as u64 {
        return false;
    }
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.as_bytes()) else {
        return false;
    };
    mac.update(timestamp.as_bytes());
    mac.update(b".");
    mac.update(body);
    // Constant-time comparison.
    mac.verify_slice(&signature).is_ok()
}

#[derive(Deserialize)]
struct Event {
    id: String,
    event: String,
    created_at: Option<DateTime<Utc>>,
    #[serde(default)]
    data: Value,
}

impl Event {
    fn text(&self, key: &str) -> Result<&str, Failure> {
        self.data
            .get(key)
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .ok_or(Failure(StatusCode::BAD_REQUEST, "invalid_event"))
    }
}

async fn receive(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let Some(config) = state.workos_webhooks.clone() else {
        return Failure(StatusCode::SERVICE_UNAVAILABLE, "webhook_not_configured").into_response();
    };
    let signed = headers
        .get("workos-signature")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|h| verify_signature(&config.secret, h, &body, Utc::now()));
    if !signed {
        return Failure(StatusCode::UNAUTHORIZED, "invalid_signature").into_response();
    }
    let Ok(event) = serde_json::from_slice::<Event>(&body) else {
        return Failure(StatusCode::BAD_REQUEST, "invalid_event").into_response();
    };
    match process(&state, &config, &event).await {
        Ok(response) => response,
        Err(failure) => failure.into_response(),
    }
}

/// Claim the event, handle it, and record the result.
async fn process(
    state: &AppState,
    config: &Arc<WorkOsWebhookConfig>,
    event: &Event,
) -> Result<Response, Failure> {
    let pool = state.storage.pool();
    sqlx::query(
        "INSERT INTO workos_webhook_events (event_id, event_type) VALUES ($1, $2) \
         ON CONFLICT (event_id) DO NOTHING",
    )
    .bind(&event.id)
    .bind(&event.event)
    .execute(pool)
    .await?;
    let claimed = sqlx::query(
        "UPDATE workos_webhook_events SET claimed_at = now() \
         WHERE event_id = $1 AND processed_at IS NULL \
           AND (claimed_at IS NULL OR claimed_at < now() - make_interval(secs => $2))",
    )
    .bind(&event.id)
    .bind(CLAIM_SECS)
    .execute(pool)
    .await?
    .rows_affected()
        == 1;
    if !claimed {
        let processed: bool = sqlx::query_scalar(
            "SELECT processed_at IS NOT NULL FROM workos_webhook_events WHERE event_id = $1",
        )
        .bind(&event.id)
        .fetch_one(pool)
        .await?;
        return if processed {
            Ok(done("duplicate"))
        } else {
            Err(Failure(StatusCode::CONFLICT, "in_progress"))
        };
    }

    let result = handle(state, config, event).await;
    let (outcome, processed) = match &result {
        // The handler recorded it in the transaction that made its change.
        Ok(Handled::Recorded(outcome)) => (*outcome, true),
        Ok(Handled::Outcome(outcome)) => {
            record(pool, &event.id, outcome, true).await?;
            (*outcome, true)
        }
        Err(Failure(_, label)) => {
            record(pool, &event.id, label, false).await?;
            (*label, false)
        }
    };
    tracing::info!(
        event = "workos_webhook.handled",
        event_id = %event.id,
        event_type = %event.event,
        outcome,
        processed,
    );
    result.map(|_| done("processed"))
}

/// How the idempotency record of a handled event gets written.
enum Handled {
    /// `process` records this outcome once the handler has returned. A crash
    /// in between leaves the event unprocessed, and it is handled again.
    Outcome(&'static str),
    /// The handler recorded this outcome itself, in the same transaction as its
    /// change.
    Recorded(&'static str),
}

/// Write the result of handling an event and release the claim. An event that
/// is already processed keeps its record.
async fn record<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    event_id: &str,
    outcome: &str,
    processed: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE workos_webhook_events SET outcome = $2, claimed_at = NULL, \
             processed_at = CASE WHEN $3 THEN now() END \
         WHERE event_id = $1 AND processed_at IS NULL",
    )
    .bind(event_id)
    .bind(outcome)
    .bind(processed)
    .execute(executor)
    .await?;
    Ok(())
}

async fn handle(
    state: &AppState,
    config: &WorkOsWebhookConfig,
    event: &Event,
) -> Result<Handled, Failure> {
    let outcome = match event.event.as_str() {
        "email_verification.created" => verification_email(state, config, event).await,
        "password_reset.created" => password_reset_email(state, config, event).await,
        "invitation.created" => invitation_email(state, config, event).await,
        "organization_membership.created" | "organization_membership.updated" => {
            sync_membership(state, event, false).await
        }
        "organization_membership.deleted" => sync_membership(state, event, true).await,
        "user.deleted" => return delete_user(state, event).await.map(Handled::Recorded),
        "session.revoked" => revoke_session(state, event).await,
        _ => Ok("ignored"),
    };
    outcome.map(Handled::Outcome)
}

// ---------------------------------------------------------------------------
// WorkOS API
// ---------------------------------------------------------------------------

/// `GET {base}/{path}/{id}`. No error carries the URL or the response body.
async fn fetch(config: &WorkOsWebhookConfig, path: &str, id: &str) -> Result<Value, Failure> {
    const UNAVAILABLE: Failure = Failure(StatusCode::BAD_GATEWAY, "workos_unavailable");
    let key = config.api_key.as_deref().ok_or(Failure(
        StatusCode::SERVICE_UNAVAILABLE,
        "workos_api_not_configured",
    ))?;
    if !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(Failure(StatusCode::BAD_REQUEST, "invalid_event"));
    }
    let base = &config.api_base_url;
    let loopback = ["http://127.0.0.1:", "http://localhost:", "http://[::1]:"]
        .iter()
        .any(|p| base.starts_with(p));
    if !base.starts_with("https://") && !loopback {
        return Err(Failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "workos_api_not_configured",
        ));
    }
    let response = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| UNAVAILABLE)?
        .get(format!("{base}/{path}/{id}"))
        .bearer_auth(key)
        .send()
        .await
        .map_err(|_| UNAVAILABLE)?;
    if !response.status().is_success() {
        tracing::warn!(
            event = "workos_webhook.api_error",
            status = response.status().as_u16()
        );
        return Err(UNAVAILABLE);
    }
    response.json().await.map_err(|_| UNAVAILABLE)
}

fn field<'v>(object: &'v Value, key: &str) -> Result<&'v str, Failure> {
    object
        .get(key)
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .ok_or(Failure(StatusCode::BAD_GATEWAY, "workos_response_invalid"))
}

fn expiry(object: &Value) -> Result<DateTime<Utc>, Failure> {
    DateTime::parse_from_rfc3339(field(object, "expires_at")?)
        .map(|t| t.with_timezone(&Utc))
        .map_err(|_| Failure(StatusCode::BAD_GATEWAY, "workos_response_invalid"))
}

/// Whole minutes left, rounded up; `None` once expired.
fn minutes_left(object: &Value) -> Result<Option<i64>, Failure> {
    let seconds = (expiry(object)? - Utc::now()).num_seconds();
    Ok((seconds > 0).then(|| (seconds + 59) / 60))
}

/// The user's first name (or full name), when WorkOS has one.
async fn user_name(
    config: &WorkOsWebhookConfig,
    user_id: &str,
    full: bool,
) -> Result<Option<String>, Failure> {
    let user = fetch(config, "user_management/users", user_id).await?;
    let part = |key| {
        user.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
    };
    let name = [
        part("first_name"),
        full.then(|| part("last_name")).flatten(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" ");
    Ok((!name.is_empty()).then_some(name))
}

// ---------------------------------------------------------------------------
// Custom auth emails
// ---------------------------------------------------------------------------

fn mailer(state: &AppState) -> Result<&Mailer, Failure> {
    state.mailer.as_deref().ok_or(Failure(
        StatusCode::SERVICE_UNAVAILABLE,
        "email_not_configured",
    ))
}

fn not_rendered(error: anseo_comms::transactional::RenderError) -> Failure {
    // Names of missing variables or settings only.
    tracing::error!(event = "workos_webhook.render_failed", error = %error);
    Failure(StatusCode::SERVICE_UNAVAILABLE, "email_not_configured")
}

async fn send(
    state: &AppState,
    template: TransactionalTemplate,
    vars: Vars,
    to: &str,
    event_id: &str,
) -> Result<&'static str, Failure> {
    let mailer = mailer(state)?;
    let message = mailer
        .message(template, &vars, to, event_id)
        .map_err(not_rendered)?;
    let dispatcher = Dispatcher::new(state.storage.pool(), mailer.transport());
    let hash = recipient_hash(to);
    let key = format!("workos:{event_id}:{hash}");
    match dispatcher
        .send_once(&hash, template.name(), &key, &message)
        .await?
    {
        DispatchResult::Failed(_) => Err(Failure(StatusCode::BAD_GATEWAY, "email_send_failed")),
        _ => Ok("email_sent"),
    }
}

async fn verification_email(
    state: &AppState,
    config: &WorkOsWebhookConfig,
    event: &Event,
) -> Result<&'static str, Failure> {
    let mailer = mailer(state)?;
    let object = fetch(
        config,
        "user_management/email_verification",
        event.text("id")?,
    )
    .await?;
    let Some(minutes) = minutes_left(&object)? else {
        return Ok("expired");
    };
    let name = user_name(config, field(&object, "user_id")?, false).await?;
    let vars = Vars::from([
        ("first_name", name.unwrap_or_else(|| "there".into())),
        ("verification_code", field(&object, "code")?.to_string()),
        ("expires_in_minutes", minutes.to_string()),
        // WorkOS has no verification link; the code is entered at sign-in.
        (
            "verify_url",
            mailer.app_link("/login").map_err(not_rendered)?,
        ),
    ]);
    send(
        state,
        TransactionalTemplate::VerifyEmail,
        vars,
        field(&object, "email")?,
        &event.id,
    )
    .await
}

async fn password_reset_email(
    state: &AppState,
    config: &WorkOsWebhookConfig,
    event: &Event,
) -> Result<&'static str, Failure> {
    mailer(state)?;
    let object = fetch(config, "user_management/password_reset", event.text("id")?).await?;
    let Some(minutes) = minutes_left(&object)? else {
        return Ok("expired");
    };
    let name = user_name(config, field(&object, "user_id")?, false).await?;
    let vars = Vars::from([
        ("first_name", name.unwrap_or_else(|| "there".into())),
        (
            "reset_url",
            field(&object, "password_reset_url")?.to_string(),
        ),
        ("expires_in_minutes", minutes.to_string()),
    ]);
    send(
        state,
        TransactionalTemplate::PasswordReset,
        vars,
        field(&object, "email")?,
        &event.id,
    )
    .await
}

async fn invitation_email(
    state: &AppState,
    config: &WorkOsWebhookConfig,
    event: &Event,
) -> Result<&'static str, Failure> {
    mailer(state)?;
    let object = fetch(config, "user_management/invitations", event.text("id")?).await?;
    if object
        .get("state")
        .and_then(Value::as_str)
        .is_some_and(|s| s != "pending")
    {
        return Ok("invitation_not_pending");
    }
    // An invitation to the application only names no organization to join.
    let Some(workos_org) = object.get("organization_id").and_then(Value::as_str) else {
        return Ok("invitation_without_organization");
    };
    let known: Option<String> =
        sqlx::query_scalar("SELECT name FROM organizations WHERE workos_org_id = $1")
            .bind(workos_org)
            .fetch_optional(state.storage.pool())
            .await?;
    let org_name = match known {
        Some(name) => name,
        None => field(&fetch(config, "organizations", workos_org).await?, "name")?.to_string(),
    };
    let inviter = match object.get("inviter_user_id").and_then(Value::as_str) {
        Some(id) => user_name(config, id, true).await?,
        None => None,
    };
    let role = object
        .get("role_slug")
        .and_then(Value::as_str)
        .filter(|r| is_known_role(r))
        .unwrap_or("member");
    let vars = Vars::from([
        (
            "inviter_name",
            inviter.unwrap_or_else(|| "A teammate".into()),
        ),
        ("org_name", org_name),
        ("role_name", role.to_string()),
        (
            "expires_at",
            expiry(&object)?.format("%-d %B %Y").to_string(),
        ),
        (
            "invite_url",
            field(&object, "accept_invitation_url")?.to_string(),
        ),
    ]);
    send(
        state,
        TransactionalTemplate::OrgInvite,
        vars,
        field(&object, "email")?,
        &event.id,
    )
    .await
}

// ---------------------------------------------------------------------------
// Membership, user and session sync
// ---------------------------------------------------------------------------

/// Record the event in the membership's stored state, then set
/// `operator_org_roles` from every stored membership of this user and
/// organization (`anseo_storage::repositories::workos_memberships`, shared
/// with the worker sweep). The stored state of each membership id, the role
/// and the brand grants depend on which events were received, not on the
/// order in which they arrived:
///
/// - an active membership whose role slug is not an Anseo role (or that has no
///   role slug) carries no information about the role. It never grants,
///   changes or removes a role, nor hides an event that does, older or newer.
///   Each such event is logged as the warning `workos_webhook.unknown_role`,
///   from the event itself and before the membership is recorded or looked
///   up: whether or not the user and the organization are mapped, and whether
///   or not the event changes the stored row. The warning names the event id, the
///   membership id, the WorkOS user and organization ids and the slug. It is
///   written each time the event is handled: not again for a repeat delivery
///   that is answered as `duplicate`, and again when a delivery that failed is
///   retried;
/// - for each membership id the highest-ranked event is kept (the ranking is
///   in `record_event`): a deletion is final, and otherwise the newest event
///   that carries information wins, with fixed rules for equal event times;
/// - the newest active membership with a known role sets the role. With none,
///   a deleted or inactive membership removes it, and with nothing but unknown
///   slugs the role stays as it is. A deletion also removes the member's brand
///   grants, once per membership id.
async fn sync_membership(
    state: &AppState,
    event: &Event,
    deleted: bool,
) -> Result<&'static str, Failure> {
    let user = event.text("user_id")?;
    let workos_org = event.text("organization_id")?;
    let received = MembershipEvent {
        membership_id: event.text("id")?,
        workos_user_id: user,
        workos_org_id: workos_org,
        // The slug is stored as WorkOS sent it.
        role_slug: event.data.pointer("/role/slug").and_then(Value::as_str),
        active: !deleted && event.data.get("status").and_then(Value::as_str) == Some("active"),
        deleted,
        at: event
            .created_at
            .ok_or(Failure(StatusCode::BAD_REQUEST, "invalid_event"))?,
    };
    // Logged here, from the event: the stored rows may never hold this slug
    // (an event that informs the role outranks it), and the paths below do
    // not all reach the same point.
    let unknown_role = !received.informs_role();
    if unknown_role {
        tracing::warn!(
            event = "workos_webhook.unknown_role",
            event_id = %event.id,
            membership_id = %received.membership_id,
            workos_user_id = %user,
            workos_org_id = %workos_org,
            role_slug = received.role_slug.unwrap_or(""),
            "membership role is not an Anseo role; it is not applied"
        );
    }

    let mut tx = state.storage.pool().begin().await?;
    // The user lock first, then the membership lock: the one order every path
    // uses (`anseo_storage::repositories::workos_sync`).
    lock_user(&mut tx, user).await?;
    workos_memberships::lock_member(&mut tx, user, workos_org).await?;
    workos_memberships::record_event(&mut tx, &received).await?;
    // The worker sweep comes back to a member whose memberships received an
    // event after they were last applied.
    sqlx::query(
        "UPDATE workos_memberships SET received_at = now() \
         WHERE workos_user_id = $1 AND workos_org_id = $2",
    )
    .bind(user)
    .bind(workos_org)
    .execute(&mut *tx)
    .await?;

    let org: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM organizations WHERE workos_org_id = $1")
            .bind(workos_org)
            .fetch_optional(&mut *tx)
            .await?;
    let operator: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM operators WHERE workos_user_id = $1")
            .bind(user)
            .fetch_optional(&mut *tx)
            .await?;
    // Provisioning organizations and operators belongs to sign-up. The worker
    // applies the stored state once both are mapped.
    let (Some(org), Some(operator)) = (org, operator) else {
        tx.commit().await?;
        return Ok("membership_recorded_unmapped");
    };

    // The user was deleted in WorkOS (a tombstone, final under the user lock):
    // a membership grants nothing and changes no role. A removal still
    // applies. So a grant that the stored memberships decide is undone, and
    // only its bookkeeping is kept: the memberships are dealt with, and the
    // transaction stays scoped to the organization.
    let user_deleted = is_deleted_user(&mut *tx, user).await?;
    let mut attempt = sqlx::Acquire::begin(&mut tx).await?;
    let sync =
        workos_memberships::apply_role(&mut attempt, user, workos_org, operator, org).await?;
    let not_applied = user_deleted && matches!(sync.decision, RoleDecision::Grant(_));
    if not_applied {
        attempt.rollback().await?;
        sqlx::query(
            "UPDATE workos_memberships SET applied_at = now() \
             WHERE workos_user_id = $1 AND workos_org_id = $2",
        )
        .bind(user)
        .bind(workos_org)
        .execute(&mut *tx)
        .await?;
        sqlx::query("SELECT set_config('app.org', $1, true)")
            .bind(org.to_string())
            .execute(&mut *tx)
            .await?;
    } else {
        attempt.commit().await?;
    }
    let outcome = if unknown_role {
        "membership_role_unknown"
    } else if not_applied {
        "membership_not_applied_user_deleted"
    } else {
        match sync.decision {
            RoleDecision::Grant(_) => "membership_synced",
            RoleDecision::Remove => "membership_removed",
            // Not reached: after an event that informs the role, the row of
            // its membership holds an informing event (this one or one that
            // ranks higher), so the stored memberships are never all unknown.
            RoleDecision::Keep => "membership_role_unknown",
        }
    };
    let owners: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM operator_org_roles WHERE org_id = $1 AND role = 'owner')",
    )
    .bind(org)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    if !owners {
        tracing::warn!(event = "workos_webhook.organization_without_owner", org_id = %org);
    }
    Ok(outcome)
}

/// `user.deleted`, for every WorkOS user id, mapped to an operator or not.
///
/// One transaction under the user lock: the tombstone, the deactivation of a
/// mapped operator, the revocation of its sessions and this event's
/// idempotency record commit together or not at all. A crash therefore cannot
/// leave the event processed without its tombstone, and a provisioning request
/// for the same user either committed before (its operator is deactivated
/// here) or runs after and finds the tombstone.
///
/// Outcomes:
/// - `user_tombstoned_unmapped`: no operator is mapped; the tombstone was recorded.
/// - `user_already_tombstoned`: no operator is mapped; the tombstone was there.
/// - `operator_deactivated`: the mapped operator was deactivated and the
///   tombstone is recorded.
/// - `operator_already_deactivated`: the mapped operator was deactivated
///   before; the tombstone is recorded.
async fn delete_user(state: &AppState, event: &Event) -> Result<&'static str, Failure> {
    let user = event.text("id")?;
    let mut tx = state.storage.pool().begin().await?;
    // Takes the user lock, the only lock of this transaction.
    let deleted = record_deleted_user_in_tx(&mut tx, user)
        .await
        .map_err(Failure::database)?;
    if let Some(operator) = deleted.operator {
        sqlx::query(
            "UPDATE operator_sessions SET revoked_at = now() \
             WHERE operator_id = $1 AND revoked_at IS NULL",
        )
        .bind(operator)
        .execute(&mut *tx)
        .await?;
    }
    let outcome = match (deleted.operator, deleted.deactivated_operator) {
        (Some(_), Some(_)) => "operator_deactivated",
        (Some(_), None) => "operator_already_deactivated",
        (None, _) if deleted.tombstone == Tombstone::Recorded => "user_tombstoned_unmapped",
        (None, _) => "user_already_tombstoned",
    };
    record(&mut *tx, &event.id, outcome, true).await?;
    tx.commit().await?;
    Ok(outcome)
}

/// Revoke a server-side session stored under this `sid`, if there is one.
/// Access tokens are verified statelessly, so nothing else is held per session.
async fn revoke_session(state: &AppState, event: &Event) -> Result<&'static str, Failure> {
    let sid = event.text("id")?;
    let cleared = sqlx::query(
        "UPDATE operator_sessions SET revoked_at = now() \
         WHERE token_hash = $1 AND revoked_at IS NULL",
    )
    .bind(hex::encode(Sha256::digest(sid.as_bytes())))
    .execute(state.storage.pool())
    .await?
    .rows_affected();
    Ok(if cleared > 0 {
        "session_revoked"
    } else {
        "no_session_records"
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sign(secret: &str, t: i64, body: &[u8]) -> String {
        let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(format!("{t}.").as_bytes());
        mac.update(body);
        format!("t={t}, v1={}", hex::encode(mac.finalize().into_bytes()))
    }

    #[test]
    fn signature_accepts_seconds_and_milliseconds_within_tolerance() {
        let now = Utc::now();
        let body = br#"{"id":"e"}"#;
        for t in [
            now.timestamp(),
            now.timestamp_millis(),
            now.timestamp() - 299,
        ] {
            assert!(verify_signature("s", &sign("s", t, body), body, now));
        }
        for t in [now.timestamp() - 301, now.timestamp() + 301] {
            assert!(!verify_signature("s", &sign("s", t, body), body, now));
        }
        let good = sign("s", now.timestamp(), body);
        assert!(!verify_signature("other", &good, body, now));
        assert!(!verify_signature("s", &good, b"{}", now));
        for bad in ["", "t=1", "v1=00", "t=x, v1=00"] {
            assert!(!verify_signature("s", bad, body, now));
        }
    }

    #[test]
    fn debug_never_contains_secrets() {
        let config =
            WorkOsWebhookConfig::new("whsec_SECRET", Some("sk_SECRET"), None).expect("config");
        assert!(!format!("{config:?}").contains("SECRET"));
        assert!(WorkOsWebhookConfig::new("  ", None, None).is_none());
    }
}
