//! Story 60.2 — Billing storage repository.
//!
//! Provides atomic operations for:
//!   - Stripe customer-to-org binding (`stripe_customer_orgs`)
//!   - Per-org payment idempotency (`stripe_payment_dedup`)
//!   - Free-trial credit grant (`org_trial_grants`)
//!   - Top-up allocation lifecycle (`topup_allocations`)
//!   - Extended entitlement reads (`org_entitlements` with Story 60.1 columns)
//!   - Subscription upsert, auto-topup SKU, and dunning state transitions
//!
//! All queries use runtime `sqlx::query` — no compile-time macros — so this
//! file compiles cleanly with `SQLX_OFFLINE=true`.
//!
//! Tables that carry RLS on `org_id` require the caller to have set
//! `app.org` in the transaction.  Methods that accept a `Transaction` assume
//! the GUC is already set by the caller, or set it themselves as documented.

use chrono::{DateTime, Utc};
use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;

use crate::repositories::org_scope::begin_in_org;

/// The step by which the lazy renewal of an annual subscription advances
/// `org_credit_balances.monthly_reset_at`.
pub(crate) const MONTHLY_RENEWAL_STEP: chrono::Duration = chrono::Duration::days(30);

// ---------------------------------------------------------------------------
// Public domain types
// ---------------------------------------------------------------------------

/// Full entitlement row including Story 60.1 columns.
#[derive(Debug, Clone)]
pub struct EntitlementExtendedRow {
    pub org_id: Uuid,
    pub plan: String,
    pub seat_count: i32,
    pub stripe_customer_id: Option<String>,
    pub stripe_subscription_id: Option<String>,
    pub current_period_end: Option<DateTime<Utc>>,
    pub trial_end: Option<DateTime<Utc>>,
    pub auto_topup_sku: Option<String>,
    /// Dunning lifecycle state (from `org_entitlements.dunning_state`).
    pub dunning_state: String,
    pub grace_started_at: Option<DateTime<Utc>>,
    pub synced_at: DateTime<Utc>,
    pub stripe_subscription_last_event_at: Option<DateTime<Utc>>,
    pub cancel_at_period_end: bool,
    pub monthly_allowance_qcr: Option<i32>,
    /// High-water-mark anti-farming: credits granted so far in the current billing period (D5).
    pub period_granted_allowance_qcr: i32,
    /// `"month"` or `"year"` — distinguishes annual from monthly subscriptions (D10).
    pub billing_interval: Option<String>,
    /// Stripe event ID for same-second tie-breaking on stale event checks (D5).
    pub stripe_subscription_last_event_id: Option<String>,
}

// ---------------------------------------------------------------------------
// BillingRepo
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct BillingRepo<'a> {
    pool: &'a sqlx::PgPool,
}

impl<'a> BillingRepo<'a> {
    pub fn new(pool: &'a sqlx::PgPool) -> Self {
        Self { pool }
    }

    // -----------------------------------------------------------------------
    // Customer binding
    // -----------------------------------------------------------------------

