//! Story 65.3 — log of verified Stripe events and of the recorded attempts to
//! process them.
//!
//! `stripe_event_log` has one row per event; `stripe_event_attempts` has one
//! row per recorded delivery and per operator replay. Both are under forced row
//! security and admit only transactions that set `app.stripe_event_log`, which
//! only this module does (see the header of
//! `20261230190000_credit_adjustments_and_stripe_event_log.sql`).
//!
//! The log describes what happened. What keeps an event from being applied
//! twice stays `stripe_events` and `stripe_payment_dedup`.

use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::repositories::org_audit;

/// `org_audit_events.action` of one operator replay.
pub const REPLAY_AUDIT_ACTION: &str = "operator.stripe_event.replayed";

/// What one attempt to process an event led to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventOutcome {
    /// An attempt started and no result is recorded.
    Received,
    Processed,
    /// The event was already recorded in `stripe_events`.
    Duplicate,
    IgnoredStale,
    IgnoredUnhandled,
    Failed,
}

impl EventOutcome {
    pub const ALL: [EventOutcome; 6] = [
        Self::Received,
        Self::Processed,
        Self::Duplicate,
        Self::IgnoredStale,
        Self::IgnoredUnhandled,
        Self::Failed,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Received => "received",
            Self::Processed => "processed",
            Self::Duplicate => "duplicate",
            Self::IgnoredStale => "ignored_stale",
            Self::IgnoredUnhandled => "ignored_unhandled",
            Self::Failed => "failed",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|o| o.as_str() == value)
    }
}

/// The webhook route that received an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventSource {
    /// `POST /v1/webhooks/stripe`.
    Global,
    /// `POST /v1/orgs/:org_id/billing/stripe-webhook`, with the path's
    /// organization.
    OrgPath(Uuid),
}

impl EventSource {
    fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::OrgPath(_) => "org_path",
        }
    }

    fn org_id(self) -> Option<Uuid> {
        match self {
            Self::Global => None,
            Self::OrgPath(org_id) => Some(org_id),
        }
    }
}

/// A verified event, already reduced to its allow-listed fields.
#[derive(Debug, Clone)]
pub struct LoggedEvent {
    pub event_id: String,
    pub event_type: String,
    pub payload: Value,
    pub replayable: bool,
    pub source: EventSource,
}

/// The result of a finished attempt. `failure_reason` must be a fixed code.
#[derive(Debug, Clone, Copy)]
pub struct AttemptResult {
    pub outcome: EventOutcome,
    pub failure_reason: Option<&'static str>,
    pub org_id: Option<Uuid>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct StripeEventRow {
    pub event_id: String,
    pub event_type: String,
    pub org_id: Option<Uuid>,
    pub outcome: String,
    pub failure_reason: Option<String>,
    pub payload: Value,
    pub replayable: bool,
    pub source: String,
    pub received_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub replay_count: i32,
    pub duplicate_count: i32,
}

impl StripeEventRow {
    /// The route whose processing rules apply to this event.
    pub fn event_source(&self) -> EventSource {
        match self.org_id {
            Some(org_id) if self.source == "org_path" => EventSource::OrgPath(org_id),
            _ => EventSource::Global,
        }
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct StripeEventAttemptRow {
    pub id: Uuid,
    pub kind: String,
    pub actor: Option<String>,
    pub reason: Option<String>,
    pub outcome: String,
    pub failure_reason: Option<String>,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

/// Filters of the event list. `from` is inclusive and `to` exclusive, both on
/// `received_at`.
#[derive(Debug, Clone, Default)]
pub struct StripeEventFilter {
    pub event_type: Option<String>,
    /// `Duplicate` selects events whose outcome is `duplicate` and events with a
    /// recorded duplicate delivery, whatever their own outcome is. Every other
    /// value selects by outcome alone.
    pub outcome: Option<EventOutcome>,
    pub org_id: Option<Uuid>,
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
}

const EVENT_COLUMNS: &str = "event_id, event_type, org_id, outcome, failure_reason, payload, \
                             replayable, source, received_at, updated_at, replay_count, \
                             duplicate_count";

#[derive(Debug, Clone)]
pub struct StripeEventLogRepo<'a> {
    pool: &'a PgPool,
}

impl<'a> StripeEventLogRepo<'a> {
    pub fn new(pool: &'a PgPool) -> Self {
        Self { pool }
    }

    /// A transaction that may use the log tables. It waits at most two seconds
    /// for each lock, so a blocked log table cannot hold up a webhook for long.
    async fn begin(&self) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "SELECT set_config('app.stripe_event_log', 'on', true), \
                    set_config('lock_timeout', '2s', true)",
        )
        .execute(&mut *tx)
        .await?;
        Ok(tx)
    }

