//! Story 60.1 — Atomic run-credit ledger repository.
//!
//! Implements the per-org credit balance (`org_credit_balances`) and append-only
//! ledger (`credit_ledger`), plus the global Stripe-event idempotency table
//! (`stripe_events`).
//!
//! All tenant methods set `app.org` transaction-locally before every query.
//! `record_stripe_event_once` is global and operates without an org context.

use chrono::{DateTime, Utc};
use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;

use crate::repositories::billing::MONTHLY_RENEWAL_STEP;
use crate::repositories::org_scope::begin_in_org;

// ---------------------------------------------------------------------------
// TopupPack (storage-local mirror of anseo_billing::CreditPackSku)
// ---------------------------------------------------------------------------

/// Credit top-up pack SKU — storage-local mirror of `anseo_billing::CreditPackSku`.
///
/// The parity test in `anseo-billing` asserts both representations have the
/// same `credits_qcr` and `as_str` values. The API layer maps between them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopupPack {
    Boost750,
    Growth2400,
    Agency6800,
}

impl TopupPack {
    /// Quarter-credit (QCR) units granted by this pack.
    pub fn credits_qcr(self) -> i32 {
        match self {
            TopupPack::Boost750 => 3_000,
            TopupPack::Growth2400 => 9_600,
            TopupPack::Agency6800 => 27_200,
        }
    }

    /// Canonical identifier string for this pack.
    pub fn as_str(self) -> &'static str {
        match self {
            TopupPack::Boost750 => "boost_750",
            TopupPack::Growth2400 => "growth_2400",
            TopupPack::Agency6800 => "agency_6800",
        }
    }
}

impl std::str::FromStr for TopupPack {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "boost_750" => Ok(TopupPack::Boost750),
            "growth_2400" => Ok(TopupPack::Growth2400),
            "agency_6800" => Ok(TopupPack::Agency6800),
            _ => Err(()),
        }
    }
}

// ---------------------------------------------------------------------------
// Domain types
// ---------------------------------------------------------------------------

/// Current credit balance for an organisation.
#[derive(Debug, Clone)]
pub struct CreditBalance {
    pub monthly_remaining_qcr: i32,
    pub topup_remaining_qcr: i32,
    pub monthly_reset_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Record returned after a successful atomic debit. Carry this to refund.
#[derive(Debug, Clone)]
pub struct DebitReceipt {
    pub org_id: Uuid,
    /// Non-negative QCR amount taken from the monthly bucket.
    pub monthly_qcr: i32,
    /// Non-negative QCR amount taken from the top-up bucket.
    pub topup_qcr: i32,
    /// Total QCR debited (monthly_qcr + topup_qcr).
    pub cost_qcr: i32,
    /// Reference identifier for the debit (generated if not supplied by caller).
    pub ref_id: Option<String>,
    pub engine_tier: Option<String>,
    /// IDs of the `credit_ledger` rows written for this debit (1 or 2 rows).
    pub ledger_ids: Vec<Uuid>,
}

impl DebitReceipt {
    /// A zero-cost receipt that records no DB change.
    pub fn zero(org_id: Uuid) -> Self {
        Self {
            org_id,
            monthly_qcr: 0,
            topup_qcr: 0,
            cost_qcr: 0,
            ref_id: None,
            engine_tier: None,
            ledger_ids: vec![],
        }
    }
}

/// Parameter for `refund_credits_atomic`. Build from a `DebitReceipt` with
/// `RefundTarget::from(&receipt)` or construct explicitly.
#[derive(Debug, Clone)]
pub struct RefundTarget {
    pub org_id: Uuid,
    /// Non-negative QCR amount to restore to the monthly bucket.
    pub monthly_qcr: i32,
    /// Non-negative QCR amount to restore to the top-up bucket.
    pub topup_qcr: i32,
    pub ref_id: String,
}

impl From<&DebitReceipt> for RefundTarget {
    fn from(r: &DebitReceipt) -> Self {
        Self {
            org_id: r.org_id,
            monthly_qcr: r.monthly_qcr,
            topup_qcr: r.topup_qcr,
            ref_id: r.ref_id.clone().unwrap_or_default(),
        }
    }
}

// ---------------------------------------------------------------------------
// CreditError
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
pub enum CreditError {
    #[error("insufficient credits: required {required_qcr} qcr, available {available_qcr} qcr")]
    InsufficientCredits {
        required_qcr: i32,
        available_qcr: i32,
    },
    #[error("invalid amount: amounts must be non-negative")]
    InvalidAmount,
    #[error("empty ref_id: a non-zero debit must supply a non-empty ref_id")]
    EmptyRefId,
    #[error("arithmetic overflow in credit accounting")]
    Overflow,
    #[error("refund conflict: ref_id '{0}' has already been refunded")]
    RefundConflict(String),
    #[error("unknown debit: no debit ledger rows found for ref_id '{0}'")]
    UnknownDebit(String),
    #[error("cross-organization refund: receipt belongs to a different organization")]
    CrossOrgRefund,
    #[error("mismatched refund split: requested amounts do not match original debit")]
    MismatchedSplit,
    #[error("duplicate debit ref_id: '{0}' already identifies a debit for this organization")]
    DuplicateDebitRefId(String),
    #[error("a manual adjustment needs a non-blank reason, actor and idempotency key")]
    BlankAdjustmentField,
    #[error("a manual adjustment cannot add top-up credits: they have no pack or expiry")]
    TopupCreditUnsupported,
    #[error("idempotency key already used for a different adjustment")]
    IdempotencyKeyConflict,
    #[error("organization not found")]
    UnknownOrganization,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

// ---------------------------------------------------------------------------
// Manual adjustments (Story 65.3)
// ---------------------------------------------------------------------------

/// `org_audit_events.action` of a manual adjustment.
pub const ADJUSTMENT_AUDIT_ACTION: &str = "operator.credits.adjusted";

/// The balance a ledger row belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreditBucket {
    Monthly,
    Topup,
}

impl CreditBucket {
    pub fn as_str(self) -> &'static str {
        match self {
            CreditBucket::Monthly => "monthly",
            CreditBucket::Topup => "topup",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        [CreditBucket::Monthly, CreditBucket::Topup]
            .into_iter()
            .find(|b| b.as_str() == value)
    }
}

/// Input of [`CreditsRepo::adjust_credits_atomic`].
#[derive(Debug, Clone, Copy)]
pub struct AdjustmentRequest<'r> {
    pub org_id: Uuid,
    pub delta_qcr: i32,
    pub bucket: CreditBucket,
    pub reason: &'r str,
    /// Unique per organization.
    pub idempotency_key: &'r str,
    pub actor: &'r str,
}

/// A manual adjustment as it was first applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adjustment {
    pub ledger_id: Uuid,
    pub org_id: Uuid,
    pub delta_qcr: i32,
    pub bucket: CreditBucket,
    pub reason: String,
    pub idempotency_key: String,
    pub actor: String,
    /// Balances right after the adjustment was first applied.
    pub monthly_remaining_qcr: i32,
    pub topup_remaining_qcr: i32,
    pub created_at: DateTime<Utc>,
}

