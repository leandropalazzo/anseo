-- Story 60.2 — Stripe Checkout, top-up allocations, and billing lifecycle tables.
--
-- Extends the credit subsystem introduced in Story 60.1 with the full Stripe
-- Checkout / Portal / customer lifecycle.
--
-- New tables:
--   topup_allocations      — one row per purchased top-up pack; enables FIFO
--                            expiry and per-pack refund tracking.  RLS-protected.
--   stripe_payment_dedup   — cross-event payment deduplication keyed on a
--                            caller-supplied payment_key (e.g. Stripe
--                            checkout.session.id).  RLS-protected.
--   org_trial_grants       — persistent uniqueness guard: each org may receive
--                            the free-trial credit grant exactly once.  RLS-protected.
--
-- New SECURITY DEFINER function:
--   resolve_org_by_stripe_customer(TEXT) — resolves org_id from a Stripe customer_id
--                            by querying org_entitlements.stripe_customer_id directly.
--                            Runs with elevated privileges (SECURITY DEFINER) so it
--                            can bypass RLS in the webhook handler before app.org is
--                            known.  search_path is pinned to prevent injection.
--
-- Schema changes:
--   credit_ledger          — adds topup_allocation_id FK so ledger rows that
--                            consumed a specific pack can be traced.
--
-- Backfills:
--   topup_allocations      — seeded from existing credit_ledger rows where
--                            bucket = 'topup' AND reason = 'topup_purchase'.
--   (Note: the original design used a stripe_customer_orgs table for the
--    customer-to-org binding; that was superseded by the SECURITY DEFINER
--    function resolve_org_by_stripe_customer which queries
--    org_entitlements.stripe_customer_id directly.)

-- ---------------------------------------------------------------------------
-- 1. topup_allocations
-- ---------------------------------------------------------------------------

