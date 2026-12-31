//! Story 66.3 — billing and welcome email delivery.
//!
//! Two sources, both durable and tenant-scoped: unsent
//! `credit_threshold_signals`, and `email_outbox` events
//! (`workspace.provisioned`, `invoice.payment_failed`). A row is closed only
//! once every recipient has been sent; each send is keyed per recipient, so a
//! retry does not mail anyone twice. Failures back off and are retried.

use anseo_billing::{plan_limits, Plan};
use anseo_comms::dispatch::{DispatchResult, Dispatcher};
use anseo_comms::recipient_hash;
use anseo_comms::transactional::{Mailer, TransactionalTemplate, Vars};
use anseo_storage::repositories::email_outbox::{INVOICE_PAYMENT_FAILED, WORKSPACE_PROVISIONED};
use anseo_storage::Storage;
use chrono::{DateTime, Utc};
use uuid::Uuid;

/// Longest wait between two attempts at one row.
const MAX_BACKOFF_SECS: i64 = 60 * 60;

#[derive(Debug, thiserror::Error)]
pub enum NotifyError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Storage(#[from] anseo_storage::Error),
    #[error("credit lookup failed: {0}")]
    Credits(String),
    #[error(transparent)]
    Render(#[from] anseo_comms::transactional::RenderError),
    #[error("mail was not sent: {0}")]
    Send(String),
}

/// What became of one row.
enum Outcome {
    /// Close the row with this outcome.
    Done(&'static str),
    /// Not true yet; look again later.
    Defer,
}

#[derive(Debug, sqlx::FromRow)]
struct Recipient {
    operator_id: Uuid,
    role: String,
    email: String,
    display_name: Option<String>,
}

impl Recipient {
    fn first_name(&self) -> String {
        self.display_name
            .as_deref()
            .and_then(|n| n.split_whitespace().next())
            .unwrap_or("there")
            .to_string()
    }
}

struct Org {
    id: Uuid,
    name: String,
}

/// Active members holding one of `roles` who have an email address.
async fn recipients(
    storage: &Storage,
    org_id: Uuid,
    roles: &[&str],
) -> Result<Vec<Recipient>, NotifyError> {
    let mut tx = storage.begin_in_org(org_id).await?;
    let rows = sqlx::query_as(
        "SELECT o.id AS operator_id, r.role::text AS role, o.email, o.display_name \
         FROM operator_org_roles r JOIN operators o ON o.id = r.operator_id \
         WHERE r.org_id = $1 AND r.role::text = ANY($2) \
           AND o.email IS NOT NULL AND btrim(o.email) <> '' AND o.deactivated_at IS NULL \
         ORDER BY r.granted_at, o.id",
    )
    .bind(org_id)
    .bind(roles.iter().map(|r| r.to_string()).collect::<Vec<_>>())
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows)
}

/// Send one template to each recipient at most once for `source`. Every
/// recipient is tried before a failure is reported.
async fn send_each(
    storage: &Storage,
    mailer: &Mailer,
    template: TransactionalTemplate,
    vars: &Vars,
    recipients: &[Recipient],
    source: &str,
) -> Result<(), NotifyError> {
    let dispatcher = Dispatcher::new(storage.pool(), mailer.transport());
    let mut failure = None;
    for recipient in recipients {
        let mut vars = vars.clone();
        vars.insert("first_name", recipient.first_name());
        let message = mailer.message(template, &vars, &recipient.email, source)?;
        let hash = recipient_hash(&recipient.email);
        let key = format!("{source}:{hash}");
        if let DispatchResult::Failed(error) = dispatcher
            .send_once(&hash, template.name(), &key, &message)
            .await?
        {
            failure = Some(error);
        }
    }
    failure.map_or(Ok(()), |e| Err(NotifyError::Send(e)))
}

fn date(at: DateTime<Utc>) -> String {
    at.format("%-d %B %Y").to_string()
}

fn title_case(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// Ledger quarter-credits as Run Credits.
fn credits(qcr: i64) -> String {
    let text = format!("{:.2}", qcr as f64 / 4.0);
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

async fn plan_of(storage: &Storage, org_id: Uuid) -> Result<String, NotifyError> {
    Ok(storage
        .org_entitlements()
        .get(org_id)
        .await?
        .map(|e| e.plan)
        .unwrap_or_else(|| "free".to_string()))
}

#[derive(sqlx::FromRow)]
struct Signal {
    id: Uuid,
    credit_period: String,
    threshold_pct: i32,
    notify_attempts: i32,
}

async fn credit_signal(
    storage: &Storage,
    mailer: &Mailer,
    org: &Org,
    signal: &Signal,
) -> Result<Outcome, NotifyError> {
    let balance = storage
        .credits()
        .get_balance(org.id)
        .await
        .map_err(|e| NotifyError::Credits(e.to_string()))?;
    let Some(balance) = balance else {
        return Ok(Outcome::Done("no_balance"));
    };
    if balance.monthly_reset_at.format("%Y-%m").to_string() != signal.credit_period {
        return Ok(Outcome::Done("period_over"));
    }
    let plan = plan_of(storage, org.id).await?;
    let custom = storage
        .billing()
        .get_entitlement_extended(org.id)
        .await?
        .and_then(|e| e.monthly_allowance_qcr);
    let parsed = plan.parse().unwrap_or(Plan::Free);
    let allowance = plan_limits(parsed)
        .monthly_credits_qcr
        .map(i64::from)
        .or(custom.map(i64::from))
        .unwrap_or(0);
    let topup = i64::from(balance.topup_remaining_qcr.max(0));
    let remaining = i64::from(balance.monthly_remaining_qcr.max(0)) + topup;
    // Without a monthly allowance (trial or packs only) the total comes from
    // what the ledger says was spent.
    let available = if allowance > 0 {
        allowance + topup
    } else {
        let mut tx = storage.begin_in_org(org.id).await?;
        let spent: i64 = sqlx::query_scalar(
            "SELECT COALESCE(-SUM(delta_qcr), 0)::bigint FROM credit_ledger \
             WHERE org_id = $1 AND delta_qcr < 0",
        )
        .bind(org.id)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        spent + remaining
    };
    let used = (available - remaining).max(0);
    let percent = (used * 100).checked_div(available).unwrap_or(100);
    let template = match signal.threshold_pct {
        100 => {
            // A 100% signal is also recorded when a run costs more than the
            // credits left, and credits can be granted again before delivery.
            // Send "exhausted" only once nothing is left, monthly or purchased.
            if remaining > 0 {
                return Ok(Outcome::Defer);
            }
            TransactionalTemplate::CreditsExhausted100
        }
        _ => {
            if remaining == 0 {
                // "Runs continue as normal" would be false by now.
                let mut tx = storage.begin_in_org(org.id).await?;
                let exhausted: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM credit_threshold_signals \
                     WHERE org_id = $1 AND credit_period = $2 AND threshold_pct = 100)",
                )
                .bind(org.id)
                .bind(&signal.credit_period)
                .fetch_one(&mut *tx)
                .await?;
                tx.commit().await?;
                if exhausted {
                    return Ok(Outcome::Done("superseded_by_exhaustion"));
                }
            }
            if percent < 80 {
                return Ok(Outcome::Defer);
            }
            TransactionalTemplate::CreditsLow80
        }
    };
    let to = recipients(storage, org.id, &["owner", "billing"]).await?;
    if to.is_empty() {
        return Ok(Outcome::Done("no_recipients"));
    }
    let settings = mailer.app_link("/settings")?;
    let vars = Vars::from([
        ("org_name", org.name.clone()),
        ("plan_name", title_case(&plan)),
        ("credits_used", credits(used)),
        ("credits_available", credits(available)),
        ("credits_remaining", credits(remaining)),
        ("usage_percent", percent.to_string()),
        ("period_end", date(balance.monthly_reset_at)),
        ("topup_url", settings.clone()),
        ("billing_url", settings),
    ]);
    let source = format!(
        "credits:{}:{}:{}",
        org.id, signal.credit_period, signal.threshold_pct
    );
    send_each(storage, mailer, template, &vars, &to, &source).await?;
    Ok(Outcome::Done("sent"))
}

#[derive(sqlx::FromRow)]
struct Event {
    id: Uuid,
    event_name: String,
    source_key: String,
    payload: serde_json::Value,
    attempts: i32,
}

/// An amount in minor units, for the currencies Stripe treats as two-decimal
/// or zero-decimal.
fn amount(minor: i64, currency: &str) -> String {
    const ZERO_DECIMAL: &[&str] = &[
        "BIF", "CLP", "DJF", "GNF", "JPY", "KMF", "KRW", "MGA", "PYG", "RWF", "UGX", "VND", "VUV",
        "XAF", "XOF", "XPF",
    ];
    if ZERO_DECIMAL.contains(&currency) {
        minor.to_string()
    } else {
        format!("{}.{:02}", minor / 100, (minor % 100).abs())
    }
}

async fn outbox_event(
    storage: &Storage,
    mailer: &Mailer,
    org: &Org,
    event: &Event,
) -> Result<Outcome, NotifyError> {
    let text = |key: &str| event.payload.get(key).and_then(|v| v.as_str());
    let number = |key: &str| event.payload.get(key).and_then(|v| v.as_i64());
    let when = |key: &str| number(key).and_then(|t| DateTime::from_timestamp(t, 0));
    let plan = title_case(&plan_of(storage, org.id).await?);
    let source = format!("{}:{}:{}", event.event_name, org.id, event.source_key);
    let (template, to, vars) = match event.event_name.as_str() {
        WORKSPACE_PROVISIONED => {
            let owners = recipients(storage, org.id, &["owner"]).await?;
            // The provisioning owner when still an owner, else the first owner.
            let named = text("operator_id").and_then(|id| Uuid::parse_str(id).ok());
            let at = owners
                .iter()
                .position(|r| Some(r.operator_id) == named && r.role == "owner")
                .unwrap_or(0);
            let to: Vec<Recipient> = owners.into_iter().skip(at).take(1).collect();
            let vars = Vars::from([
                ("org_name", org.name.clone()),
                ("plan_name", plan),
                ("dashboard_url", mailer.app_link("")?),
            ]);
            (TransactionalTemplate::Welcome, to, vars)
        }
        INVOICE_PAYMENT_FAILED => {
            let to = recipients(storage, org.id, &["owner", "billing"]).await?;
            let currency = text("currency").unwrap_or("usd").to_uppercase();
            let settings = mailer.app_link("/settings")?;
            let vars = Vars::from([
                ("org_name", org.name.clone()),
                ("plan_name", plan),
                (
                    "amount_due",
                    number("amount_due")
                        .map(|m| amount(m, &currency))
                        .unwrap_or_else(|| "see invoice".into()),
                ),
                ("currency", currency),
                (
                    "attempt_count",
                    number("attempt_count").unwrap_or(1).to_string(),
                ),
                (
                    "retry_date",
                    when("next_payment_attempt")
                        .map(date)
                        .unwrap_or_else(|| "not scheduled".into()),
                ),
                (
                    "grace_period_end",
                    date(when("grace_period_end").unwrap_or_else(Utc::now)),
                ),
                (
                    "invoice_url",
                    text("invoice_url").unwrap_or(&settings).to_string(),
                ),
                ("portal_url", settings),
            ]);
            (TransactionalTemplate::PaymentFailedDunning, to, vars)
        }
        _ => return Ok(Outcome::Done("unknown_event")),
    };
    if to.is_empty() {
        // A welcome waits for the owner's address; a dunning notice has
        // nobody to go to.
        return Ok(if event.event_name == WORKSPACE_PROVISIONED {
            Outcome::Defer
        } else {
            Outcome::Done("no_recipients")
        });
    }
    send_each(storage, mailer, template, &vars, &to, &source).await?;
    Ok(Outcome::Done("sent"))
}

/// Close the row, or schedule the next attempt. `table`/column names are
/// constants from this module.
async fn settle(
    storage: &Storage,
    org_id: Uuid,
    sql_done: &'static str,
    sql_retry: &'static str,
    id: Uuid,
    attempts: i32,
    result: Result<Outcome, NotifyError>,
) -> Result<bool, NotifyError> {
    let outcome = match result {
        Ok(outcome) => outcome,
        Err(error) => {
            tracing::warn!(
                event = "email.delivery_failed",
                org_id = %org_id,
                row_id = %id,
                error = %error,
                "email not delivered; will retry"
            );
            Outcome::Defer
        }
    };
    let mut tx = storage.begin_in_org(org_id).await?;
    let done = match outcome {
        Outcome::Done(label) => {
            sqlx::query(sql_done)
                .bind(id)
                .bind(label)
                .execute(&mut *tx)
                .await?;
            true
        }
        Outcome::Defer => {
            let wait = (30_i64 << attempts.clamp(0, 10)).min(MAX_BACKOFF_SECS);
            sqlx::query(sql_retry)
                .bind(id)
                .bind(wait as f64)
                .execute(&mut *tx)
                .await?;
            false
        }
    };
    tx.commit().await?;
    Ok(done)
}

async fn organizations(storage: &Storage) -> Result<Vec<Org>, NotifyError> {
    // `organizations` is not under row security, so this sweep works under the
    // restricted role.
    let rows: Vec<(Uuid, String)> = sqlx::query_as("SELECT id, name FROM organizations")
        .fetch_all(storage.pool())
        .await?;
    Ok(rows
        .into_iter()
        .map(|(id, name)| Org { id, name })
        .collect())
}

async fn org_credit_signals(
    storage: &Storage,
    mailer: &Mailer,
    org: &Org,
) -> Result<usize, NotifyError> {
    let mut tx = storage.begin_in_org(org.id).await?;
    let signals: Vec<Signal> = sqlx::query_as(
        "SELECT id, credit_period, threshold_pct, notify_attempts \
         FROM credit_threshold_signals \
         WHERE org_id = $1 AND notified_at IS NULL \
           AND (notify_next_attempt_at IS NULL OR notify_next_attempt_at <= now()) \
         ORDER BY credit_period, threshold_pct",
    )
    .bind(org.id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;

    let mut closed = 0;
    for signal in signals {
        let result = credit_signal(storage, mailer, org, &signal).await;
        closed += usize::from(
            settle(
                storage,
                org.id,
                "UPDATE credit_threshold_signals \
                 SET notified_at = now(), notification_outcome = $2 WHERE id = $1",
                "UPDATE credit_threshold_signals \
                 SET notify_attempts = notify_attempts + 1, \
                     notify_next_attempt_at = now() + make_interval(secs => $2) WHERE id = $1",
                signal.id,
                signal.notify_attempts,
                result,
            )
            .await?,
        );
    }
    Ok(closed)
}

async fn org_outbox(storage: &Storage, mailer: &Mailer, org: &Org) -> Result<usize, NotifyError> {
    let mut tx = storage.begin_in_org(org.id).await?;
    let events: Vec<Event> = sqlx::query_as(
        "SELECT id, event_name, source_key, payload, attempts FROM email_outbox \
         WHERE org_id = $1 AND processed_at IS NULL \
           AND (next_attempt_at IS NULL OR next_attempt_at <= now()) \
         ORDER BY created_at",
    )
    .bind(org.id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;

    let mut closed = 0;
    for event in events {
        let result = outbox_event(storage, mailer, org, &event).await;
        closed += usize::from(
            settle(
                storage,
                org.id,
                "UPDATE email_outbox SET processed_at = now(), outcome = $2 WHERE id = $1",
                "UPDATE email_outbox SET attempts = attempts + 1, \
                     next_attempt_at = now() + make_interval(secs => $2) WHERE id = $1",
                event.id,
                event.attempts,
                result,
            )
            .await?,
        );
    }
    Ok(closed)
}

/// Deliver due credit threshold notifications. Returns how many signals were
/// closed. One organization's failure does not stop the others.
pub async fn deliver_credit_thresholds(
    storage: &Storage,
    mailer: &Mailer,
) -> Result<usize, NotifyError> {
    let mut closed = 0;
    for org in organizations(storage).await? {
        match org_credit_signals(storage, mailer, &org).await {
            Ok(n) => closed += n,
            Err(e) => {
                tracing::warn!(event = "email.credit_sweep_failed", org_id = %org.id, error = %e)
            }
        }
    }
    Ok(closed)
}

/// Deliver due outbox events. Returns how many were closed.
pub async fn deliver_outbox(storage: &Storage, mailer: &Mailer) -> Result<usize, NotifyError> {
    let mut closed = 0;
    // Story 66.6 records workspace.provisioned in its own table. Copy those
    // events into email_outbox first, when that table exists.
    if provisioning_events_exist(storage).await? {
        for org in organizations(storage).await? {
            if let Err(e) = import_provisioning_events(storage, &org).await {
                tracing::warn!(event = "email.provisioning_import_failed", org_id = %org.id, error = %e)
            }
        }
    }
    for org in organizations(storage).await? {
        match org_outbox(storage, mailer, &org).await {
            Ok(n) => closed += n,
            Err(e) => {
                tracing::warn!(event = "email.outbox_sweep_failed", org_id = %org.id, error = %e)
            }
        }
    }
    Ok(closed)
}

/// Apply WorkOS memberships that arrived before their organization or operator
/// was mapped. Returns how many memberships were applied.
///
/// A membership is applied once both are mapped, and again only when a newer
/// event for the same user and organization arrived after it was applied. An
/// active membership whose role is not an Anseo role is logged and not counted:
/// it neither grants a role nor removes or changes the one already held.
/// Memberships that were already mapped when their event arrived are marked
/// applied by the webhook itself.
pub async fn reconcile_memberships(storage: &Storage) -> Result<usize, NotifyError> {
    let pending: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT m.membership_id, m.workos_user_id, m.workos_org_id \
         FROM workos_memberships m \
         JOIN operators o ON o.workos_user_id = m.workos_user_id \
         JOIN organizations g ON g.workos_org_id = m.workos_org_id \
         WHERE m.applied_at IS NULL OR EXISTS ( \
             SELECT 1 FROM workos_memberships n \
             WHERE n.workos_user_id = m.workos_user_id AND n.workos_org_id = m.workos_org_id \
               AND n.received_at > m.applied_at) \
         ORDER BY m.membership_id",
    )
    .fetch_all(storage.pool())
    .await?;
    let mut applied = 0;
    let mut seen = std::collections::BTreeSet::new();
    for (_, user, workos_org) in pending {
        if !seen.insert((user.clone(), workos_org.clone())) {
            continue;
        }
        match apply_membership(storage, &user, &workos_org).await {
            Ok(true) => applied += 1,
            Ok(false) => {}
            Err(e) => tracing::warn!(event = "email.membership_reconcile_failed", error = %e),
        }
    }
    Ok(applied)
}

async fn apply_membership(
    storage: &Storage,
    user: &str,
    workos_org: &str,
) -> Result<bool, NotifyError> {
    let mut tx = storage.pool().begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 663))")
        .bind(format!("{user}:{workos_org}"))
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
    let (Some(org), Some(operator)) = (org, operator) else {
        return Ok(false);
    };
    sqlx::query("SELECT set_config('app.org', $1, true)")
        .bind(org.to_string())
        .execute(&mut *tx)
        .await?;
    // The newest active membership decides; `None` means there is none. A slug
    // is known when it names an `org_role` value.
    let effective: Option<(Option<String>, bool)> = sqlx::query_as(
        "SELECT role_slug, \
                COALESCE(role_slug = ANY (enum_range(NULL::org_role)::text[]), FALSE) \
         FROM workos_memberships \
         WHERE workos_user_id = $1 AND workos_org_id = $2 AND active AND NOT deleted \
         ORDER BY last_event_at DESC, membership_id LIMIT 1",
    )
    .bind(user)
    .bind(workos_org)
    .fetch_optional(&mut *tx)
    .await?;
    let applied = !matches!(effective, Some((_, false)));
    match effective {
        // An active membership whose role is not an Anseo role grants nothing
        // and takes nothing away: the member keeps the role they have, if any.
        Some((role, false)) => {
            tracing::warn!(
                event = "email.membership_unknown_role",
                workos_user_id = %user,
                workos_org_id = %workos_org,
                role_slug = role.as_deref().unwrap_or(""),
                "membership role is not an Anseo role; the stored role is left unchanged"
            );
        }
        Some((role, true)) => {
            sqlx::query(
                "INSERT INTO operator_org_roles (operator_id, org_id, role) \
                 VALUES ($1, $2, $3::org_role) \
                 ON CONFLICT (operator_id, org_id) DO UPDATE SET role = EXCLUDED.role",
            )
            .bind(operator)
            .bind(org)
            .bind(role)
            .execute(&mut *tx)
            .await?;
        }
        None => {
            sqlx::query("DELETE FROM operator_org_roles WHERE operator_id = $1 AND org_id = $2")
                .bind(operator)
                .bind(org)
                .execute(&mut *tx)
                .await?;
            sqlx::query(
                "DELETE FROM brand_grants WHERE operator_id = $1 AND org_id = $2 \
                 AND NOT EXISTS (SELECT 1 FROM workos_memberships \
                     WHERE workos_user_id = $3 AND workos_org_id = $4 AND NOT deleted)",
            )
            .bind(operator)
            .bind(org)
            .bind(user)
            .bind(workos_org)
            .execute(&mut *tx)
            .await?;
        }
    }
    sqlx::query(
        "UPDATE workos_memberships SET applied_at = now() \
         WHERE workos_user_id = $1 AND workos_org_id = $2",
    )
    .bind(user)
    .bind(workos_org)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(applied)
}

async fn provisioning_events_exist(storage: &Storage) -> Result<bool, NotifyError> {
    let exists: bool = sqlx::query_scalar(
        "SELECT to_regclass('public.workspace_provisioning_events') IS NOT NULL",
    )
    .fetch_one(storage.pool())
    .await?;
    Ok(exists)
}

/// Move one organization's unconsumed workspace.provisioned events into
/// email_outbox, marking them consumed in the same transaction. The outbox
/// key is the organization, so a workspace is welcomed once.
async fn import_provisioning_events(storage: &Storage, org: &Org) -> Result<(), NotifyError> {
    let mut tx = storage.begin_in_org(org.id).await?;
    let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT id, operator_id FROM workspace_provisioning_events          WHERE org_id = $1 AND consumed_at IS NULL AND event_type = 'workspace.provisioned'          ORDER BY created_at FOR UPDATE",
    )
    .bind(org.id)
    .fetch_all(&mut *tx)
    .await?;
    for (id, operator_id) in rows {
        anseo_storage::repositories::email_outbox::emit_workspace_provisioned(
            &mut tx,
            org.id,
            operator_id,
        )
        .await?;
        sqlx::query("UPDATE workspace_provisioning_events SET consumed_at = now() WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}