/// Whether the call applied the adjustment or found it already applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdjustmentOutcome {
    Applied(Adjustment),
    Replayed(Adjustment),
}

// ---------------------------------------------------------------------------
// RefundRequest — unified input for refund_credits_atomic
// ---------------------------------------------------------------------------

/// Input type for `refund_credits_atomic`. Build from a `DebitReceipt` via
/// `From<&DebitReceipt>` / `From<DebitReceipt>`, or from a `RefundTarget`
/// for the explicit-split path.
pub enum RefundRequest {
    /// Explicit split: verifies amounts against the debit ledger but does not
    /// check ledger IDs or engine_tier (they are taken from the DB).
    FromTarget(RefundTarget),
    /// Receipt-based: additionally verifies ledger_ids and engine_tier so a
    /// tampered receipt is rejected.
    FromReceipt(DebitReceipt),
}

impl From<RefundTarget> for RefundRequest {
    fn from(t: RefundTarget) -> Self {
        Self::FromTarget(t)
    }
}

impl From<DebitReceipt> for RefundRequest {
    fn from(r: DebitReceipt) -> Self {
        Self::FromReceipt(r)
    }
}

impl From<&DebitReceipt> for RefundRequest {
    fn from(r: &DebitReceipt) -> Self {
        Self::FromReceipt(r.clone())
    }
}

/// A durable pending-refund row (Story 60.3 crash-recovery).
#[derive(Debug, Clone)]
pub struct PendingRefundRow {
    pub org_id: Uuid,
    pub ref_id: String,
    pub monthly_qcr: i32,
    pub topup_qcr: i32,
}

// ---------------------------------------------------------------------------
// CreditsRepo
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct CreditsRepo<'a> {
    pool: &'a sqlx::PgPool,
}

impl<'a> CreditsRepo<'a> {
    pub fn new(pool: &'a sqlx::PgPool) -> Self {
        Self { pool }
    }

    // -----------------------------------------------------------------------
    // grant_monthly_credits
    // -----------------------------------------------------------------------