    /// Persist the Stripe customer-to-org binding in `org_entitlements`.
    ///
    /// Updates `stripe_customer_id` on the existing entitlements row for the
    /// org if the column is currently NULL.  If no row exists yet (org has no
    /// entitlement record) the call is a no-op; the binding will be created
    /// when `upsert_subscription` runs.
    ///
    /// Runs in an in-org transaction so RLS is satisfied.
    pub async fn insert_customer_binding(
        &self,
        customer_id: &str,
        organization_id: Uuid,
    ) -> Result<(), sqlx::Error> {
        let mut tx = begin_in_org(self.pool.into(), organization_id).await?;
        sqlx::query(
            "UPDATE org_entitlements \
             SET stripe_customer_id = $1, synced_at = now() \
             WHERE org_id = $2 AND stripe_customer_id IS NULL",
        )
        .bind(customer_id)
        .bind(organization_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await
    }

    /// Look up the organisation UUID for a Stripe customer ID.
    ///
    /// Calls the SECURITY DEFINER function `resolve_org_by_stripe_customer`
    /// which reads `org_entitlements` with elevated privileges (before the
    /// `app.org` GUC is established).
    ///
    /// Returns `None` if no binding exists.
    pub async fn lookup_org_for_customer(
        &self,
        customer_id: &str,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        // The PG function always returns exactly one row (possibly with NULL
        // when no binding exists), so fetch_one + Option<Uuid> is correct.
        sqlx::query_scalar::<_, Option<Uuid>>("SELECT resolve_org_by_stripe_customer($1)")
            .bind(customer_id)
            .fetch_one(self.pool)
            .await
    }

    // -----------------------------------------------------------------------
    // Payment idempotency
    // -----------------------------------------------------------------------

    /// Record a payment event for idempotency.
    ///
    /// Returns `true` if the key was newly inserted (the caller should proceed
    /// with the payment logic), or `false` if it already exists (duplicate —
    /// the caller should skip).
    ///
    /// The caller **must** have already set `app.org` in the transaction (the
    /// table is RLS-protected by org_id).
    pub async fn record_payment_dedup(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        org_id: Uuid,
        payment_key: &str,
        purchase_type: &str,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "INSERT INTO stripe_payment_dedup (org_id, payment_key, purchase_type, processed_at) \
             VALUES ($1, $2, $3, now()) \
             ON CONFLICT (payment_key) DO NOTHING",
        )
        .bind(org_id)
        .bind(payment_key)
        .bind(purchase_type)
        .execute(&mut **tx)
        .await?;

        Ok(result.rows_affected() == 1)
    }

    // -----------------------------------------------------------------------
    // Trial grant
    // -----------------------------------------------------------------------

    /// Attempt to grant the free-trial credits to an organisation.
    ///
    /// Returns `true` if the trial was newly granted, `false` if it was
    /// already granted (the row already exists in `org_trial_grants`).
    ///
    /// When newly granted, also:
    ///   - Inserts a `credit_ledger` row (bucket=`monthly`, reason=`trial_grant`).
    ///   - Upserts `org_credit_balances` to add trial credits to the monthly bucket.
    ///
    /// The caller **must** have set `app.org` GUC in the transaction before
    /// calling this method.
    pub async fn grant_trial_credits_in_tx(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        org_id: Uuid,
        amount_qcr: i32,
    ) -> Result<bool, sqlx::Error> {
        // Attempt to record the trial grant (idempotency guard).
        let result = sqlx::query(
            "INSERT INTO org_trial_grants (org_id, credits_qcr, granted_at) \
             VALUES ($1, $2, now()) \
             ON CONFLICT (org_id) DO NOTHING",
        )
        .bind(org_id)
        .bind(amount_qcr)
        .execute(&mut **tx)
        .await?;

        if result.rows_affected() == 0 {
            // Trial already granted.
            return Ok(false);
        }

        // Ensure a credit balance row exists, then add the trial credits.
        sqlx::query(
            "INSERT INTO org_credit_balances \
             (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at, updated_at) \
             VALUES ($1, $2, 0, now(), now()) \
             ON CONFLICT (org_id) DO UPDATE \
             SET monthly_remaining_qcr = org_credit_balances.monthly_remaining_qcr + $2, \
                 updated_at = now()",
        )
        .bind(org_id)
        .bind(amount_qcr)
        .execute(&mut **tx)
        .await?;

        // Append the grant ledger row.
        sqlx::query(
            "INSERT INTO credit_ledger \
             (org_id, delta_qcr, bucket, reason) \
             VALUES ($1, $2, 'monthly', 'trial_grant')",
        )
        .bind(org_id)
        .bind(amount_qcr)
        .execute(&mut **tx)
        .await?;

        Ok(true)
    }

