-- Story 60.2 PM-review remediation (audit-60-2)
--
-- Addresses defects D5, D10, D11 from the PM review:
--
-- D5  — Unsafe subscription ordering & upgrade credit farming
--   · period_granted_allowance_qcr   — high-water-mark for anti-farming
--   · stripe_subscription_last_event_id — same-second tie-breaking
--
-- D10 — Monthly renewal logic
--   · billing_interval               — distinguishes annual from monthly subs
--
-- D11 — RLS & stripe_customer_orgs lookup table
--   · stripe_customer_orgs           — no-RLS global lookup (replaces
--                                      resolve_org_by_stripe_customer reading
--                                      org_entitlements directly)
--   · topup_allocations backfill fix — restores non-zero remaining_qcr
--
-- Migration safety: all ADD COLUMN use IF NOT EXISTS; CREATE TABLE uses
-- IF NOT EXISTS.  Safe to re-run on a partially-migrated dev DB.

-- ---------------------------------------------------------------------------
-- 1. Add period_granted_allowance_qcr (D5 — high-water-mark anti-farming)
-- ---------------------------------------------------------------------------
-- Tracks how many monthly credits have been granted so far in the current
-- billing period.  On upgrade, only the DELTA above this watermark is
-- granted, preventing Starter → Pro → Starter → Pro credit farming.
-- Reset to plan allowance on each new billing period / initial activation.
ALTER TABLE org_entitlements
    ADD COLUMN IF NOT EXISTS period_granted_allowance_qcr INT NOT NULL DEFAULT 0;

-- Seed from existing monthly_allowance_qcr where available (the row already
-- had credits granted by checkout.session.completed / invoice.paid).
UPDATE org_entitlements
   SET period_granted_allowance_qcr = COALESCE(monthly_allowance_qcr, 0)
 WHERE monthly_allowance_qcr IS NOT NULL
   AND period_granted_allowance_qcr = 0;

-- ---------------------------------------------------------------------------
-- 2. Add stripe_subscription_last_event_id (D5 — same-second tie-breaking)
-- ---------------------------------------------------------------------------
-- Stored alongside stripe_subscription_last_event_at so events with the
-- same unix-second timestamp can be ordered by their Stripe event ID
-- (lexicographic / monotone increasing within a second).
ALTER TABLE org_entitlements
    ADD COLUMN IF NOT EXISTS stripe_subscription_last_event_id TEXT NULL;

-- ---------------------------------------------------------------------------
-- 3. Add billing_interval (D10 — distinguish annual from monthly subs)
-- ---------------------------------------------------------------------------
-- Only annual subscribers need the annual monthly renewal sweep; monthly
-- subscribers are renewed by Stripe's invoice.paid webhook.
-- Values: 'month' | 'year' | NULL (unknown / not yet set).
ALTER TABLE org_entitlements
    ADD COLUMN IF NOT EXISTS billing_interval TEXT NULL
        CHECK (billing_interval IS NULL OR billing_interval IN ('month', 'year'));