    /// Record that a delivery started, and return its attempt id. The first
    /// delivery creates the event row with outcome `received`; a later one
    /// keeps the row's outcome, payload and `received_at`.
    pub async fn start_delivery(&self, event: &LoggedEvent) -> Result<Uuid, sqlx::Error> {
        let mut tx = self.begin().await?;
        let attempt_id = start_delivery_in_tx(&mut tx, event).await?;
        tx.commit().await?;
        Ok(attempt_id)
    }

    /// Record a delivery that was not processed, start and result together.
    pub async fn record_delivery(
        &self,
        event: &LoggedEvent,
        result: AttemptResult,
    ) -> Result<(), sqlx::Error> {
        let mut tx = self.begin().await?;
        let attempt_id = start_delivery_in_tx(&mut tx, event).await?;
        finish_attempt_in_tx(&mut tx, attempt_id, result).await?;
        tx.commit().await
    }

    /// Record the result of a delivery started with [`Self::start_delivery`].
    pub async fn finish_delivery(
        &self,
        attempt_id: Uuid,
        result: AttemptResult,
    ) -> Result<(), sqlx::Error> {
        let mut tx = self.begin().await?;
        finish_attempt_in_tx(&mut tx, attempt_id, result).await?;
        tx.commit().await
    }

    /// Record who replays an event and why, and count the replay. `None` when
    /// the event is not in the log. The caller must not process the event
    /// unless this committed.
    pub async fn start_replay(
        &self,
        event_id: &str,
        actor: &str,
        reason: &str,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        let mut tx = self.begin().await?;
        let counted = sqlx::query(
            "UPDATE stripe_event_log \
             SET replay_count = replay_count + 1, updated_at = now() \
             WHERE event_id = $1",
        )
        .bind(event_id)
        .execute(&mut *tx)
        .await?;
        if counted.rows_affected() == 0 {
            return Ok(None);
        }
        let attempt_id = sqlx::query_scalar(
            "INSERT INTO stripe_event_attempts (event_id, kind, actor, reason, outcome) \
             VALUES ($1, 'replay', $2, $3, 'received') RETURNING id",
        )
        .bind(event_id)
        .bind(actor)
        .bind(reason)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(attempt_id))
    }

    /// Record the result of a replay. When it resolved to an existing
    /// organization, one `org_audit_events` row with the actor, event id,
    /// reason and result is written in the same transaction.
    pub async fn finish_replay(
        &self,
        attempt_id: Uuid,
        result: AttemptResult,
    ) -> Result<(), sqlx::Error> {
        let mut tx = self.begin().await?;
        finish_attempt_in_tx(&mut tx, attempt_id, result).await?;
        if let Some(org_id) = result.org_id {
            let exists: bool =
                sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM organizations WHERE id = $1)")
                    .bind(org_id)
                    .fetch_one(&mut *tx)
                    .await?;
            if exists {
                let (event_id, actor, reason): (String, String, String) = sqlx::query_as(
                    "SELECT event_id, actor, reason FROM stripe_event_attempts WHERE id = $1",
                )
                .bind(attempt_id)
                .fetch_one(&mut *tx)
                .await?;
                sqlx::query("SELECT set_config('app.org', $1, true)")
                    .bind(org_id.to_string())
                    .execute(&mut *tx)
                    .await?;
                org_audit::append_in_tx(
                    &mut tx,
                    org_id,
                    &actor,
                    REPLAY_AUDIT_ACTION,
                    Some(&event_id),
                    &json!({
                        "attempt_id": attempt_id,
                        "event_id": event_id,
                        "reason": reason,
                        "outcome": result.outcome.as_str(),
                        "failure_reason": result.failure_reason,
                    }),
                )
                .await?;
            }
        }
        tx.commit().await
    }

    pub async fn get(&self, event_id: &str) -> Result<Option<StripeEventRow>, sqlx::Error> {
        let mut tx = self.begin().await?;
        let row = sqlx::query_as(&format!(
            "SELECT {EVENT_COLUMNS} FROM stripe_event_log WHERE event_id = $1"
        ))
        .bind(event_id)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(row)
    }

    /// The attempts of an event, newest first.
    pub async fn attempts(
        &self,
        event_id: &str,
        limit: i64,
    ) -> Result<Vec<StripeEventAttemptRow>, sqlx::Error> {
        let mut tx = self.begin().await?;
        let rows = sqlx::query_as(
            "SELECT id, kind, actor, reason, outcome, failure_reason, started_at, finished_at \
             FROM stripe_event_attempts WHERE event_id = $1 \
             ORDER BY started_at DESC, id DESC LIMIT $2",
        )
        .bind(event_id)
        .bind(limit)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(rows)
    }

    /// Events by `received_at` then `event_id`, newest first, strictly after
    /// the `(received_at, event_id)` position when one is given.
    pub async fn list(
        &self,
        filter: &StripeEventFilter,
        after: Option<(DateTime<Utc>, &str)>,
        limit: i64,
    ) -> Result<Vec<StripeEventRow>, sqlx::Error> {
        let mut tx = self.begin().await?;
        let rows = sqlx::query_as(&format!(
            "SELECT {EVENT_COLUMNS} FROM stripe_event_log \
             WHERE ($1::text IS NULL OR event_type = $1) \
               AND ($2::text IS NULL OR outcome = $2 \
                    OR ($2 = 'duplicate' AND duplicate_count > 0)) \
               AND ($3::uuid IS NULL OR org_id = $3) \
               AND ($4::timestamptz IS NULL OR received_at >= $4) \
               AND ($5::timestamptz IS NULL OR received_at < $5) \
               AND ($6::timestamptz IS NULL OR (received_at, event_id) < ($6, $7)) \
             ORDER BY received_at DESC, event_id DESC \
             LIMIT $8"
        ))
        .bind(filter.event_type.as_deref())
        .bind(filter.outcome.map(EventOutcome::as_str))
        .bind(filter.org_id)
        .bind(filter.from)
        .bind(filter.to)
        .bind(after.map(|(at, _)| at))
        .bind(after.map(|(_, id)| id))
        .bind(limit)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(rows)
    }
}

