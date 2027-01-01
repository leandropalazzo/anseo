-- Story 66.3 — WorkOS webhook receiver and hosted transactional email.
-- Forward-only. No role or SECURITY DEFINER object is added; the runtime role
-- receives the new tables through the default privileges described in
-- docs/runbooks/workos-legacy-auth-migration.md.

-- One row per WorkOS event. processed_at stays NULL until the event has been
-- handled, so a failed delivery can be retried. claimed_at keeps two
-- concurrent deliveries of one event from both handling it. No tenant data.
CREATE TABLE workos_webhook_events (
    event_id     TEXT        PRIMARY KEY,
    event_type   TEXT        NOT NULL,
    received_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    claimed_at   TIMESTAMPTZ,
    processed_at TIMESTAMPTZ,
    outcome      TEXT
);
REVOKE ALL ON workos_webhook_events FROM PUBLIC;

-- Latest known state of each WorkOS membership, so that duplicate and
-- out-of-order deliveries cannot restore removed access. `deleted` is
-- permanent: WorkOS issues a new id when a member is added again. Keyed by
-- external ids and written before any tenant is known.
CREATE TABLE workos_memberships (
    membership_id  TEXT        PRIMARY KEY,
    workos_user_id TEXT        NOT NULL,
    workos_org_id  TEXT        NOT NULL,
    role_slug      TEXT,
    active         BOOLEAN     NOT NULL,
    deleted        BOOLEAN     NOT NULL DEFAULT FALSE,
    last_event_at  TIMESTAMPTZ NOT NULL,
    -- When an event for this row was last received.
    received_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    -- When the stored state was last applied to operator_org_roles.
    applied_at     TIMESTAMPTZ
);
CREATE INDEX workos_memberships_pair_idx ON workos_memberships (workos_user_id, workos_org_id);
REVOKE ALL ON workos_memberships FROM PUBLIC;

-- Durable events that become email: `workspace.provisioned` (emitted by the
-- provisioning story) and `invoice.payment_failed` (Stripe webhook). The
-- unique key makes each source event count once per organization.
CREATE TABLE email_outbox (
    id              UUID        PRIMARY KEY DEFAULT gen_random_uuid(),
    org_id          UUID        NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    event_name      TEXT        NOT NULL,
    source_key      TEXT        NOT NULL,
    payload         JSONB       NOT NULL DEFAULT '{}'::jsonb,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    processed_at    TIMESTAMPTZ,
    outcome         TEXT,
    attempts        INT         NOT NULL DEFAULT 0,
    next_attempt_at TIMESTAMPTZ,
    UNIQUE (org_id, event_name, source_key)
);
CREATE INDEX email_outbox_pending_idx ON email_outbox (org_id, created_at)
    WHERE processed_at IS NULL;
ALTER TABLE email_outbox ENABLE ROW LEVEL SECURITY;
ALTER TABLE email_outbox FORCE ROW LEVEL SECURITY;
CREATE POLICY rls_org_email_outbox ON email_outbox
    FOR ALL
    USING      (org_id = NULLIF(current_setting('app.org', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('app.org', true), '')::uuid);
REVOKE ALL ON email_outbox FROM PUBLIC;

-- Credit threshold notification state. Signals recorded before this migration
-- are marked notified so that no historical warning is mailed: the column
-- default fills existing rows (row security does not apply to DDL) and is then
-- dropped.
ALTER TABLE credit_threshold_signals
    ADD COLUMN notified_at            TIMESTAMPTZ DEFAULT now(),
    ADD COLUMN notification_outcome   TEXT,
    ADD COLUMN notify_attempts        INT NOT NULL DEFAULT 0,
    ADD COLUMN notify_next_attempt_at TIMESTAMPTZ;
ALTER TABLE credit_threshold_signals ALTER COLUMN notified_at DROP DEFAULT;
