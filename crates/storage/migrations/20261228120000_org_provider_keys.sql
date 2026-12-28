-- Story 60.3 — BYO API Key Vault and Scheduler Credit Gate
--
-- 1. org_provider_keys           — encrypted BYO provider key vault
-- 2. paused_insufficient_credits — new status values on prompt_runs and schedule_ticks
-- 3. schedules.credential_mode   — per-schedule credential selection
-- 4. credit_threshold_signals    — durable 80%/100% threshold deduplication
-- 5. pending_refunds             — durable pending-refund and crash-recovery tracking
--
-- Migration safety: forward-only, all ADD COLUMN use IF NOT EXISTS.

-- ---------------------------------------------------------------------------
-- 1. org_provider_keys — encrypted BYO API key vault
-- ---------------------------------------------------------------------------
CREATE TABLE org_provider_keys (
    id          UUID        PRIMARY KEY DEFAULT gen_random_uuid(),
    org_id      UUID        NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    project_id  UUID        NULL REFERENCES projects(id) ON DELETE CASCADE,
    provider    TEXT        NOT NULL,
    ciphertext  BYTEA       NOT NULL,
    nonce       BYTEA       NOT NULL,
    key_hint    TEXT        NOT NULL,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (provider IN ('openai','anthropic','gemini','perplexity','grok','mistral','openrouter')),
    CHECK (octet_length(nonce) = 12),
    CHECK (octet_length(ciphertext) >= 16),
    CHECK (char_length(key_hint) = 4)
);

-- Org-default key (project_id IS NULL): one per (org, provider)
CREATE UNIQUE INDEX org_provider_keys_org_default_idx
    ON org_provider_keys (org_id, provider) WHERE project_id IS NULL;

-- Project-scoped key: one per (org, project, provider)
CREATE UNIQUE INDEX org_provider_keys_project_idx
    ON org_provider_keys (org_id, project_id, provider) WHERE project_id IS NOT NULL;

ALTER TABLE org_provider_keys ENABLE ROW LEVEL SECURITY;
ALTER TABLE org_provider_keys FORCE ROW LEVEL SECURITY;

CREATE POLICY rls_org_org_provider_keys ON org_provider_keys
    FOR ALL
    USING  (org_id = NULLIF(current_setting('app.org', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('app.org', true), '')::uuid);

REVOKE ALL ON org_provider_keys FROM PUBLIC;

-- Reject project_id whose organization_id is NULL or differs from org_id
CREATE OR REPLACE FUNCTION check_org_provider_keys_project_org()
RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.project_id IS NOT NULL THEN
        IF NOT EXISTS (
            SELECT 1 FROM projects
            WHERE id = NEW.project_id
              AND organization_id = NEW.org_id
        ) THEN
            RAISE EXCEPTION 'project_id % does not belong to org_id %',
                NEW.project_id, NEW.org_id;
        END IF;
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER trig_org_provider_keys_project_org
    BEFORE INSERT OR UPDATE ON org_provider_keys
    FOR EACH ROW EXECUTE FUNCTION check_org_provider_keys_project_org();

-- ---------------------------------------------------------------------------
-- 2. Add paused_insufficient_credits to prompt_runs.status
-- ---------------------------------------------------------------------------
-- Current CHECK is: status IN ('ok', 'failed')
-- New:  status IN ('ok', 'failed', 'paused_insufficient_credits')
ALTER TABLE prompt_runs
    DROP CONSTRAINT IF EXISTS prompt_runs_status_check;

ALTER TABLE prompt_runs
    ADD CONSTRAINT prompt_runs_status_check
    CHECK (status IN ('ok', 'failed', 'paused_insufficient_credits'));

-- ---------------------------------------------------------------------------
-- 3. Add paused_insufficient_credits to schedule_ticks.status
-- ---------------------------------------------------------------------------
-- Current CHECK includes: 'claimed', 'completed', 'failed'
-- New: adds 'paused_insufficient_credits'
ALTER TABLE schedule_ticks
    DROP CONSTRAINT IF EXISTS schedule_ticks_status_check;

ALTER TABLE schedule_ticks
    ADD CONSTRAINT schedule_ticks_status_check
    CHECK (status IN ('claimed', 'completed', 'failed', 'paused_insufficient_credits'));

-- ---------------------------------------------------------------------------
-- 4. Add credential_mode to schedules
-- ---------------------------------------------------------------------------
ALTER TABLE schedules
    ADD COLUMN IF NOT EXISTS credential_mode TEXT NOT NULL DEFAULT 'auto'
        CHECK (credential_mode IN ('auto', 'managed', 'byo_key'));

-- ---------------------------------------------------------------------------
-- 5. credit_threshold_signals — durable 80%/100% threshold deduplication
-- ---------------------------------------------------------------------------
-- Deduplicates threshold signals per (org, credit_period, threshold).
-- A new monthly credit period allows re-emission.
CREATE TABLE credit_threshold_signals (
    id              UUID        PRIMARY KEY DEFAULT gen_random_uuid(),
    org_id          UUID        NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    credit_period   TEXT        NOT NULL,
    threshold_pct   INT         NOT NULL CHECK (threshold_pct IN (80, 100)),
    emitted_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Unique: one signal per (org, credit_period, threshold_pct)
CREATE UNIQUE INDEX credit_threshold_signals_dedup_idx
    ON credit_threshold_signals (org_id, credit_period, threshold_pct);

ALTER TABLE credit_threshold_signals ENABLE ROW LEVEL SECURITY;
ALTER TABLE credit_threshold_signals FORCE ROW LEVEL SECURITY;

CREATE POLICY rls_org_credit_threshold_signals ON credit_threshold_signals
    FOR ALL
    USING  (org_id = NULLIF(current_setting('app.org', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('app.org', true), '')::uuid);

REVOKE ALL ON credit_threshold_signals FROM PUBLIC;

-- ---------------------------------------------------------------------------
-- 6. pending_refunds — durable crash-recovery and failed-refund tracking
-- ---------------------------------------------------------------------------
-- Records a debit that needs a compensating refund. Written before the
-- provider call. On success (status='refunded' or 'skipped_success'), no
-- further action. On crash/failed-refund, the worker reconciles idempotently.
CREATE TABLE pending_refunds (
    id              UUID        PRIMARY KEY DEFAULT gen_random_uuid(),
    org_id          UUID        NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    ref_id          TEXT        NOT NULL,
    monthly_qcr     INT         NOT NULL DEFAULT 0,
    topup_qcr       INT         NOT NULL DEFAULT 0,
    status          TEXT        NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'refunded', 'skipped_success', 'failed')),
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (org_id, ref_id)
);

ALTER TABLE pending_refunds ENABLE ROW LEVEL SECURITY;
ALTER TABLE pending_refunds FORCE ROW LEVEL SECURITY;

CREATE POLICY rls_org_pending_refunds ON pending_refunds
    FOR ALL
    USING  (org_id = NULLIF(current_setting('app.org', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('app.org', true), '')::uuid);

REVOKE ALL ON pending_refunds FROM PUBLIC;
