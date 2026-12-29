-- Story 60.1 — Run Credit Ledger, plan limits, and Stripe event idempotency.
--
-- Extends org_entitlements to accept all five plan tiers and three new
-- nullable columns: current_period_end, trial_end, and auto_topup_sku.
--
-- Adds three new tables:
--   org_credit_balances  — per-org monthly + top-up balance (RLS-protected)
--   credit_ledger        — append-only ledger (RLS-protected)
--   stripe_events        — global Stripe webhook idempotency (no org_id)

ALTER TABLE org_entitlements
    DROP CONSTRAINT org_entitlements_plan_check,
    ADD CONSTRAINT org_entitlements_plan_check
        CHECK (plan IN ('free', 'starter', 'pro', 'agency', 'enterprise')),
    ADD COLUMN current_period_end TIMESTAMPTZ NULL,
    ADD COLUMN trial_end          TIMESTAMPTZ NULL,
    ADD COLUMN auto_topup_sku     TEXT        NULL
        CHECK (auto_topup_sku IS NULL OR auto_topup_sku IN ('boost_750', 'growth_2400', 'agency_6800'));

CREATE TABLE org_credit_balances (
    org_id                UUID PRIMARY KEY REFERENCES organizations(id) ON DELETE CASCADE,
    monthly_remaining_qcr INT NOT NULL CHECK (monthly_remaining_qcr >= 0),
    topup_remaining_qcr   INT NOT NULL CHECK (topup_remaining_qcr >= 0),
    monthly_reset_at      TIMESTAMPTZ NOT NULL,
    updated_at            TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE credit_ledger (
    id          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    org_id      UUID NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    delta_qcr   INT NOT NULL,
    bucket      TEXT NOT NULL CHECK (bucket IN ('monthly', 'topup')),
    reason      TEXT NOT NULL,
    ref_id      TEXT NULL,
    engine_tier TEXT NULL,
    expires_at  TIMESTAMPTZ NULL,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX credit_ledger_org_created_idx ON credit_ledger (org_id, created_at DESC);
CREATE INDEX credit_ledger_topup_expiry_idx ON credit_ledger (org_id, expires_at)
    WHERE bucket = 'topup' AND expires_at IS NOT NULL;
CREATE INDEX credit_ledger_org_ref_idx ON credit_ledger (org_id, ref_id)
    WHERE ref_id IS NOT NULL;

-- Global Stripe webhook idempotency table. Deliberately has no org_id.
CREATE TABLE stripe_events (
    event_id     TEXT PRIMARY KEY,
    event_type   TEXT NOT NULL,
    processed_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

ALTER TABLE org_credit_balances ENABLE ROW LEVEL SECURITY;
ALTER TABLE org_credit_balances FORCE ROW LEVEL SECURITY;
CREATE POLICY rls_org_org_credit_balances ON org_credit_balances
    FOR ALL
    USING (org_id = NULLIF(current_setting('app.org', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('app.org', true), '')::uuid);

ALTER TABLE credit_ledger ENABLE ROW LEVEL SECURITY;
ALTER TABLE credit_ledger FORCE ROW LEVEL SECURITY;
CREATE POLICY rls_org_credit_ledger ON credit_ledger
    FOR ALL
    USING (org_id = NULLIF(current_setting('app.org', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('app.org', true), '')::uuid);