    /// Reset the monthly credit balance and record one `monthly_grant` ledger row.
    ///
    /// The delta written to the ledger is `amount_qcr - previous_monthly_balance`
    /// (0 for a new row). Preserves `topup_remaining_qcr`.
    pub async fn grant_monthly_credits(
        &self,
        org_id: Uuid,
        amount_qcr: i32,
        monthly_reset_at: DateTime<Utc>,
        ref_id: Option<&str>,
    ) -> Result<(), CreditError> {
        if amount_qcr < 0 {
            return Err(CreditError::InvalidAmount);
        }
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        grant_monthly_credits_core(&mut tx, org_id, amount_qcr, monthly_reset_at, ref_id).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Transaction-level variant: use this inside an already-open transaction
    /// (e.g. combined with `record_stripe_event_once_in_tx` in Story 60.2).
    ///
    /// A SAVEPOINT wraps the grant so that a failure rolls back only this
    /// operation and does not invalidate the caller's outer transaction.
    pub async fn grant_monthly_credits_in_tx(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        org_id: Uuid,
        amount_qcr: i32,
        monthly_reset_at: DateTime<Utc>,
        ref_id: Option<&str>,
    ) -> Result<(), CreditError> {
        if amount_qcr < 0 {
            return Err(CreditError::InvalidAmount);
        }
        // Set org GUC within the caller's transaction.
        sqlx::query("SELECT set_config('app.org', $1, true)")
            .bind(org_id.to_string())
            .execute(&mut **tx)
            .await?;
        let sp = format!("sp_{}", Uuid::new_v4().simple());
        sqlx::query(&format!("SAVEPOINT {sp}"))
            .execute(&mut **tx)
            .await?;
        match grant_monthly_credits_core(tx, org_id, amount_qcr, monthly_reset_at, ref_id).await {
            Ok(()) => {
                sqlx::query(&format!("RELEASE SAVEPOINT {sp}"))
                    .execute(&mut **tx)
                    .await?;
                Ok(())
            }
            Err(e) => {
                sqlx::query(&format!("ROLLBACK TO SAVEPOINT {sp}"))
                    .execute(&mut **tx)
                    .await?;
                Err(e)
            }
        }
    }

    // -----------------------------------------------------------------------
    // grant_topup_credits
    // -----------------------------------------------------------------------

    /// Increment the top-up balance by `pack.credits_qcr()` and record one
    /// `topup_purchase` ledger row with a 90-day expiry.
    ///
    /// Creates `org_credit_balances` if none exists (monthly balance = 0).
    pub async fn grant_topup_credits(
        &self,
        org_id: Uuid,
        pack: TopupPack,
        ref_id: Option<&str>,
    ) -> Result<(), CreditError> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        grant_topup_credits_core(&mut tx, org_id, pack, ref_id).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Transaction-level variant for Story 60.2 combined event+grant commits.
    ///
    /// A SAVEPOINT wraps the grant so that a failure rolls back only this
    /// operation and does not invalidate the caller's outer transaction.
    pub async fn grant_topup_credits_in_tx(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        org_id: Uuid,
        pack: TopupPack,
        ref_id: Option<&str>,
    ) -> Result<(), CreditError> {
        sqlx::query("SELECT set_config('app.org', $1, true)")
            .bind(org_id.to_string())
            .execute(&mut **tx)
            .await?;
        let sp = format!("sp_{}", Uuid::new_v4().simple());
        sqlx::query(&format!("SAVEPOINT {sp}"))
            .execute(&mut **tx)
            .await?;
        match grant_topup_credits_core(tx, org_id, pack, ref_id).await {
            Ok(()) => {
                sqlx::query(&format!("RELEASE SAVEPOINT {sp}"))
                    .execute(&mut **tx)
                    .await?;
                Ok(())
            }
            Err(e) => {
                sqlx::query(&format!("ROLLBACK TO SAVEPOINT {sp}"))
                    .execute(&mut **tx)
                    .await?;
                Err(e)
            }
        }
    }

    // -----------------------------------------------------------------------
    // debit_credits_atomic
    // -----------------------------------------------------------------------

    /// Debit `cost_qcr` from monthly first, then top-up. Returns a receipt.
    ///
    /// A zero-cost debit is a no-op (no DB mutation, no balance row required).
    /// Returns `InsufficientCredits` if `monthly + topup < cost_qcr`.
    pub async fn debit_credits_atomic(
        &self,
        org_id: Uuid,
        cost_qcr: i32,
        ref_id: Option<&str>,
        engine_tier: Option<&str>,
    ) -> Result<DebitReceipt, CreditError> {
        if cost_qcr == 0 {
            return Ok(DebitReceipt::zero(org_id));
        }
        if cost_qcr < 0 {
            return Err(CreditError::InvalidAmount);
        }
        if ref_id == Some("") {
            return Err(CreditError::EmptyRefId);
        }

        let effective_ref = ref_id
            .map(|s| s.to_string())
            .unwrap_or_else(|| Uuid::new_v4().to_string());

        let mut tx = begin_in_org(self.pool.into(), org_id).await?;

        // Lock the balance row FIRST to establish a consistent lock order before
        // any allocation locks (expiry + debit both touch allocations after this).
        let row = sqlx::query(
            "SELECT monthly_remaining_qcr, topup_remaining_qcr \
             FROM org_credit_balances WHERE org_id = $1 FOR UPDATE",
        )
        .bind(org_id)
        .fetch_optional(&mut *tx)
        .await?;

        // Lazy expiry: run AFTER acquiring balance lock.
        expire_due_topups_locked(org_id, &mut tx).await?;

        // Lazy monthly renewal (and scheduled-cancellation downgrade): run after expiry
        // so the balance reflects the latest state before the debit check.
        {
            let billing = crate::repositories::billing::BillingRepo::new(self.pool);
            billing
                .lazy_apply_monthly_renewal_in_tx(&mut tx, org_id)
                .await?;
        }

        // If a ref_id was supplied, reject duplicates (after lock).
        if ref_id.is_some() {
            let count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM credit_ledger \
                 WHERE org_id = $1 AND ref_id = $2 AND reason = 'debit'",
            )
            .bind(org_id)
            .bind(&effective_ref)
            .fetch_one(&mut *tx)
            .await?;
            if count > 0 {
                // Commit expiry changes even though the debit is a duplicate.
                tx.commit().await?;
                return Err(CreditError::DuplicateDebitRefId(effective_ref));
            }
        }

        // Re-read balance after expiry (the FOR UPDATE is still held on the row).
        let (monthly_rem, topup_rem) = {
            let reread = sqlx::query(
                "SELECT monthly_remaining_qcr, topup_remaining_qcr \
                 FROM org_credit_balances WHERE org_id = $1",
            )
            .bind(org_id)
            .fetch_optional(&mut *tx)
            .await?;
            match reread {
                Some(r) => (r.try_get::<i32, _>(0)?, r.try_get::<i32, _>(1)?),
                None => match &row {
                    Some(r) => (r.try_get::<i32, _>(0)?, r.try_get::<i32, _>(1)?),
                    None => (0_i32, 0_i32),
                },
            }
        };

        let available: i64 = i64::from(monthly_rem) + i64::from(topup_rem);
        if available < i64::from(cost_qcr) {
            // Commit expiry changes even though the debit fails: expired credits are
            // gone regardless, and we must not roll them back.
            tx.commit().await?;
            return Err(CreditError::InsufficientCredits {
                required_qcr: cost_qcr,
                available_qcr: i32::try_from(available).unwrap_or(i32::MAX),
            });
        }

        let monthly_used = monthly_rem.min(cost_qcr);
        let topup_used = cost_qcr
            .checked_sub(monthly_used)
            .ok_or(CreditError::Overflow)?;

        // Update balance.
        sqlx::query(
            "UPDATE org_credit_balances \
             SET monthly_remaining_qcr = monthly_remaining_qcr - $1, \
                 topup_remaining_qcr   = topup_remaining_qcr   - $2, \
                 updated_at = now() \
             WHERE org_id = $3",
        )
        .bind(monthly_used)
        .bind(topup_used)
        .bind(org_id)
        .execute(&mut *tx)
        .await?;

        let mut ledger_ids = Vec::new();

        if monthly_used > 0 {
            let id: Uuid = sqlx::query_scalar(
                "INSERT INTO credit_ledger \
                 (org_id, delta_qcr, bucket, reason, ref_id, engine_tier) \
                 VALUES ($1, $2, 'monthly', 'debit', $3, $4) RETURNING id",
            )
            .bind(org_id)
            .bind(-monthly_used)
            .bind(&effective_ref)
            .bind(engine_tier)
            .fetch_one(&mut *tx)
            .await?;
            ledger_ids.push(id);
        }

        if topup_used > 0 {
            // Consume from FIFO allocations (expires_at ASC, created_at ASC, id ASC).
            let alloc_rows = sqlx::query(
                "SELECT id, remaining_qcr FROM topup_allocations \
                 WHERE org_id = $1 AND expires_at > now() AND remaining_qcr > 0 \
                 ORDER BY expires_at ASC, created_at ASC, id ASC \
                 FOR UPDATE",
            )
            .bind(org_id)
            .fetch_all(&mut *tx)
            .await?;

            let mut topup_remaining = topup_used;

            for alloc_row in &alloc_rows {
                if topup_remaining == 0 {
                    break;
                }
                let alloc_id: Uuid = alloc_row.try_get(0)?;
                let alloc_remaining: i32 = alloc_row.try_get(1)?;
                let take = alloc_remaining.min(topup_remaining);

                sqlx::query(
                    "UPDATE topup_allocations \
                     SET remaining_qcr = remaining_qcr - $1 WHERE id = $2",
                )
                .bind(take)
                .bind(alloc_id)
                .execute(&mut *tx)
                .await?;

                let id: Uuid = sqlx::query_scalar(
                    "INSERT INTO credit_ledger \
                     (org_id, delta_qcr, bucket, reason, ref_id, engine_tier, topup_allocation_id) \
                     VALUES ($1, $2, 'topup', 'debit', $3, $4, $5) RETURNING id",
                )
                .bind(org_id)
                .bind(-take)
                .bind(&effective_ref)
                .bind(engine_tier)
                .bind(alloc_id)
                .fetch_one(&mut *tx)
                .await?;
                ledger_ids.push(id);
                topup_remaining -= take;
            }

            // Fallback for any remaining not covered by allocations (legacy/seeded data).
            if topup_remaining > 0 {
                let id: Uuid = sqlx::query_scalar(
                    "INSERT INTO credit_ledger \
                     (org_id, delta_qcr, bucket, reason, ref_id, engine_tier) \
                     VALUES ($1, $2, 'topup', 'debit', $3, $4) RETURNING id",
                )
                .bind(org_id)
                .bind(-topup_remaining)
                .bind(&effective_ref)
                .bind(engine_tier)
                .fetch_one(&mut *tx)
                .await?;
                ledger_ids.push(id);
            }
        }

        tx.commit().await?;

        Ok(DebitReceipt {
            org_id,
            monthly_qcr: monthly_used,
            topup_qcr: topup_used,
            cost_qcr,
            ref_id: Some(effective_ref),
            engine_tier: engine_tier.map(str::to_string),
            ledger_ids,
        })
    }

    // -----------------------------------------------------------------------
    // refund_credits_atomic
    // -----------------------------------------------------------------------