CREATE TABLE topup_allocations (
    id              UUID        PRIMARY KEY DEFAULT gen_random_uuid(),
    org_id          UUID        NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    sku             TEXT        NOT NULL
                        CHECK (sku IN ('boost_750', 'growth_2400', 'agency_6800')),
    credits_qcr     INT         NOT NULL CHECK (credits_qcr > 0),
    remaining_qcr   INT         NOT NULL CHECK (remaining_qcr >= 0),
    expires_at      TIMESTAMPTZ NOT NULL,
    stripe_payment_intent_id TEXT NULL,
    stripe_session_id        TEXT NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX topup_allocations_org_expires_idx
    ON topup_allocations (org_id, expires_at)
    WHERE remaining_qcr > 0;

CREATE INDEX topup_allocations_session_idx
    ON topup_allocations (stripe_session_id)
    WHERE stripe_session_id IS NOT NULL;

ALTER TABLE topup_allocations ENABLE ROW LEVEL SECURITY;
ALTER TABLE topup_allocations FORCE ROW LEVEL SECURITY;
CREATE POLICY rls_org_topup_allocations ON topup_allocations
    FOR ALL
    USING      (org_id = NULLIF(current_setting('app.org', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('app.org', true), '')::uuid);

-- ---------------------------------------------------------------------------
-- 2. stripe_payment_dedup
-- ---------------------------------------------------------------------------

CREATE TABLE stripe_payment_dedup (
    id              UUID        PRIMARY KEY DEFAULT gen_random_uuid(),
    org_id          UUID        NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    -- Globally unique payment key (e.g. checkout.session.id or payment_intent.id).
    -- The UNIQUE constraint spans the whole table, not just per-org, so the same
    -- Stripe event can never be processed twice regardless of which org context
    -- is active.
    payment_key     TEXT        NOT NULL,
    purchase_type   TEXT        NOT NULL
                        CHECK (purchase_type IN ('credit_pack', 'subscription')),
    processed_at    TIMESTAMPTZ NOT NULL DEFAULT now(),

    CONSTRAINT stripe_payment_dedup_payment_key_unique UNIQUE (payment_key)
);

CREATE INDEX stripe_payment_dedup_org_idx ON stripe_payment_dedup (org_id);

ALTER TABLE stripe_payment_dedup ENABLE ROW LEVEL SECURITY;
ALTER TABLE stripe_payment_dedup FORCE ROW LEVEL SECURITY;
CREATE POLICY rls_org_stripe_payment_dedup ON stripe_payment_dedup
    FOR ALL
    USING      (org_id = NULLIF(current_setting('app.org', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('app.org', true), '')::uuid);

-- ---------------------------------------------------------------------------
-- 3. org_trial_grants
-- ---------------------------------------------------------------------------

CREATE TABLE org_trial_grants (
    id              UUID        PRIMARY KEY DEFAULT gen_random_uuid(),
    org_id          UUID        NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    credits_qcr     INT         NOT NULL CHECK (credits_qcr > 0),
    granted_at      TIMESTAMPTZ NOT NULL DEFAULT now(),

    CONSTRAINT org_trial_grants_org_unique UNIQUE (org_id)
);

ALTER TABLE org_trial_grants ENABLE ROW LEVEL SECURITY;
ALTER TABLE org_trial_grants FORCE ROW LEVEL SECURITY;
CREATE POLICY rls_org_org_trial_grants ON org_trial_grants
    FOR ALL
    USING      (org_id = NULLIF(current_setting('app.org', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('app.org', true), '')::uuid);

-- ---------------------------------------------------------------------------
-- 4. resolve_org_by_stripe_customer  (SECURITY DEFINER function)
-- ---------------------------------------------------------------------------
-- Resolves org_id from a Stripe customer_id by querying org_entitlements.
-- Runs SECURITY DEFINER so it can bypass RLS (called before app.org is set
-- in the webhook handler).  search_path is pinned to prevent search-path
-- injection.

CREATE FUNCTION resolve_org_by_stripe_customer(p_stripe_customer_id TEXT)
RETURNS UUID
LANGUAGE sql
STABLE
SECURITY DEFINER
SET search_path = pg_catalog, public
AS $$
    SELECT org_id
    FROM   public.org_entitlements
    WHERE  stripe_customer_id = p_stripe_customer_id
    LIMIT  1
$$;

-- ---------------------------------------------------------------------------
-- 5. Add topup_allocation_id FK to credit_ledger
-- ---------------------------------------------------------------------------

ALTER TABLE credit_ledger
    ADD COLUMN topup_allocation_id UUID NULL
        REFERENCES topup_allocations(id) ON DELETE SET NULL;

CREATE INDEX credit_ledger_topup_allocation_idx
    ON credit_ledger (topup_allocation_id)
    WHERE topup_allocation_id IS NOT NULL;

-- ---------------------------------------------------------------------------
-- 6. Backfill topup_allocations from existing credit_ledger rows
--    (bucket = 'topup' AND reason = 'topup_purchase')
-- ---------------------------------------------------------------------------
-- For pre-60.2 top-up purchases we create one allocation row per ledger credit
-- row.  remaining_qcr is set to zero because the credits have already been
-- applied; the allocation row exists only for audit / FK completeness.
-- expires_at is taken from the ledger row's expires_at if present, otherwise
-- we default to 90 days after the ledger row was created (matching
-- TOPUP_ROLLOVER_DAYS in the billing crate).

INSERT INTO topup_allocations (
    id,
    org_id,
    sku,
    credits_qcr,
    remaining_qcr,
    expires_at,
    created_at
)
SELECT
    gen_random_uuid(),
    cl.org_id,
    -- Infer SKU from delta_qcr: 3000 → boost_750, 9600 → growth_2400, 27200 → agency_6800.
    -- Rows that do not match a known QCR amount are skipped via the WHERE clause.
    CASE cl.delta_qcr
        WHEN 3000  THEN 'boost_750'
        WHEN 9600  THEN 'growth_2400'
        WHEN 27200 THEN 'agency_6800'
    END,
    ABS(cl.delta_qcr),
    0,  -- already consumed; remaining_qcr = 0
    COALESCE(cl.expires_at, cl.created_at + INTERVAL '90 days'),
    cl.created_at
FROM credit_ledger cl
WHERE cl.bucket = 'topup'
  AND cl.reason = 'topup_purchase'
  AND cl.delta_qcr IN (3000, 9600, 27200);

-- Back-link the newly created topup_allocations rows to their ledger rows.
-- We match on org_id + created_at + delta_qcr; this is safe because the
-- Story 60.1 grant function inserts the ledger row and the allocation
-- atomically (there is at most one topup_purchase row per org per timestamp
-- at QCR granularity in practice, and the backfill runs once against a
-- dev/CI database that may have zero or a handful of such rows).
UPDATE credit_ledger cl
SET    topup_allocation_id = ta.id
FROM   topup_allocations ta
WHERE  cl.bucket    = 'topup'
  AND  cl.reason    = 'topup_purchase'
  AND  cl.org_id    = ta.org_id
  AND  cl.created_at = ta.created_at
  AND  cl.delta_qcr  = ta.credits_qcr
  AND  cl.topup_allocation_id IS NULL;

