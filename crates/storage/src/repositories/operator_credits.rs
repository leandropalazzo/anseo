//! Story 65.3 — operator reads of Run Credit balances and ledgers.
//!
//! The tenant tables are under forced row security. Each read opens one
//! transaction per organization, scoped with a transaction-local `app.org`,
//! and writes one `org_audit_events` row in that same transaction. When the
//! audit row cannot be written the read fails.

use chrono::{DateTime, Utc};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::repositories::org_audit;
use crate::repositories::org_scope::begin_in_org;

/// `org_audit_events.action` of one organization shown in a balance list.
pub const BALANCES_READ_AUDIT_ACTION: &str = "operator.credits.balances_read";
/// `org_audit_events.action` of one ledger page.
pub const LEDGER_READ_AUDIT_ACTION: &str = "operator.credits.ledger_read";

/// One unexpired top-up purchase, including one that is fully used.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct TopupBucket {
    pub allocation_id: Uuid,
    pub sku: String,
    pub credits_qcr: i32,
    pub remaining_qcr: i32,
    pub expires_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct OrgCreditOverview {
    pub org_id: Uuid,
    pub slug: String,
    pub name: String,
    pub created_at: DateTime<Utc>,
    /// `None` when the organization has no entitlement row.
    pub plan: Option<String>,
    pub monthly_remaining_qcr: i32,
    /// The stored balance less allocations that expired and are not swept yet.
    pub topup_remaining_qcr: i32,
    /// `None` when the organization has no balance row.
    pub monthly_reset_at: Option<DateTime<Utc>>,
    pub topup_buckets: Vec<TopupBucket>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct LedgerRow {
    pub id: Uuid,
    pub delta_qcr: i32,
    pub bucket: String,
    pub reason: String,
    pub ref_id: Option<String>,
    pub engine_tier: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
    pub topup_allocation_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
}

/// Filters of a ledger page. `from` is inclusive and `to` exclusive.
#[derive(Debug, Clone, Default)]
pub struct LedgerFilter {
    pub bucket: Option<&'static str>,
    pub reason: Option<String>,
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
}

#[derive(Debug, sqlx::FromRow)]
struct OrgRow {
    id: Uuid,
    slug: String,
    name: String,
    created_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct OperatorCreditsRepo<'a> {
    pool: &'a PgPool,
}

impl<'a> OperatorCreditsRepo<'a> {
    pub fn new(pool: &'a PgPool) -> Self {
        Self { pool }
    }

    /// Organizations by `created_at` then `id`, newest first, strictly after
    /// the given position, with their stored balances.
    ///
    /// `organizations` carries no row security. Nothing but the audit rows is
    /// written: expiries and renewals that are due stay due.
    pub async fn list_balances(
        &self,
        actor: &str,
        after: Option<(DateTime<Utc>, Uuid)>,
        limit: i64,
    ) -> Result<Vec<OrgCreditOverview>, sqlx::Error> {
        let orgs: Vec<OrgRow> = sqlx::query_as(
            "SELECT id, slug, name, created_at FROM organizations \
             WHERE $1::timestamptz IS NULL OR (created_at, id) < ($1, $2) \
             ORDER BY created_at DESC, id DESC LIMIT $3",
        )
        .bind(after.map(|(at, _)| at))
        .bind(after.map(|(_, id)| id))
        .bind(limit)
        .fetch_all(self.pool)
        .await?;
        let mut overviews = Vec::with_capacity(orgs.len());
        for org in orgs {
            overviews.push(self.read_overview(actor, org).await?);
        }
        Ok(overviews)
    }

    async fn read_overview(
        &self,
        actor: &str,
        org: OrgRow,
    ) -> Result<OrgCreditOverview, sqlx::Error> {
        let mut tx = begin_in_org(self.pool.into(), org.id).await?;
        let plan: Option<String> =
            sqlx::query_scalar("SELECT plan FROM org_entitlements WHERE org_id = $1")
                .bind(org.id)
                .fetch_optional(&mut *tx)
                .await?;
        // One statement, so the balance and the expired sum are one snapshot.
        let balance: Option<(i32, i32, DateTime<Utc>)> = sqlx::query_as(
            "SELECT b.monthly_remaining_qcr, \
                    GREATEST(0, b.topup_remaining_qcr - COALESCE(( \
                        SELECT SUM(a.remaining_qcr) FROM topup_allocations a \
                        WHERE a.org_id = b.org_id AND a.expires_at <= now()), 0))::int, \
                    b.monthly_reset_at \
             FROM org_credit_balances b WHERE b.org_id = $1",
        )
        .bind(org.id)
        .fetch_optional(&mut *tx)
        .await?;
        let topup_buckets = sqlx::query_as(
            "SELECT id AS allocation_id, sku, credits_qcr, remaining_qcr, expires_at, created_at \
             FROM topup_allocations WHERE org_id = $1 AND expires_at > now() \
             ORDER BY expires_at ASC, created_at ASC, id ASC",
        )
        .bind(org.id)
        .fetch_all(&mut *tx)
        .await?;
        org_audit::append_in_tx(
            &mut tx,
            org.id,
            actor,
            BALANCES_READ_AUDIT_ACTION,
            None,
            &json!({}),
        )
        .await?;
        tx.commit().await?;
        Ok(OrgCreditOverview {
            org_id: org.id,
            slug: org.slug,
            name: org.name,
            created_at: org.created_at,
            plan,
            monthly_remaining_qcr: balance.map_or(0, |b| b.0),
            topup_remaining_qcr: balance.map_or(0, |b| b.1),
            monthly_reset_at: balance.map(|b| b.2),
            topup_buckets,
        })
    }

    /// One ledger page, by `created_at` then `id`, newest first, strictly after
    /// the given position. `None` when the organization does not exist.
    pub async fn list_ledger(
        &self,
        actor: &str,
        org_id: Uuid,
        filter: &LedgerFilter,
        after: Option<(DateTime<Utc>, Uuid)>,
        limit: i64,
    ) -> Result<Option<Vec<LedgerRow>>, sqlx::Error> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM organizations WHERE id = $1)")
                .bind(org_id)
                .fetch_one(&mut *tx)
                .await?;
        if !exists {
            return Ok(None);
        }
        let rows = sqlx::query_as(
            "SELECT id, delta_qcr, bucket, reason, ref_id, engine_tier, expires_at, \
                    topup_allocation_id, created_at \
             FROM credit_ledger \
             WHERE org_id = $1 \
               AND ($2::text IS NULL OR bucket = $2) \
               AND ($3::text IS NULL OR reason = $3) \
               AND ($4::timestamptz IS NULL OR created_at >= $4) \
               AND ($5::timestamptz IS NULL OR created_at < $5) \
               AND ($6::timestamptz IS NULL OR (created_at, id) < ($6, $7)) \
             ORDER BY created_at DESC, id DESC LIMIT $8",
        )
        .bind(org_id)
        .bind(filter.bucket)
        .bind(filter.reason.as_deref())
        .bind(filter.from)
        .bind(filter.to)
        .bind(after.map(|(at, _)| at))
        .bind(after.map(|(_, id)| id))
        .bind(limit)
        .fetch_all(&mut *tx)
        .await?;
        org_audit::append_in_tx(
            &mut tx,
            org_id,
            actor,
            LEDGER_READ_AUDIT_ACTION,
            None,
            &json!({
                "bucket": filter.bucket,
                "reason": filter.reason,
                "from": filter.from,
                "to": filter.to,
            }),
        )
        .await?;
        tx.commit().await?;
        Ok(Some(rows))
    }
}