    /// Refund a previous debit, restoring each bucket by exactly the amount
    /// recorded in the original debit ledger rows.
    ///
    /// Accepts a `RefundTarget` (explicit split) or a `DebitReceipt` / `&DebitReceipt`
    /// (receipt-based, which additionally verifies ledger_ids and engine_tier).
    ///
    /// - A zero `RefundTarget` (all amounts zero, empty ref_id) is a no-op.
    /// - A zero `DebitReceipt` is a no-op only when it is a genuine zero receipt:
    ///   cost_qcr == 0, all amounts zero, no ledger_ids, ref_id None, engine_tier None.
    /// - A second refund of the same debit returns `RefundConflict` without mutation.
    /// - Compensating ledger rows copy the original `engine_tier` from the debit rows.
    pub async fn refund_credits_atomic<R: Into<RefundRequest>>(
        &self,
        org_id: Uuid,
        request: R,
    ) -> Result<(), CreditError> {
        let request = request.into();

        // Extract common fields and perform variant-specific pre-checks.
        let (ref_id, monthly_qcr, topup_qcr, expected_ids, expected_tier) = match &request {
            RefundRequest::FromTarget(t) => {
                if t.org_id != org_id {
                    return Err(CreditError::CrossOrgRefund);
                }
                if t.monthly_qcr < 0 || t.topup_qcr < 0 {
                    return Err(CreditError::InvalidAmount);
                }
                // All-zero with empty ref_id is a genuine no-op.
                if t.monthly_qcr == 0 && t.topup_qcr == 0 && t.ref_id.is_empty() {
                    return Ok(());
                }
                if t.ref_id.is_empty() {
                    return Err(CreditError::UnknownDebit(String::new()));
                }
                (
                    t.ref_id.clone(),
                    t.monthly_qcr,
                    t.topup_qcr,
                    None::<Vec<Uuid>>,
                    None::<Option<String>>,
                )
            }
            RefundRequest::FromReceipt(r) => {
                if r.org_id != org_id {
                    return Err(CreditError::CrossOrgRefund);
                }
                if r.monthly_qcr < 0 || r.topup_qcr < 0 {
                    return Err(CreditError::InvalidAmount);
                }
                if r.cost_qcr < 0 {
                    return Err(CreditError::InvalidAmount);
                }
                // Zero receipt: no-op only if it is a genuine zero receipt
                // (all amounts zero, no ledger IDs, no ref_id, no engine_tier).
                if r.cost_qcr == 0
                    && r.monthly_qcr == 0
                    && r.topup_qcr == 0
                    && r.ledger_ids.is_empty()
                    && r.ref_id.is_none()
                    && r.engine_tier.is_none()
                {
                    return Ok(());
                }
                let rid = r.ref_id.clone().unwrap_or_default();
                if rid.is_empty() {
                    return Err(CreditError::UnknownDebit(String::new()));
                }
                let mut sorted_ids = r.ledger_ids.clone();
                sorted_ids.sort();
                // cost_qcr must equal the checked sum of the split before any mutation.
                let expected_sum = r
                    .monthly_qcr
                    .checked_add(r.topup_qcr)
                    .ok_or(CreditError::Overflow)?;
                if r.cost_qcr != expected_sum {
                    return Err(CreditError::InvalidAmount);
                }
                (
                    rid,
                    r.monthly_qcr,
                    r.topup_qcr,
                    Some(sorted_ids),
                    Some(r.engine_tier.clone()),
                )
            }
        };

        let mut tx = begin_in_org(self.pool.into(), org_id).await?;

        // Lock the balance row to serialize concurrent refunds.
        let bal_row = sqlx::query(
            "SELECT monthly_remaining_qcr, topup_remaining_qcr \
             FROM org_credit_balances WHERE org_id = $1 FOR UPDATE",
        )
        .bind(org_id)
        .fetch_optional(&mut *tx)
        .await?;

        if bal_row.is_none() {
            tx.rollback().await?;
            return Err(CreditError::UnknownDebit(ref_id));
        }

        // Lazy expiry: zero out any expired allocations (and reduce balance) before
        // computing the refund. This ensures the balance reflects reality for the
        // new_topup computation below.
        expire_due_topups_locked(org_id, &mut tx).await?;

        // Re-read balance after expiry.
        let bal_row_after = sqlx::query(
            "SELECT monthly_remaining_qcr, topup_remaining_qcr \
             FROM org_credit_balances WHERE org_id = $1",
        )
        .bind(org_id)
        .fetch_one(&mut *tx)
        .await?;

        let curr_monthly: i32 = bal_row_after.try_get(0)?;
        let curr_topup: i32 = bal_row_after.try_get(1)?;

        // Guard against double-refund (FOR UPDATE above serializes concurrent attempts).
        let refund_count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM credit_ledger \
             WHERE org_id = $1 AND ref_id = $2 AND reason = 'provider_error_refund'",
        )
        .bind(org_id)
        .bind(&ref_id)
        .fetch_one(&mut *tx)
        .await?;

        if refund_count > 0 {
            tx.rollback().await?;
            return Err(CreditError::RefundConflict(ref_id));
        }

        // Fetch original debit rows (id + bucket + delta + engine_tier + topup_allocation_id).
        let debit_rows = sqlx::query(
            "SELECT id, bucket, delta_qcr, engine_tier, topup_allocation_id FROM credit_ledger \
             WHERE org_id = $1 AND ref_id = $2 AND reason = 'debit' \
             ORDER BY bucket",
        )
        .bind(org_id)
        .bind(&ref_id)
        .fetch_all(&mut *tx)
        .await?;

        if debit_rows.is_empty() {
            tx.rollback().await?;
            return Err(CreditError::UnknownDebit(ref_id));
        }

        // For FromReceipt: verify ledger IDs match the receipt (tamper detection).
        if let Some(ref exp_ids) = expected_ids {
            let mut db_ids: Vec<Uuid> = debit_rows
                .iter()
                .map(|r| r.try_get::<Uuid, _>(0))
                .collect::<Result<_, _>>()?;
            db_ids.sort();
            if &db_ids != exp_ids {
                tx.rollback().await?;
                return Err(CreditError::MismatchedSplit);
            }
        }

        // Reconstruct split from debit rows and collect engine_tier from DB.
        let mut orig_monthly: i32 = 0;
        let mut orig_topup: i32 = 0;
        let mut db_engine_tier: Option<String> = None;

        for row in &debit_rows {
            let bucket: String = row.try_get(1)?;
            let delta: i32 = row.try_get(2)?;
            let tier: Option<String> = row.try_get(3)?;

            // For FromReceipt: verify engine_tier matches receipt on every row.
            if let Some(ref exp_tier) = expected_tier {
                if tier.as_deref() != exp_tier.as_deref() {
                    tx.rollback().await?;
                    return Err(CreditError::MismatchedSplit);
                }
            }

            if db_engine_tier.is_none() {
                db_engine_tier = tier;
            }

            match bucket.as_str() {
                "monthly" => {
                    orig_monthly = orig_monthly
                        .checked_sub(delta)
                        .ok_or(CreditError::Overflow)?
                }
                "topup" => {
                    orig_topup = orig_topup.checked_sub(delta).ok_or(CreditError::Overflow)?
                }
                _ => {}
            }
        }

        // Verify the requested split matches the original debit.
        if monthly_qcr != orig_monthly || topup_qcr != orig_topup {
            tx.rollback().await?;
            return Err(CreditError::MismatchedSplit);
        }