    /// Convenience wrapper: grant free-trial credits in its own transaction.
    /// Opens a `begin_in_org` transaction, calls `grant_trial_credits_in_tx`,
    /// and commits. Returns `true` if newly granted, `false` if already granted.
    /// This is best-effort: the caller should log but not fail on error.
    pub async fn grant_trial_credits_on_email_verify(
        &self,
        org_id: Uuid,
        amount_qcr: i32,
    ) -> Result<bool, sqlx::Error> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        let granted = self
            .grant_trial_credits_in_tx(&mut tx, org_id, amount_qcr)
            .await?;
        tx.commit().await?;
        Ok(granted)
    }

    // -----------------------------------------------------------------------
    // Top-up allocation lifecycle
    // -----------------------------------------------------------------------

    /// Expire all due top-up allocations for this org.
    ///
    /// For each allocation where `expires_at <= now() AND remaining_qcr > 0`:
    ///   - Writes a negative `credit_ledger` row (bucket=`topup`, reason=`topup_expiry`).
    ///   - Sets `topup_allocations.remaining_qcr = 0`.
    ///   - Subtracts from `org_credit_balances.topup_remaining_qcr`.
    ///
    /// Returns the total QCR expired.
    ///
    /// The caller **must** have set `app.org` GUC in the transaction.
    pub async fn expire_due_topups_in_tx(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        org_id: Uuid,
    ) -> Result<i32, sqlx::Error> {
        // Lock all expired allocations for this org.
        let expired_rows = sqlx::query(
            "SELECT id, remaining_qcr \
             FROM topup_allocations \
             WHERE org_id = $1 \
               AND expires_at <= now() \
               AND remaining_qcr > 0 \
             FOR UPDATE",
        )
        .bind(org_id)
        .fetch_all(&mut **tx)
        .await?;

        if expired_rows.is_empty() {
            return Ok(0);
        }

        let mut total_expired: i32 = 0;

        for row in &expired_rows {
            let allocation_id: Uuid = row.try_get(0)?;
            let remaining_qcr: i32 = row.try_get(1)?;

            // Write negative ledger row.
            sqlx::query(
                "INSERT INTO credit_ledger \
                 (org_id, delta_qcr, bucket, reason, ref_id) \
                 VALUES ($1, $2, 'topup', 'topup_expiry', $3)",
            )
            .bind(org_id)
            .bind(-remaining_qcr)
            .bind(allocation_id.to_string())
            .execute(&mut **tx)
            .await?;

            // Zero out the allocation.
            sqlx::query(
                "UPDATE topup_allocations \
                 SET remaining_qcr = 0 \
                 WHERE id = $1",
            )
            .bind(allocation_id)
            .execute(&mut **tx)
            .await?;

            // Subtract from credit balance.
            sqlx::query(
                "UPDATE org_credit_balances \
                 SET topup_remaining_qcr = GREATEST(0, topup_remaining_qcr - $1), \
                     updated_at = now() \
                 WHERE org_id = $2",
            )
            .bind(remaining_qcr)
            .bind(org_id)
            .execute(&mut **tx)
            .await?;

            total_expired = total_expired.saturating_add(remaining_qcr);
        }

        Ok(total_expired)
    }

    /// Convenience wrapper: expire due top-up allocations in its own transaction.
    ///
    /// Opens a `begin_in_org` transaction, calls `expire_due_topups_in_tx`,
    /// and commits. Returns the total QCR expired (0 if nothing was due).
    /// This is best-effort: the caller should log but not fail on error.
    pub async fn expire_due_topups(&self, org_id: Uuid) -> Result<i32, sqlx::Error> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;
        let expired = self.expire_due_topups_in_tx(&mut tx, org_id).await?;
        if expired > 0 {
            tx.commit().await?;
        }
        Ok(expired)
    }

    /// Insert a new top-up allocation and return its UUID.
    ///
    /// The caller **must** have set `app.org` GUC in the transaction.
    pub async fn create_topup_allocation(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        org_id: Uuid,
        sku: &str,
        credits_qcr: i32,
        expires_at: DateTime<Utc>,
        session_id: Option<&str>,
    ) -> Result<Uuid, sqlx::Error> {
        let row = sqlx::query(
            "INSERT INTO topup_allocations \
             (org_id, sku, credits_qcr, remaining_qcr, expires_at, stripe_session_id, created_at) \
             VALUES ($1, $2, $3, $3, $4, $5, now()) \
             RETURNING id",
        )
        .bind(org_id)
        .bind(sku)
        .bind(credits_qcr)
        .bind(expires_at)
        .bind(session_id)
        .fetch_one(&mut **tx)
        .await?;

        row.try_get(0)
    }

    // -----------------------------------------------------------------------
    // Entitlement reads
    // -----------------------------------------------------------------------

    /// Return the extended entitlement row for an org, including Story 60.1
    /// columns (`current_period_end`, `trial_end`, `auto_topup_sku`) and the
    /// Story 24.4 dunning columns.
    ///
    /// Opens its own transaction with `app.org` set (required by RLS).
    pub async fn get_entitlement_extended(
        &self,
        org_id: Uuid,
    ) -> Result<Option<EntitlementExtendedRow>, sqlx::Error> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;

        let row = sqlx::query(
            "SELECT \
                 org_id, \
                 plan, \
                 seat_count, \
                 stripe_customer_id, \
                 stripe_subscription_id, \
                 current_period_end, \
                 trial_end, \
                 auto_topup_sku, \
                 dunning_state::text, \
                 grace_started_at, \
                 synced_at, \
                 stripe_subscription_last_event_at, \
                 COALESCE(cancel_at_period_end, false), \
                 monthly_allowance_qcr, \
                 COALESCE(period_granted_allowance_qcr, 0), \
                 billing_interval, \
                 stripe_subscription_last_event_id \
             FROM org_entitlements \
             WHERE org_id = $1",
        )
        .bind(org_id)
        .fetch_optional(&mut *tx)
        .await?;

        tx.commit().await?;

        let result = row
            .map(|r| {
                Ok::<_, sqlx::Error>(EntitlementExtendedRow {
                    org_id: r.try_get(0)?,
                    plan: r.try_get(1)?,
                    seat_count: r.try_get(2)?,
                    stripe_customer_id: r.try_get(3)?,
                    stripe_subscription_id: r.try_get(4)?,
                    current_period_end: r.try_get(5)?,
                    trial_end: r.try_get(6)?,
                    auto_topup_sku: r.try_get(7)?,
                    dunning_state: r.try_get(8)?,
                    grace_started_at: r.try_get(9)?,
                    synced_at: r.try_get(10)?,
                    stripe_subscription_last_event_at: r.try_get(11)?,
                    cancel_at_period_end: r.try_get(12)?,
                    monthly_allowance_qcr: r.try_get(13)?,
                    period_granted_allowance_qcr: r.try_get(14)?,
                    billing_interval: r.try_get(15)?,
                    stripe_subscription_last_event_id: r.try_get(16)?,
                })
            })
            .transpose()?;

        Ok(result)
    }

    // -----------------------------------------------------------------------
    // Subscription upsert
    // -----------------------------------------------------------------------

    /// Upsert subscription data into `org_entitlements`.
    ///
    /// Sets `app.org` GUC internally within the provided transaction.
    ///
    /// All `Option` parameters use COALESCE in the conflict-update path so that
    /// a `None` value PRESERVES the existing column value rather than clobbering
    /// it with NULL.  Callers that want to explicitly clear a field must pass
    /// `Some(value)`.
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_subscription(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        org_id: Uuid,
        plan: &str,
        seat_count: u32,
        stripe_customer_id: Option<&str>,
        stripe_subscription_id: Option<&str>,
        current_period_end: Option<DateTime<Utc>>,
        trial_end: Option<DateTime<Utc>>,
        event_created_at: Option<DateTime<Utc>>,
        cancel_at_period_end: Option<bool>,
        monthly_allowance_qcr: Option<i32>,
        billing_interval: Option<&str>,
        period_granted_allowance_qcr: Option<i32>,
    ) -> Result<(), sqlx::Error> {
        // Ensure the GUC is set within this transaction.
        sqlx::query("SELECT set_config('app.org', $1, true)")
            .bind(org_id.to_string())
            .execute(&mut **tx)
            .await?;

        // Parameters:
        //  $1  org_id
        //  $2  plan
        //  $3  seat_count
        //  $4  stripe_customer_id
        //  $5  stripe_subscription_id
        //  $6  current_period_end          (Option<DateTime> — None preserves existing)
        //  $7  trial_end                   (Option<DateTime> — None preserves existing)
        //  $8  event_created_at            (Option<DateTime> — None preserves existing)
        //  $9  cancel_at_period_end        (Option<bool>    — None preserves existing)
        //  $10 monthly_allowance_qcr       (Option<i32>)
        //  $11 billing_interval            (Option<&str>    — None preserves existing)
        //  $12 period_granted_allowance_qcr (Option<i32>   — None preserves existing)
        //
        // For INSERT on a fresh row, COALESCE provides safe defaults for NOT NULL
        // columns.  For ON CONFLICT DO UPDATE, we reference the original $N
        // parameters directly (not via EXCLUDED) so a NULL input preserves the
        // existing column value instead of clobbering it.
        sqlx::query(
            "INSERT INTO org_entitlements \
             (org_id, plan, seat_count, stripe_customer_id, stripe_subscription_id, \
              current_period_end, trial_end, stripe_subscription_last_event_at, \
              cancel_at_period_end, monthly_allowance_qcr, billing_interval, \
              period_granted_allowance_qcr, synced_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, \
                     COALESCE($9::boolean, false), $10, $11, \
                     COALESCE($12, 0), now()) \
             ON CONFLICT (org_id) DO UPDATE \
             SET plan                        = EXCLUDED.plan, \
                 seat_count                  = EXCLUDED.seat_count, \
                 stripe_customer_id          = COALESCE(EXCLUDED.stripe_customer_id, \
                                                        org_entitlements.stripe_customer_id), \
                 stripe_subscription_id      = COALESCE(EXCLUDED.stripe_subscription_id, \
                                                        org_entitlements.stripe_subscription_id), \
                 current_period_end          = COALESCE($6, \
                                                        org_entitlements.current_period_end), \
                 trial_end                   = COALESCE($7, \
                                                        org_entitlements.trial_end), \
                 stripe_subscription_last_event_at = GREATEST( \
                     COALESCE(org_entitlements.stripe_subscription_last_event_at, $8), \
                     $8), \
                 cancel_at_period_end        = COALESCE($9::boolean, \
                                                        org_entitlements.cancel_at_period_end), \
                 monthly_allowance_qcr       = EXCLUDED.monthly_allowance_qcr, \
                 billing_interval            = COALESCE(EXCLUDED.billing_interval, \
                                                        org_entitlements.billing_interval), \
                 period_granted_allowance_qcr = COALESCE($12, \
                                                          org_entitlements.period_granted_allowance_qcr), \
                 synced_at                   = now()",
        )
        .bind(org_id)
        .bind(plan)
        .bind(i32::try_from(seat_count).unwrap_or(i32::MAX))
        .bind(stripe_customer_id)
        .bind(stripe_subscription_id)
        .bind(current_period_end)            // $6
        .bind(trial_end)                     // $7
        .bind(event_created_at)              // $8
        .bind(cancel_at_period_end)          // $9
        .bind(monthly_allowance_qcr)         // $10
        .bind(billing_interval)              // $11
        .bind(period_granted_allowance_qcr)  // $12
        .execute(&mut **tx)
        .await?;

        Ok(())
    }

    // -----------------------------------------------------------------------
    // Lazy monthly renewal (N-04)
    // -----------------------------------------------------------------------

    /// Apply the monthly allowance renewal for annual subscriptions if due.
    ///
    /// Annual subscribers get a fresh monthly QCR budget each month, anchored to
    /// the `monthly_reset_at` timestamp in `org_credit_balances`.  This is called
    /// lazily from `GET /v1/billing/credits` so the balance is always current.
    ///
    /// D10 fix: uses anchor-based `monthly_reset_at <= now()` comparison instead
    /// of calendar month `YYYY-MM` strings, and advances by one-month increments
    /// until the new anchor is strictly in the future (handles multi-month gaps).
    ///
    /// Only runs for `billing_interval = 'year'` orgs (D10).
    ///
    /// Uses `stripe_payment_dedup` with key `monthly_renewal:{sub_id}:{anchor_ts}`
    /// for idempotency.
    ///
    /// Returns `true` if credits were granted this call, `false` otherwise.
    pub async fn lazy_apply_monthly_renewal_in_tx(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        org_id: Uuid,
    ) -> Result<bool, sqlx::Error> {
        use crate::repositories::credits::{grant_monthly_credits_core, CreditError};

        // Read entitlement: sub_id, monthly_allowance_qcr, cancel_at_period_end,
        // current_period_end, billing_interval.
        let ent_row = sqlx::query(
            "SELECT stripe_subscription_id, monthly_allowance_qcr, \
                    cancel_at_period_end, current_period_end, billing_interval \
             FROM org_entitlements \
             WHERE org_id = $1",
        )
        .bind(org_id)
        .fetch_optional(&mut **tx)
        .await?;

        let ent = match ent_row {
            None => return Ok(false),
            Some(r) => r,
        };

        let sub_id: Option<String> = ent.try_get(0)?;
        let allowance: Option<i32> = ent.try_get(1)?;
        let cancel_at_period_end: bool = ent.try_get(2)?;
        let current_period_end: Option<DateTime<Utc>> = ent.try_get(3)?;
        let billing_interval: Option<String> = ent.try_get(4)?;

        if cancel_at_period_end {
            // If the subscription period has ended: apply the Free downgrade lazily.
            let period_ended = current_period_end
                .map(|pe| pe <= Utc::now())
                .unwrap_or(false);
            if period_ended && sub_id.is_some() {
                // Ensure RLS GUC is set for tables that need it.
                sqlx::query("SELECT set_config('app.org', $1, true)")
                    .bind(org_id.to_string())
                    .execute(&mut **tx)
                    .await?;
                // Write compensating ledger row BEFORE zeroing the balance.
                sqlx::query(
                    "INSERT INTO credit_ledger (org_id, delta_qcr, bucket, reason) \
                     SELECT $1, -monthly_remaining_qcr, 'monthly', 'subscription_canceled' \
                     FROM org_credit_balances \
                     WHERE org_id = $1 AND monthly_remaining_qcr > 0",
                )
                .bind(org_id)
                .execute(&mut **tx)
                .await?;
                // Zero the monthly balance.
                sqlx::query(
                    "UPDATE org_credit_balances \
                     SET monthly_remaining_qcr = 0, updated_at = now() \
                     WHERE org_id = $1",
                )
                .bind(org_id)
                .execute(&mut **tx)
                .await?;
                // Downgrade to free: clear subscription fields including cancel flag.
                sqlx::query(
                    "UPDATE org_entitlements \
                     SET plan = 'free', seat_count = 0, \
                         stripe_subscription_id = NULL, \
                         auto_topup_sku = NULL, \
                         cancel_at_period_end = false, \
                         current_period_end = NULL, \
                         synced_at = now() \
                     WHERE org_id = $1",
                )
                .bind(org_id)
                .execute(&mut **tx)
                .await?;
                return Ok(true);
            }
            // D10: cancel scheduled but period NOT yet ended — fall through to the
            // annual monthly renewal logic so the customer continues receiving their
            // prepaid monthly credits until current_period_end.
        }

        // D10: Only annual subscriptions need lazy monthly renewal.
        // Monthly plans are renewed by Stripe's invoice.paid webhook.
        if billing_interval.as_deref() != Some("year") {
            return Ok(false);
        }

        // Only proceed if we have both sub_id and allowance.
        let (sub_id, allowance_qcr) = match (sub_id, allowance) {
            (Some(s), Some(a)) if a > 0 => (s, a),
            _ => return Ok(false),
        };

        // D10: Anchor-based advance — read monthly_reset_at and check if it's in the past.
        let bal_row =
            sqlx::query("SELECT monthly_reset_at FROM org_credit_balances WHERE org_id = $1")
                .bind(org_id)
                .fetch_optional(&mut **tx)
                .await?;

        let last_reset: DateTime<Utc> = match bal_row {
            None => return Ok(false),
            Some(r) => r.try_get(0)?,
        };

        let now_utc = Utc::now();

        // Not yet due.
        if last_reset > now_utc {
            return Ok(false);
        }

        // D10: Advance anchor by one-month increments until strictly in the future.
        // This handles multi-month gaps (e.g. worker was down for 2 months).
        let mut next_reset = last_reset;
        while next_reset <= now_utc {
            next_reset += MONTHLY_RENEWAL_STEP;
        }

        // Dedup key uses the last_reset anchor timestamp (not calendar month),
        // matching the worker's dedup key so the two paths cannot double-grant.
        let anchor_ts = last_reset.timestamp();
        let dedup_key = format!("monthly_renewal:{sub_id}:{anchor_ts}");
        let inserted = sqlx::query(
            "INSERT INTO stripe_payment_dedup (org_id, payment_key, purchase_type) \
             VALUES ($1, $2, 'subscription') \
             ON CONFLICT (payment_key) DO NOTHING",
        )
        .bind(org_id)
        .bind(&dedup_key)
        .execute(&mut **tx)
        .await?;

        if inserted.rows_affected() == 0 {
            // Another concurrent request already claimed this renewal.
            return Ok(false);
        }

        // Apply the renewal — resets monthly balance to the plan allowance.
        grant_monthly_credits_core(tx, org_id, allowance_qcr, next_reset, Some(&dedup_key))
            .await
            .map_err(|e| match e {
                CreditError::Database(db_err) => db_err,
                other => sqlx::Error::Protocol(other.to_string()),
            })?;

        // D5: Reset high-water mark so the next plan upgrade computes delta
        // correctly from the fresh billing period's starting allowance.
        sqlx::query(
            "UPDATE org_entitlements \
             SET period_granted_allowance_qcr = $1 \
             WHERE org_id = $2",
        )
        .bind(allowance_qcr)
        .bind(org_id)
        .execute(&mut **tx)
        .await?;

        Ok(true)
    }

    // -----------------------------------------------------------------------
    // Auto-topup SKU
    // -----------------------------------------------------------------------

    /// Set or clear the auto-topup SKU for an org.
    ///
    /// Opens its own transaction with `app.org` set.
    pub async fn set_auto_topup_sku(
        &self,
        org_id: Uuid,
        auto_topup_sku: Option<&str>,
    ) -> Result<(), sqlx::Error> {
        let mut tx = begin_in_org(self.pool.into(), org_id).await?;

        sqlx::query(
            "UPDATE org_entitlements \
             SET auto_topup_sku = $1, synced_at = now() \
             WHERE org_id = $2",
        )
        .bind(auto_topup_sku)
        .bind(org_id)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Dunning state transitions
    // -----------------------------------------------------------------------

    /// Enter dunning grace period.
    ///
    /// Sets `dunning_state = 'grace'` and `grace_started_at = now()` if not
    /// already set.  Preserves `grace_started_at` on subsequent calls so the
    /// expiry timer is not reset.
    ///
    /// The caller **must** have set `app.org` GUC in the transaction.
    pub async fn enter_dunning_grace(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        org_id: Uuid,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE org_entitlements \
             SET dunning_state    = 'grace', \
                 grace_started_at = COALESCE(grace_started_at, now()) \
             WHERE org_id = $1",
        )
        .bind(org_id)
        .execute(&mut **tx)
        .await?;

        Ok(())
    }

    /// Restore dunning state to active.
    ///
    /// Sets `dunning_state = 'active'` and clears `grace_started_at`.
    /// Called when a previously failed payment recovers.
    ///
    /// The caller **must** have set `app.org` GUC in the transaction.
    pub async fn restore_dunning_active(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        org_id: Uuid,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE org_entitlements \
             SET dunning_state    = 'active', \
                 grace_started_at = NULL \
             WHERE org_id = $1",
        )
        .bind(org_id)
        .execute(&mut **tx)
        .await?;

        Ok(())
    }

    /// Update stripe_customer_id within an already-open transaction.
    ///
    /// Also syncs to `stripe_customer_orgs` (D11) — the global no-RLS lookup
    /// table used by webhook handlers before `app.org` is established.
    pub async fn insert_customer_binding_in_tx(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        customer_id: &str,
        organization_id: Uuid,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE org_entitlements \
             SET stripe_customer_id = $1, synced_at = now() \
             WHERE org_id = $2 AND stripe_customer_id IS NULL",
        )
        .bind(customer_id)
        .bind(organization_id)
        .execute(&mut **tx)
        .await?;

        // D11: Keep stripe_customer_orgs in sync so webhook handlers can resolve
        // org_id from customer_id before app.org is established (no RLS table).
        sqlx::query(
            "INSERT INTO stripe_customer_orgs (stripe_customer_id, org_id) \
             VALUES ($1, $2) \
             ON CONFLICT (stripe_customer_id) DO NOTHING",
        )
        .bind(customer_id)
        .bind(organization_id)
        .execute(&mut **tx)
        .await?;

        Ok(())
    }

    /// Set or clear auto_topup_sku within an already-open transaction.
    pub async fn set_auto_topup_sku_in_tx(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        org_id: Uuid,
        auto_topup_sku: Option<&str>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE org_entitlements \
             SET auto_topup_sku = $1, synced_at = now() \
             WHERE org_id = $2",
        )
        .bind(auto_topup_sku)
        .bind(org_id)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    /// Set plan to free and explicitly NULL stripe_subscription_id and auto_topup_sku.
    pub async fn clear_subscription_in_tx(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        org_id: Uuid,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("SELECT set_config('app.org', $1, true)")
            .bind(org_id.to_string())
            .execute(&mut **tx)
            .await?;
        sqlx::query(
            "UPDATE org_entitlements \
             SET plan = 'free', \
                 seat_count = 0, \
                 stripe_subscription_id = NULL, \
                 auto_topup_sku = NULL, \
                 current_period_end = NULL, \
                 synced_at = now() \
             WHERE org_id = $1",
        )
        .bind(org_id)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    /// Cap monthly_remaining_qcr at cap_qcr if it currently exceeds it.
    pub async fn cap_monthly_credits_in_tx(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        org_id: Uuid,
        cap_qcr: i32,
    ) -> Result<(), sqlx::Error> {
        let row = sqlx::query(
            "SELECT monthly_remaining_qcr FROM org_credit_balances \
             WHERE org_id = $1 FOR UPDATE",
        )
        .bind(org_id)
        .fetch_optional(&mut **tx)
        .await?;

        let current = match row {
            None => return Ok(()),
            Some(r) => r.try_get::<i32, _>(0)?,
        };

        if current <= cap_qcr {
            return Ok(());
        }

        let excess = current - cap_qcr;

        sqlx::query(
            "INSERT INTO credit_ledger (org_id, delta_qcr, bucket, reason) \
             VALUES ($1, $2, 'monthly', 'plan_downgrade_cap')",
        )
        .bind(org_id)
        .bind(-excess)
        .execute(&mut **tx)
        .await?;

        sqlx::query(
            "UPDATE org_credit_balances \
             SET monthly_remaining_qcr = $1, updated_at = now() \
             WHERE org_id = $2",
        )
        .bind(cap_qcr)
        .bind(org_id)
        .execute(&mut **tx)
        .await?;

        Ok(())
    }

    /// Record an auto-topup trigger key for idempotency.
    pub async fn record_auto_topup_trigger_in_tx(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        org_id: Uuid,
        trigger_key: &str,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "INSERT INTO stripe_payment_dedup (org_id, payment_key, purchase_type, processed_at) \
             VALUES ($1, $2, 'auto_topup_trigger', now()) \
             ON CONFLICT (payment_key) DO NOTHING",
        )
        .bind(org_id)
        .bind(trigger_key)
        .execute(&mut **tx)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Check whether a project belongs to the given org.
    ///
    /// Ownership is `projects.org_id` (Story 70.2). D12: fails CLOSED — a
    /// missing project row, or one whose `organization_id` contradicts
    /// `org_id`, returns `false`. A project on the default organization with a
    /// NULL `organization_id` is a legacy project without org scoping and also
    /// returns `false`.
    pub async fn verify_project_org(
        &self,
        project_id: uuid::Uuid,
        expected_org_id: Uuid,
    ) -> Result<bool, sqlx::Error> {
        let mut tx = begin_in_org(self.pool.into(), expected_org_id).await?;
        let owned: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM projects \
             WHERE id = $1 AND org_id = $2 \
               AND (organization_id = $2 \
                    OR (organization_id IS NULL \
                        AND org_id <> (SELECT id FROM organizations WHERE slug = 'default'))))",
        )
        .bind(project_id)
        .bind(expected_org_id)
        .fetch_one(&mut *tx)
        .await?;
        tx.rollback().await.ok();
        Ok(owned)
    }
}

// ---------------------------------------------------------------------------
// Evidence constant
// ---------------------------------------------------------------------------

/// Story 60.2 — billing repository compiles with SQLX_OFFLINE=true.
#[allow(dead_code)]
const STORY_60_2_EVIDENCE: &str =
    "story-60.2: BillingRepo (payment_dedup, trial_grant, topup_alloc, upsert_sub, dunning)";