async fn start_delivery_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    event: &LoggedEvent,
) -> Result<Uuid, sqlx::Error> {
    // Until the event is `processed` or `ignored_stale`, a replay follows the
    // rules of the route that received it last.
    sqlx::query(
        "INSERT INTO stripe_event_log AS log \
             (event_id, event_type, org_id, outcome, payload, replayable, source) \
         VALUES ($1, $2, $3, 'received', $4, $5, $6) \
         ON CONFLICT (event_id) DO UPDATE SET \
             source = CASE WHEN log.outcome IN ('processed', 'ignored_stale') \
                           THEN log.source ELSE EXCLUDED.source END, \
             org_id = CASE WHEN log.outcome IN ('processed', 'ignored_stale') \
                           THEN log.org_id ELSE COALESCE(EXCLUDED.org_id, log.org_id) END, \
             updated_at = now()",
    )
    .bind(&event.event_id)
    .bind(&event.event_type)
    .bind(event.source.org_id())
    .bind(&event.payload)
    .bind(event.replayable)
    .bind(event.source.as_str())
    .execute(&mut **tx)
    .await?;
    sqlx::query_scalar(
        "INSERT INTO stripe_event_attempts (event_id, kind, outcome) \
         VALUES ($1, 'delivery', 'received') RETURNING id",
    )
    .bind(&event.event_id)
    .fetch_one(&mut **tx)
    .await
}

/// Finish an attempt and carry its outcome to the event row.
///
/// `processed` and `ignored_stale` mean the event is in `stripe_events`, so no
/// later attempt replaces them. `duplicate` means the same without knowing the
/// first result, so only one of those two replaces it. Any other outcome is
/// replaced by that of the attempt finished last.
async fn finish_attempt_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    attempt_id: Uuid,
    result: AttemptResult,
) -> Result<(), sqlx::Error> {
    let (event_id, kind): (String, String) = sqlx::query_as(
        "UPDATE stripe_event_attempts \
         SET outcome = $2, failure_reason = $3, finished_at = clock_timestamp() \
         WHERE id = $1 RETURNING event_id, kind",
    )
    .bind(attempt_id)
    .bind(result.outcome.as_str())
    .bind(result.failure_reason)
    .fetch_one(&mut **tx)
    .await?;
    let duplicate_delivery = kind == "delivery" && result.outcome == EventOutcome::Duplicate;
    sqlx::query(
        "UPDATE stripe_event_log \
         SET duplicate_count = duplicate_count + $2, updated_at = now() \
         WHERE event_id = $1",
    )
    .bind(&event_id)
    .bind(i32::from(duplicate_delivery))
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "UPDATE stripe_event_log \
         SET outcome = $2, failure_reason = $3, org_id = COALESCE($4, org_id) \
         WHERE event_id = $1 \
           AND outcome NOT IN ('processed', 'ignored_stale') \
           AND (outcome <> 'duplicate' OR $2 IN ('processed', 'ignored_stale'))",
    )
    .bind(&event_id)
    .bind(result.outcome.as_str())
    .bind(result.failure_reason)
    .bind(result.org_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