        // For topup debit rows: handle allocation-aware refunds.
        // `spendable_topup` accumulates only credits that can be restored to the balance
        // (i.e., the allocation is not expired).
        let mut spendable_topup: i32 = 0;

        for row in &debit_rows {
            let bucket: String = row.try_get(1)?;
            if bucket != "topup" {
                continue;
            }
            let delta: i32 = row.try_get(2)?;
            let tier: Option<String> = row.try_get(3)?;
            let alloc_id_opt: Option<Uuid> = row.try_get(4)?;
            let amount = delta.checked_neg().ok_or(CreditError::Overflow)?; // positive amount

            match alloc_id_opt {
                Some(alloc_id) => {
                    // Fetch the allocation and lock it.
                    let alloc_row = sqlx::query(
                        "SELECT id, remaining_qcr, expires_at FROM topup_allocations \
                         WHERE id = $1 FOR UPDATE",
                    )
                    .bind(alloc_id)
                    .fetch_optional(&mut *tx)
                    .await?;

                    if let Some(alloc) = alloc_row {
                        let expires_at: DateTime<Utc> = alloc.try_get(2)?;
                        if expires_at > Utc::now() {
                            // Allocation still live: restore remaining_qcr.
                            sqlx::query(
                                "UPDATE topup_allocations \
                                 SET remaining_qcr = remaining_qcr + $1 WHERE id = $2",
                            )
                            .bind(amount)
                            .bind(alloc_id)
                            .execute(&mut *tx)
                            .await?;

                            spendable_topup = spendable_topup
                                .checked_add(amount)
                                .ok_or(CreditError::Overflow)?;

                            // Emit refund ledger row.
                            sqlx::query(
                                "INSERT INTO credit_ledger \
                                 (org_id, delta_qcr, bucket, reason, ref_id, engine_tier, topup_allocation_id) \
                                 VALUES ($1, $2, 'topup', 'provider_error_refund', $3, $4, $5)",
                            )
                            .bind(org_id)
                            .bind(amount)
                            .bind(&ref_id)
                            .bind(tier.as_deref())
                            .bind(alloc_id)
                            .execute(&mut *tx)
                            .await?;
                        } else {
                            // Allocation expired: emit topup_expiry compensating entry.
                            sqlx::query(
                                "INSERT INTO credit_ledger \
                                 (org_id, delta_qcr, bucket, reason, topup_allocation_id) \
                                 VALUES ($1, $2, 'topup', 'topup_expiry', $3)",
                            )
                            .bind(org_id)
                            .bind(-amount)
                            .bind(alloc_id)
                            .execute(&mut *tx)
                            .await?;
                            // spendable_topup NOT incremented — expired credits are lost.
                        }
                    } else {
                        // Allocation row not found (unexpected): treat as legacy.
                        spendable_topup = spendable_topup
                            .checked_add(amount)
                            .ok_or(CreditError::Overflow)?;
                        sqlx::query(
                            "INSERT INTO credit_ledger \
                             (org_id, delta_qcr, bucket, reason, ref_id, engine_tier) \
                             VALUES ($1, $2, 'topup', 'provider_error_refund', $3, $4)",
                        )
                        .bind(org_id)
                        .bind(amount)
                        .bind(&ref_id)
                        .bind(tier.as_deref())
                        .execute(&mut *tx)
                        .await?;
                    }
                }
                None => {
                    // Legacy topup debit (no allocation tracking): always spendable.
                    spendable_topup = spendable_topup
                        .checked_add(amount)
                        .ok_or(CreditError::Overflow)?;
                    sqlx::query(
                        "INSERT INTO credit_ledger \
                         (org_id, delta_qcr, bucket, reason, ref_id, engine_tier) \
                         VALUES ($1, $2, 'topup', 'provider_error_refund', $3, $4)",
                    )
                    .bind(org_id)
                    .bind(amount)
                    .bind(&ref_id)
                    .bind(tier.as_deref())
                    .execute(&mut *tx)
                    .await?;
                }
            }
        }

        // Checked add: a refund that would overflow returns Overflow.
        let new_monthly = curr_monthly
            .checked_add(monthly_qcr)
            .ok_or(CreditError::Overflow)?;
        let new_topup = curr_topup
            .checked_add(spendable_topup)
            .ok_or(CreditError::Overflow)?;

        sqlx::query(
            "UPDATE org_credit_balances \
             SET monthly_remaining_qcr = $1, \
                 topup_remaining_qcr   = $2, \
                 updated_at = now() \
             WHERE org_id = $3",
        )
        .bind(new_monthly)
        .bind(new_topup)
        .bind(org_id)
        .execute(&mut *tx)
        .await?;

