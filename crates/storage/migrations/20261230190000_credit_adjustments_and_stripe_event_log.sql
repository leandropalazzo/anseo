-- Story 65.3 — idempotent manual credit adjustments and the Stripe event log.
--
-- 1. credit_ledger: a partial unique index makes the idempotency key of a
--    manual adjustment (ref_id of a 'manual_adjustment' row) unique within its
--    organization. No other ledger reason is affected.
--
-- 2. stripe_event_log: one row per logged Stripe event, whose signature was
--    verified, with its current outcome and an allow-listed part of its
--    payload for a replay.
--
-- 3. stripe_event_attempts: one row per recorded delivery and per operator
--    replay of such an event, so a repeated delivery or a replay never hides an
--    earlier outcome.
--
-- stripe_events and stripe_payment_dedup are not changed. They stay what keeps
-- an event from being applied twice; the two tables below describe what
-- happened to it.
--
-- Access rules for stripe_event_log and stripe_event_attempts
-- -----------------------------------------------------------
-- The tables hold events of every organization, and events that name none, so
-- app.org cannot scope them and no tenant may read them, not even the rows of
-- its own organization.
--
--   * Row security is ENABLED and FORCED, so it also binds the table owner.
--   * The only policy admits a row, for reading and for writing, when the
--     setting app.stripe_event_log is 'on'. Only the event log repository
--     (crates/storage/src/repositories/stripe_event_log.rs) sets it, with
--     set_config(..., true), so it ends with that transaction.
--   * Any other statement, with app.org set or not, sees no row and cannot
--     write one. The policy does not rely on app.org being unset, because a
--     statement can run unscoped by mistake.
--   * No role is named. The runtime role (NOSUPERUSER, NOBYPASSRLS) needs only
--     the table privileges it has on every other table.
--
-- The repository is used by the two Stripe webhook routes, after signature
-- verification, and by the /v1/operator/stripe/events routes, which require
-- the operator key. A superuser or a BYPASSRLS role is not bound by row
-- security, as for every other table.
--
-- org_id is not a foreign key: Stripe metadata can name an organization that
-- does not exist, and that event must still be logged.

CREATE UNIQUE INDEX credit_ledger_manual_adjustment_key_idx
    ON credit_ledger (org_id, ref_id)
    WHERE reason = 'manual_adjustment';

CREATE TABLE stripe_event_log (
    event_id        TEXT        PRIMARY KEY
                    CHECK (event_id ~ '^evt_[A-Za-z0-9_]{1,251}$'),
    event_type      TEXT        NOT NULL
                    CHECK (event_type ~ '^[a-z0-9_.]{1,100}$'),
    org_id          UUID        NULL,
    -- 'received' until an attempt finishes. 'processed' and 'ignored_stale'
    -- are final: the event is recorded in stripe_events.
    outcome         TEXT        NOT NULL CHECK (outcome IN (
                        'received', 'processed', 'duplicate',
                        'ignored_stale', 'ignored_unhandled', 'failed')),
    -- A fixed code from the API source, never an error text.
    failure_reason  TEXT        NULL CHECK (failure_reason ~ '^[a-z0-9_]{1,64}$'),
    payload         JSONB       NOT NULL,
    -- True when the event type has a handler and the stored payload parses to
    -- the same data as the event Stripe sent.
    replayable      BOOLEAN     NOT NULL,
    -- Which webhook route received it (until the outcome is final, the last
    -- one): 'global' is /v1/webhooks/stripe,
    -- 'org_path' is /v1/orgs/:org_id/billing/stripe-webhook.
    source          TEXT        NOT NULL CHECK (source IN ('global', 'org_path')),
    received_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    replay_count    INT         NOT NULL DEFAULT 0 CHECK (replay_count >= 0),
    duplicate_count INT         NOT NULL DEFAULT 0 CHECK (duplicate_count >= 0),
    CHECK (source = 'global' OR org_id IS NOT NULL)
);

CREATE INDEX stripe_event_log_received_idx
    ON stripe_event_log (received_at DESC, event_id DESC);
CREATE INDEX stripe_event_log_org_received_idx
    ON stripe_event_log (org_id, received_at DESC, event_id DESC);

CREATE TABLE stripe_event_attempts (
    id             UUID        PRIMARY KEY DEFAULT gen_random_uuid(),
    event_id       TEXT        NOT NULL REFERENCES stripe_event_log (event_id),
    kind           TEXT        NOT NULL CHECK (kind IN ('delivery', 'replay')),
    actor          TEXT        NULL,
    reason         TEXT        NULL,
    outcome        TEXT        NOT NULL CHECK (outcome IN (
                       'received', 'processed', 'duplicate',
                       'ignored_stale', 'ignored_unhandled', 'failed')),
    failure_reason TEXT        NULL CHECK (failure_reason ~ '^[a-z0-9_]{1,64}$'),
    started_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    finished_at    TIMESTAMPTZ NULL,
    -- A replay names its actor and reason; a delivery has neither.
    CHECK (CASE kind
               WHEN 'replay' THEN COALESCE(length(btrim(actor)) > 0, false)
                              AND COALESCE(length(btrim(reason)) > 0, false)
               ELSE actor IS NULL AND reason IS NULL
           END),
    CHECK ((outcome = 'received') = (finished_at IS NULL))
);

CREATE INDEX stripe_event_attempts_event_idx
    ON stripe_event_attempts (event_id, started_at DESC, id DESC);

ALTER TABLE stripe_event_log ENABLE ROW LEVEL SECURITY;
ALTER TABLE stripe_event_log FORCE ROW LEVEL SECURITY;
CREATE POLICY stripe_event_log_repository_only ON stripe_event_log
    FOR ALL
    USING (current_setting('app.stripe_event_log', true) = 'on')
    WITH CHECK (current_setting('app.stripe_event_log', true) = 'on');

ALTER TABLE stripe_event_attempts ENABLE ROW LEVEL SECURITY;
ALTER TABLE stripe_event_attempts FORCE ROW LEVEL SECURITY;
CREATE POLICY stripe_event_attempts_repository_only ON stripe_event_attempts
    FOR ALL
    USING (current_setting('app.stripe_event_log', true) = 'on')
    WITH CHECK (current_setting('app.stripe_event_log', true) = 'on');

-- An attempt is finished once and then never changes; none is ever removed.
CREATE FUNCTION stripe_event_attempts_guard()
RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'UPDATE'
       AND OLD.finished_at IS NULL
       AND NEW.finished_at IS NOT NULL
       AND (NEW.id, NEW.event_id, NEW.kind, NEW.actor, NEW.reason, NEW.started_at)
           IS NOT DISTINCT FROM
           (OLD.id, OLD.event_id, OLD.kind, OLD.actor, OLD.reason, OLD.started_at)
    THEN
        RETURN NEW;
    END IF;
    RAISE EXCEPTION 'stripe_event_attempts: an attempt can only be finished, once';
END;
$$;

CREATE TRIGGER stripe_event_attempts_no_change
    BEFORE UPDATE OR DELETE ON stripe_event_attempts
    FOR EACH ROW EXECUTE FUNCTION stripe_event_attempts_guard();

CREATE TRIGGER stripe_event_attempts_no_truncate
    BEFORE TRUNCATE ON stripe_event_attempts
    FOR EACH STATEMENT EXECUTE FUNCTION stripe_event_attempts_guard();
