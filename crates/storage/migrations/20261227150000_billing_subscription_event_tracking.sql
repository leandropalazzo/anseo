-- Migration: billing_subscription_event_tracking
-- Story 60.2 audit remediation (D-06, D-17)
--
-- Changes:
--   stripe_payment_dedup   — expands purchase_type CHECK to include
--                            'auto_topup_trigger' (off-session charge trigger).
--   org_entitlements       — adds stripe_subscription_last_event_at to track
--                            the most recently applied subscription event's
--                            Stripe-issued timestamp; used to reject stale
--                            out-of-order subscription lifecycle events.

-- ---------------------------------------------------------------------------
-- 1. Expand stripe_payment_dedup.purchase_type to include auto-topup triggers
-- ---------------------------------------------------------------------------
-- Drop the existing inline check constraint (auto-named by PostgreSQL).
ALTER TABLE stripe_payment_dedup
    DROP CONSTRAINT IF EXISTS stripe_payment_dedup_purchase_type_check;

ALTER TABLE stripe_payment_dedup
    ADD CONSTRAINT stripe_payment_dedup_purchase_type_check
        CHECK (purchase_type IN ('credit_pack', 'subscription', 'auto_topup_trigger'));

-- ---------------------------------------------------------------------------
-- 2. Track last-applied subscription event timestamp on org_entitlements
-- ---------------------------------------------------------------------------
ALTER TABLE org_entitlements
    ADD COLUMN IF NOT EXISTS stripe_subscription_last_event_at TIMESTAMPTZ NULL;

-- ---------------------------------------------------------------------------
-- 3. Add cancel_at_period_end flag to org_entitlements (N-02)
-- ---------------------------------------------------------------------------
-- Persists whether the subscription is scheduled to cancel at period end so
-- portal UI can surface pending cancellation, and so upgrade-delta / downgrade-
-- cap logic can guard on this flag.
ALTER TABLE org_entitlements
    ADD COLUMN IF NOT EXISTS cancel_at_period_end BOOLEAN NOT NULL DEFAULT FALSE;

-- ---------------------------------------------------------------------------
-- 4. Add monthly_allowance_qcr to org_entitlements (N-04)
-- ---------------------------------------------------------------------------
-- Stores the plan's monthly QCR allowance so the storage layer can lazily apply
-- annual subscription monthly renewals without depending on anseo-billing.
ALTER TABLE org_entitlements
    ADD COLUMN IF NOT EXISTS monthly_allowance_qcr INT NULL;