        // Append monthly refund ledger row.
        if monthly_qcr > 0 {
            sqlx::query(
                "INSERT INTO credit_ledger \
                 (org_id, delta_qcr, bucket, reason, ref_id, engine_tier) \
                 VALUES ($1, $2, 'monthly', 'provider_error_refund', $3, $4)",
            )
            .bind(org_id)
            .bind(monthly_qcr)
            .bind(&ref_id)
            .bind(db_engine_tier.as_deref())
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // adjust_credits_atomic (Story 65.3)
    // -----------------------------------------------------------------------

    /// Apply one manual adjustment to one bucket, with exactly one
    /// `manual_adjustment` ledger row and one audit event, all in one
    /// transaction. A refused or repeated request writes nothing.
    ///
    /// - The unique index `credit_ledger_manual_adjustment_key_idx` admits one
    ///   row per organization and key. The same key with the same delta, bucket
    ///   and reason returns the first result; with another delta, bucket or
    ///   reason it is `IdempotencyKeyConflict`. What is invalid whatever the
    ///   balance is (a blank field, a zero delta, a positive top-up delta, an
    ///   unknown organization) is refused before the key is looked up.
    /// - A result below zero in the chosen bucket is `InsufficientCredits`; the
    ///   other bucket is never used.
    /// - As for a debit, due top-up expiries, a due monthly renewal and the due
    ///   end of a cancelled subscription apply before the adjustment.
    /// - A negative top-up delta consumes allocations in the order of
    ///   `debit_credits_atomic`. The ledger row names the allocation when it is
    ///   the only source; the audit event lists every allocation used.
    /// - A positive top-up delta is `TopupCreditUnsupported`: an allocation
    ///   needs a pack SKU and an expiry, and an adjustment has neither.
    /// - `i32::MIN` has no positive counterpart and is never applied. For the
    ///   top-up bucket it is `Overflow`, before the key is looked up. For the
    ///   monthly bucket it is treated like any other delta that is too large,
    ///   except that `required_qcr` is one too few. The operator route refuses
    ///   this delta before it calls this function.
    /// - A missing balance row is created for a positive delta and counts as
    ///   zero for a negative one. The new row is not due for a renewal: its
    ///   first one is a full [`MONTHLY_RENEWAL_STEP`] away.
    pub async fn adjust_credits_atomic(
        &self,
        request: AdjustmentRequest<'_>,
    ) -> Result<AdjustmentOutcome, CreditError> {
        let AdjustmentRequest {
            org_id,
            delta_qcr,
            bucket,
            ..
        } = request;
        let reason = request.reason.trim();
        let key = request.idempotency_key.trim();
        let actor = request.actor.trim();
        if reason.is_empty() || key.is_empty() || actor.is_empty() {
            return Err(CreditError::BlankAdjustmentField);
        }
        if delta_qcr == 0 {
            return Err(CreditError::InvalidAmount);
        }
        if bucket == CreditBucket::Topup && delta_qcr > 0 {
            return Err(CreditError::TopupCreditUnsupported);
        }

        // Dropping the transaction on any early return rolls it back.
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;

        let org_exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM organizations WHERE id = $1)")
                .bind(org_id)
                .fetch_one(&mut *tx)
                .await?;
        if !org_exists {
            return Err(CreditError::UnknownOrganization);
        }
        if delta_qcr > 0 {
            sqlx::query(
                "INSERT INTO org_credit_balances \
                 (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at, updated_at) \
                 VALUES ($1, 0, 0, $2, now()) \
                 ON CONFLICT (org_id) DO NOTHING",
            )
            .bind(org_id)
            .bind(Utc::now() + MONTHLY_RENEWAL_STEP)
            .execute(&mut *tx)
            .await?;
        }

        // Lock order: balance row, then allocation rows.
        sqlx::query("SELECT 1 FROM org_credit_balances WHERE org_id = $1 FOR UPDATE")
            .bind(org_id)
            .execute(&mut *tx)
            .await?;
        expire_due_topups_locked(org_id, &mut tx).await?;
        crate::repositories::billing::BillingRepo::new(self.pool)
            .lazy_apply_monthly_renewal_in_tx(&mut tx, org_id)
            .await?;
        let (monthly, topup): (i32, i32) = sqlx::query_as(
            "SELECT monthly_remaining_qcr, topup_remaining_qcr \
             FROM org_credit_balances WHERE org_id = $1",
        )
        .bind(org_id)
        .fetch_optional(&mut *tx)
        .await?
        .unwrap_or((0, 0));

        // Plan which allocations a negative top-up delta takes from.
        let mut takes: Vec<(Uuid, i32)> = Vec::new();
        let mut unallocated_qcr = 0;
        if bucket == CreditBucket::Topup {
            unallocated_qcr = delta_qcr.checked_neg().ok_or(CreditError::Overflow)?;
            let allocations: Vec<(Uuid, i32)> = sqlx::query_as(
                "SELECT id, remaining_qcr FROM topup_allocations \
                 WHERE org_id = $1 AND expires_at > now() AND remaining_qcr > 0 \
                 ORDER BY expires_at ASC, created_at ASC, id ASC \
                 FOR UPDATE",
            )
            .bind(org_id)
            .fetch_all(&mut *tx)
            .await?;
            for (allocation_id, remaining) in allocations {
                if unallocated_qcr == 0 {
                    break;
                }
                let take = remaining.min(unallocated_qcr);
                takes.push((allocation_id, take));
                unallocated_qcr -= take;
            }
        }
        let sole_allocation = match takes.as_slice() {
            [(allocation_id, _)] if unallocated_qcr == 0 => Some(*allocation_id),
            _ => None,
        };

        // The unique index decides whether this key is new. It comes before the
        // balance check, so repeating an applied debit returns its first result.
        let inserted: Option<(Uuid, DateTime<Utc>)> = sqlx::query_as(
            "INSERT INTO credit_ledger \
             (org_id, delta_qcr, bucket, reason, ref_id, topup_allocation_id) \
             VALUES ($1, $2, $3, 'manual_adjustment', $4, $5) \
             ON CONFLICT (org_id, ref_id) WHERE reason = 'manual_adjustment' DO NOTHING \
             RETURNING id, created_at",
        )
        .bind(org_id)
        .bind(delta_qcr)
        .bind(bucket.as_str())
        .bind(key)
        .bind(sole_allocation)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((ledger_id, created_at)) = inserted else {
            let first = find_adjustment(&mut tx, org_id, key).await?;
            return if first.delta_qcr == delta_qcr
                && first.bucket == bucket
                && first.reason == reason
            {
                Ok(AdjustmentOutcome::Replayed(first))
            } else {
                Err(CreditError::IdempotencyKeyConflict)
            };
        };

        let current = match bucket {
            CreditBucket::Monthly => monthly,
            CreditBucket::Topup => topup,
        };
        let adjusted = current
            .checked_add(delta_qcr)
            .ok_or(CreditError::Overflow)?;
        if adjusted < 0 {
            return Err(CreditError::InsufficientCredits {
                required_qcr: delta_qcr.saturating_neg(),
                available_qcr: current,
            });
        }
        let (monthly_after, topup_after) = match bucket {
            CreditBucket::Monthly => (adjusted, topup),
            CreditBucket::Topup => (monthly, adjusted),
        };
        sqlx::query(
            "UPDATE org_credit_balances \
             SET monthly_remaining_qcr = $1, topup_remaining_qcr = $2, updated_at = now() \
             WHERE org_id = $3",
        )
        .bind(monthly_after)
        .bind(topup_after)
        .bind(org_id)
        .execute(&mut *tx)
        .await?;
        for (allocation_id, take) in &takes {
            sqlx::query(
                "UPDATE topup_allocations SET remaining_qcr = remaining_qcr - $1 WHERE id = $2",
            )
            .bind(take)
            .bind(allocation_id)
            .execute(&mut *tx)
            .await?;
        }

        crate::repositories::org_audit::append_in_tx(
            &mut tx,
            org_id,
            actor,
            ADJUSTMENT_AUDIT_ACTION,
            Some(&ledger_id.to_string()),
            &serde_json::json!({
                "delta_qcr": delta_qcr,
                "bucket": bucket.as_str(),
                "reason": reason,
                "idempotency_key": key,
                "monthly_remaining_qcr": monthly_after,
                "topup_remaining_qcr": topup_after,
                "topup_allocations": takes
                    .iter()
                    .map(|(id, take)| serde_json::json!({
                        "allocation_id": id,
                        "delta_qcr": -take,
                    }))
                    .collect::<Vec<_>>(),
            }),
        )
        .await?;
        tx.commit().await?;

        Ok(AdjustmentOutcome::Applied(Adjustment {
            ledger_id,
            org_id,
            delta_qcr,
            bucket,
            reason: reason.to_string(),
            idempotency_key: key.to_string(),
            actor: actor.to_string(),
            monthly_remaining_qcr: monthly_after,
            topup_remaining_qcr: topup_after,
            created_at,
        }))
    }

    // -----------------------------------------------------------------------
    // get_balance
    // -----------------------------------------------------------------------

    /// Return the current balance, or `None` if no balance row exists.
    pub async fn get_balance(&self, org_id: Uuid) -> Result<Option<CreditBalance>, CreditError> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;