-- ---------------------------------------------------------------------------
-- 4. stripe_customer_orgs — global lookup table, NO RLS (D11)
-- ---------------------------------------------------------------------------
-- Replaces the SECURITY DEFINER function's direct read of org_entitlements
-- (which has FORCE ROW LEVEL SECURITY and returns 0 rows under NOSUPERUSER
-- NOBYPASSRLS when app.org is unset).
--
-- Written on every stripe_customer_id assignment; read by the webhook
-- handler before app.org is known.  No RLS because:
--  a. It is intentionally global (the webhook must resolve org from customer
--     before it knows which org to scope to).
--  b. The table contains only stripe_customer_id → org_id mappings, not
--     sensitive billing data.
-- The rls_catalog_lint allow-list entry is in
-- crates/storage/tests/rls_allowlist.toml.
CREATE TABLE IF NOT EXISTS stripe_customer_orgs (
    stripe_customer_id  TEXT        PRIMARY KEY,
    org_id              UUID        NOT NULL
                            REFERENCES organizations(id) ON DELETE CASCADE,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS stripe_customer_orgs_org_idx
    ON stripe_customer_orgs (org_id);

-- D11: Revoke PUBLIC access — rely on explicit app-role grants.
-- The table is intentionally global (no RLS on reads when app.org is unset),
-- but privileges must be granted explicitly rather than to PUBLIC.
REVOKE ALL ON stripe_customer_orgs FROM PUBLIC;

-- ---------------------------------------------------------------------------
-- 5. Backfill stripe_customer_orgs from org_entitlements (D11)
-- ---------------------------------------------------------------------------
INSERT INTO stripe_customer_orgs (stripe_customer_id, org_id, created_at)
SELECT stripe_customer_id, org_id, COALESCE(synced_at, now())
  FROM org_entitlements
 WHERE stripe_customer_id IS NOT NULL
ON CONFLICT (stripe_customer_id) DO NOTHING;


-- Enable + force RLS on stripe_customer_orgs after backfill.
-- RLS IS enabled and forced on this table (rls_catalog_lint allow-list covers it):
--   - SELECT allows webhook customer lookup when app.org is unset (NULL / '').
--   - INSERT / UPDATE / DELETE require app.org = org_id (strict tenant isolation).
--   - SELECT allows webhook customer lookup when app.org is unset (NULL / ''),
--     and remains strictly tenant-isolated when app.org IS set.
--   - INSERT / UPDATE / DELETE require app.org = org_id (strict tenant isolation).
ALTER TABLE stripe_customer_orgs ENABLE ROW LEVEL SECURITY;
ALTER TABLE stripe_customer_orgs FORCE ROW LEVEL SECURITY;

DROP POLICY IF EXISTS rls_stripe_customer_orgs_select ON stripe_customer_orgs;
CREATE POLICY rls_stripe_customer_orgs_select ON stripe_customer_orgs
    FOR SELECT
    USING (
        NULLIF(current_setting('app.org', true), '') IS NULL
        OR org_id = NULLIF(current_setting('app.org', true), '')::uuid
    );

DROP POLICY IF EXISTS rls_stripe_customer_orgs_write ON stripe_customer_orgs;
CREATE POLICY rls_stripe_customer_orgs_write ON stripe_customer_orgs
    FOR ALL
    USING      (org_id = NULLIF(current_setting('app.org', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('app.org', true), '')::uuid);

-- ---------------------------------------------------------------------------
-- 6. Replace resolve_org_by_stripe_customer to use stripe_customer_orgs (D11)
-- ---------------------------------------------------------------------------
-- The old implementation read org_entitlements directly which silently
-- returns 0 rows under NOSUPERUSER NOBYPASSRLS with app.org unset.
-- The new implementation reads stripe_customer_orgs (no RLS).
CREATE OR REPLACE FUNCTION resolve_org_by_stripe_customer(p_stripe_customer_id TEXT)
RETURNS UUID
LANGUAGE sql
STABLE
SECURITY DEFINER
SET search_path = pg_catalog, public
AS $$
    SELECT org_id
    FROM   public.stripe_customer_orgs
    WHERE  stripe_customer_id = p_stripe_customer_id
    LIMIT  1
$$;

-- ---------------------------------------------------------------------------
-- 7. Fix topup_allocations backfill — preserve non-zero remaining balance (D11)
-- ---------------------------------------------------------------------------
-- The 20261227140000 migration backfilled remaining_qcr = 0 for all existing
-- topup_purchase rows.  This corrects unexpired allocations to reflect the
-- actual remaining balance from org_credit_balances, using LIFO ordering
-- (newest allocation gets remaining balance first).
WITH
ranked AS (
    SELECT
        ta.id,
        ta.org_id,
        ta.credits_qcr,
        GREATEST(0, COALESCE((
            SELECT topup_remaining_qcr
            FROM org_credit_balances ocb
            WHERE ocb.org_id = ta.org_id
        ), 0) - COALESCE((
            SELECT SUM(ta2.credits_qcr)
            FROM topup_allocations ta2
            WHERE ta2.org_id = ta.org_id
              AND ta2.expires_at > now()
              AND ta2.created_at > ta.created_at
        ), 0)) AS available_qcr
    FROM topup_allocations ta
    WHERE ta.expires_at > now()
)
UPDATE topup_allocations ta
   SET remaining_qcr = LEAST(r.credits_qcr, r.available_qcr)
  FROM ranked r
 WHERE ta.id = r.id
   AND ta.remaining_qcr = 0;