        // Lock the balance row first (consistent lock order: balance before allocations).
        let balance_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM org_credit_balances WHERE org_id = $1 FOR UPDATE)",
        )
        .bind(org_id)
        .fetch_one(&mut *tx)
        .await?;

        if balance_exists {
            // Lazy expiry: zero out expired allocations and reduce balance.
            expire_due_topups_locked(org_id, &mut tx).await?;
        }

        let row = sqlx::query(
            "SELECT monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at, updated_at \
             FROM org_credit_balances WHERE org_id = $1",
        )
        .bind(org_id)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;

        Ok(row
            .map(|r| {
                Ok::<_, sqlx::Error>(CreditBalance {
                    monthly_remaining_qcr: r.try_get(0)?,
                    topup_remaining_qcr: r.try_get(1)?,
                    monthly_reset_at: r.try_get(2)?,
                    updated_at: r.try_get(3)?,
                })
            })
            .transpose()?)
    }

    // -----------------------------------------------------------------------
    // record_stripe_event_once
    // -----------------------------------------------------------------------

    /// Insert a Stripe event idempotency record.
    ///
    /// Returns `true` if the event was newly inserted, `false` on a duplicate.
    /// The original row is unchanged on conflict. Runs in its own transaction.
    pub async fn record_stripe_event_once(
        &self,
        event_id: &str,
        event_type: &str,
    ) -> Result<bool, CreditError> {
        let mut tx = self.pool.begin().await?;
        let result = sqlx::query(
            "INSERT INTO stripe_events (event_id, event_type) \
             VALUES ($1, $2) ON CONFLICT (event_id) DO NOTHING",
        )
        .bind(event_id)
        .bind(event_type)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(result.rows_affected() == 1)
    }

    /// Transaction-level variant for atomic event-record + grant commits.
    pub async fn record_stripe_event_once_in_tx(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        event_id: &str,
        event_type: &str,
    ) -> Result<bool, CreditError> {
        let result = sqlx::query(
            "INSERT INTO stripe_events (event_id, event_type) \
             VALUES ($1, $2) ON CONFLICT (event_id) DO NOTHING",
        )
        .bind(event_id)
        .bind(event_type)
        .execute(&mut **tx)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    // -----------------------------------------------------------------------
    // pending_refunds (Story 60.3 — crash-recovery durable refund log)
    // -----------------------------------------------------------------------

    /// Record a pending refund BEFORE the provider network call.
    /// On unique-conflict (idempotent re-call) the existing row is left unchanged
    /// and the method succeeds.
    pub async fn upsert_pending_refund(
        &self,
        org_id: Uuid,
        ref_id: &str,
        monthly_qcr: i32,
        topup_qcr: i32,
    ) -> Result<(), CreditError> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        sqlx::query(
            "INSERT INTO pending_refunds (org_id, ref_id, monthly_qcr, topup_qcr) \
             VALUES ($1,$2,$3,$4) ON CONFLICT (org_id, ref_id) DO NOTHING",
        )
        .bind(org_id)
        .bind(ref_id)
        .bind(monthly_qcr)
        .bind(topup_qcr)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Remove a pending refund after a successful provider call or after the
    /// refund has been issued. No-op if the row is already gone.
    pub async fn consume_pending_refund(
        &self,
        org_id: Uuid,
        ref_id: &str,
    ) -> Result<(), CreditError> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        sqlx::query("DELETE FROM pending_refunds WHERE org_id=$1 AND ref_id=$2")
            .bind(org_id)
            .bind(ref_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Return all pending refunds for an org that are older than `min_age_secs`
    /// seconds (used at worker startup for crash recovery). The age filter
    /// prevents refunding in-flight runs whose pending-refund entry was just
    /// written.
    pub async fn list_pending_refunds(
        &self,
        org_id: Uuid,
        min_age_secs: i64,
    ) -> Result<Vec<PendingRefundRow>, CreditError> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        let rows = sqlx::query(
            "SELECT ref_id, monthly_qcr, topup_qcr \
             FROM pending_refunds WHERE org_id=$1 \
             AND created_at < now() - make_interval(secs => $2::float8) \
             ORDER BY created_at",
        )
        .bind(org_id)
        .bind(min_age_secs as f64)
        .fetch_all(&mut *tx)
        .await?;
        tx.rollback().await.ok();
        rows.iter()
            .map(|r| {
                Ok(PendingRefundRow {
                    org_id,
                    ref_id: r.try_get("ref_id")?,
                    monthly_qcr: r.try_get("monthly_qcr")?,
                    topup_qcr: r.try_get("topup_qcr")?,
                })
            })
            .collect()
    }

    // -----------------------------------------------------------------------
    // credit_threshold_signals (Story 60.3 — deduplicated 80%/100% warnings)
    // -----------------------------------------------------------------------

    /// Record a threshold-breach signal for the given `credit_period` and
    /// `threshold_pct` (80 or 100).  Returns `true` if the signal is new (the
    /// caller should send the notification), `false` if already sent.
    pub async fn signal_threshold_once(
        &self,
        org_id: Uuid,
        credit_period: &str,
        threshold_pct: i32,
    ) -> Result<bool, CreditError> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        let result = sqlx::query(
            "INSERT INTO credit_threshold_signals (org_id, credit_period, threshold_pct) \
             VALUES ($1,$2,$3) ON CONFLICT (org_id, credit_period, threshold_pct) DO NOTHING",
        )
        .bind(org_id)
        .bind(credit_period)
        .bind(threshold_pct)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(result.rows_affected() == 1)
    }

    /// Clear a threshold signal (call this when credits are refilled so the
    /// next depletion can trigger a fresh notification).
    pub async fn clear_threshold_signal(
        &self,
        org_id: Uuid,
        credit_period: &str,
        threshold_pct: i32,
    ) -> Result<(), CreditError> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        sqlx::query(
            "DELETE FROM credit_threshold_signals \
             WHERE org_id=$1 AND credit_period=$2 AND threshold_pct=$3",
        )
        .bind(org_id)
        .bind(credit_period)
        .bind(threshold_pct)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Private implementation helpers
// ---------------------------------------------------------------------------

/// The manual adjustment first applied under `key`. Its reason, actor and
/// resulting balances come from the audit event committed with the ledger row;
/// both rows carry the same transaction timestamp.
async fn find_adjustment(
    tx: &mut Transaction<'_, Postgres>,
    org_id: Uuid,
    key: &str,
) -> Result<Adjustment, sqlx::Error> {
    let row = sqlx::query(
        "SELECT l.id, l.delta_qcr, l.bucket, l.created_at, a.actor_login, \
                a.metadata->>'reason', \
                (a.metadata->>'monthly_remaining_qcr')::int, \
                (a.metadata->>'topup_remaining_qcr')::int \
         FROM credit_ledger l \
         JOIN org_audit_events a \
           ON a.org_id = l.org_id AND a.ts = l.created_at \
          AND a.action = $3 AND a.target = l.id::text \
         WHERE l.org_id = $1 AND l.ref_id = $2 AND l.reason = 'manual_adjustment'",
    )
    .bind(org_id)
    .bind(key)
    .bind(ADJUSTMENT_AUDIT_ACTION)
    .fetch_one(&mut **tx)
    .await?;
    let bucket: String = row.try_get(2)?;
    Ok(Adjustment {
        ledger_id: row.try_get(0)?,
        org_id,
        delta_qcr: row.try_get(1)?,
        bucket: CreditBucket::parse(&bucket)
            .ok_or_else(|| sqlx::Error::Protocol("unknown credit bucket".to_string()))?,
        reason: row.try_get(5)?,
        idempotency_key: key.to_string(),
        actor: row.try_get(4)?,
        monthly_remaining_qcr: row.try_get(6)?,
        topup_remaining_qcr: row.try_get(7)?,
        created_at: row.try_get(3)?,
    })
}

pub(crate) async fn grant_monthly_credits_core(
    tx: &mut Transaction<'_, Postgres>,
    org_id: Uuid,
    amount_qcr: i32,
    monthly_reset_at: DateTime<Utc>,
    ref_id: Option<&str>,
) -> Result<(), CreditError> {
    // Ensure a balance row exists, serializing concurrent first grants.
    sqlx::query(
        "INSERT INTO org_credit_balances \
         (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at, updated_at) \
         VALUES ($1, 0, 0, now(), now()) \
         ON CONFLICT (org_id) DO NOTHING",
    )
    .bind(org_id)
    .execute(&mut **tx)
    .await?;

    // Lock the row and read the previous monthly balance.
    let row = sqlx::query(
        "SELECT monthly_remaining_qcr FROM org_credit_balances \
         WHERE org_id = $1 FOR UPDATE",
    )
    .bind(org_id)
    .fetch_one(&mut **tx)
    .await?;
    let prev_monthly: i32 = row.try_get(0)?;

    let delta = amount_qcr
        .checked_sub(prev_monthly)
        .ok_or(CreditError::Overflow)?;

    // Reset the monthly balance.
    sqlx::query(
        "UPDATE org_credit_balances \
         SET monthly_remaining_qcr = $1, monthly_reset_at = $2, updated_at = now() \
         WHERE org_id = $3",
    )
    .bind(amount_qcr)
    .bind(monthly_reset_at)
    .bind(org_id)
    .execute(&mut **tx)
    .await?;

    // Append the grant ledger row (delta may be zero — that is intentional).
    sqlx::query(
        "INSERT INTO credit_ledger (org_id, delta_qcr, bucket, reason, ref_id) \
         VALUES ($1, $2, 'monthly', 'monthly_grant', $3)",
    )
    .bind(org_id)
    .bind(delta)
    .bind(ref_id)
    .execute(&mut **tx)
    .await?;

    Ok(())
}

async fn grant_topup_credits_core(
    tx: &mut Transaction<'_, Postgres>,
    org_id: Uuid,
    pack: TopupPack,
    ref_id: Option<&str>,
) -> Result<(), CreditError> {
    let credits = pack.credits_qcr();
    let sku = pack.as_str();

    // Insert allocation row; get id + expires_at.
    let alloc_row = sqlx::query(
        "INSERT INTO topup_allocations \
         (org_id, sku, credits_qcr, remaining_qcr, expires_at, stripe_session_id) \
         VALUES ($1, $2, $3, $3, now() + INTERVAL '90 days', $4) \
         RETURNING id, expires_at",
    )
    .bind(org_id)
    .bind(sku)
    .bind(credits)
    .bind(ref_id)
    .fetch_one(&mut **tx)
    .await?;

    let allocation_id: Uuid = alloc_row.try_get(0)?;
    let expires_at: DateTime<Utc> = alloc_row.try_get(1)?;

    // Ensure a balance row exists (preserving any existing monthly balance).
    sqlx::query(
        "INSERT INTO org_credit_balances \
         (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at, updated_at) \
         VALUES ($1, 0, 0, now(), now()) \
         ON CONFLICT (org_id) DO NOTHING",
    )
    .bind(org_id)
    .execute(&mut **tx)
    .await?;

    // Lock and read the current topup balance; use checked arithmetic so an
    // overfull balance returns Overflow rather than a Postgres error.
    let lock_row = sqlx::query(
        "SELECT topup_remaining_qcr FROM org_credit_balances \
         WHERE org_id = $1 FOR UPDATE",
    )
    .bind(org_id)
    .fetch_one(&mut **tx)
    .await?;
    let curr_topup: i32 = lock_row.try_get(0)?;
    let new_topup = curr_topup
        .checked_add(credits)
        .ok_or(CreditError::Overflow)?;

    sqlx::query(
        "UPDATE org_credit_balances \
         SET topup_remaining_qcr = $1, updated_at = now() \
         WHERE org_id = $2",
    )
    .bind(new_topup)
    .bind(org_id)
    .execute(&mut **tx)
    .await?;

    // Append ledger row with topup_allocation_id.
    sqlx::query(
        "INSERT INTO credit_ledger \
         (org_id, delta_qcr, bucket, reason, ref_id, expires_at, topup_allocation_id) \
         VALUES ($1, $2, 'topup', 'topup_purchase', $3, $4, $5)",
    )
    .bind(org_id)
    .bind(credits)
    .bind(ref_id)
    .bind(expires_at)
    .bind(allocation_id)
    .execute(&mut **tx)
    .await?;

    Ok(())
}

/// Expire due top-up allocations. The caller MUST have already locked the
/// `org_credit_balances` row (FOR UPDATE) to enforce the consistent lock order:
///   balance row → allocation rows.
async fn expire_due_topups_locked(
    org_id: Uuid,
    tx: &mut Transaction<'_, Postgres>,
) -> Result<(), sqlx::Error> {
    let expired_rows = sqlx::query(
        "SELECT id, remaining_qcr FROM topup_allocations \
         WHERE org_id = $1 AND expires_at <= now() AND remaining_qcr > 0 \
         FOR UPDATE",
    )
    .bind(org_id)
    .fetch_all(&mut **tx)
    .await?;

    for row in &expired_rows {
        let alloc_id: Uuid = row.try_get(0)?;
        let remaining: i32 = row.try_get(1)?;

        sqlx::query("UPDATE topup_allocations SET remaining_qcr = 0 WHERE id = $1")
            .bind(alloc_id)
            .execute(&mut **tx)
            .await?;

        sqlx::query(
            "INSERT INTO credit_ledger \
             (org_id, delta_qcr, bucket, reason, topup_allocation_id) \
             VALUES ($1, $2, 'topup', 'topup_expiry', $3)",
        )
        .bind(org_id)
        .bind(-remaining)
        .bind(alloc_id)
        .execute(&mut **tx)
        .await?;

        sqlx::query(
            "UPDATE org_credit_balances \
             SET topup_remaining_qcr = GREATEST(0, topup_remaining_qcr - $1), \
                 updated_at = now() \
             WHERE org_id = $2",
        )
        .bind(remaining)
        .bind(org_id)
        .execute(&mut **tx)
        .await?;
    }

    Ok(())
}
