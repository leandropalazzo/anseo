-- Story 61.1 — bulk prompt import metadata, cadence schedules and run slots.

ALTER TABLE prompts
    ADD COLUMN topic_tag    TEXT NULL,
    ADD COLUMN persona      TEXT NULL,
    ADD COLUMN country_code CHAR(2) NULL CHECK (country_code ~ '^[A-Z]{2}$'),
    ADD COLUMN cadence      TEXT NULL CHECK (cadence IN ('daily', '2x_week', 'weekly')),
    ADD COLUMN engines      JSONB NULL;

ALTER TABLE schedules
    ADD COLUMN cadence TEXT NULL CHECK (cadence IN ('daily', '2x_week', 'weekly'));

-- Composite keys so a child row can only name a parent of its own organization.
ALTER TABLE projects    ADD CONSTRAINT projects_org_id_id_key    UNIQUE (org_id, id);
ALTER TABLE prompts     ADD CONSTRAINT prompts_org_id_id_key     UNIQUE (org_id, id);
ALTER TABLE schedules   ADD CONSTRAINT schedules_org_id_id_key   UNIQUE (org_id, id);
ALTER TABLE prompt_runs ADD CONSTRAINT prompt_runs_org_id_id_key UNIQUE (org_id, id);

CREATE TABLE prompt_bulk_imports (
    id              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    org_id          UUID NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    project_id      UUID NOT NULL,
    idempotency_key TEXT NOT NULL,
    request_sha256  TEXT NOT NULL,
    prompt_ids      UUID[] NOT NULL,
    schedule_ids    UUID[] NOT NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (org_id, project_id, idempotency_key),
    FOREIGN KEY (org_id, project_id) REFERENCES projects(org_id, id)
        ON DELETE CASCADE ON UPDATE CASCADE
);

-- One row per (schedule, prompt, engine, slot). Inserting it is the claim that
-- entitles a dispatcher to make the provider call for that cell.
CREATE TABLE scheduled_run_slots (
    id            UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    org_id        UUID NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    project_id    UUID NOT NULL,
    schedule_id   UUID NOT NULL,
    prompt_id     UUID NOT NULL,
    engine        TEXT NOT NULL,
    slot_ts       TIMESTAMPTZ NOT NULL,
    prompt_run_id UUID NULL REFERENCES prompt_runs(id) ON DELETE SET NULL,
    status        TEXT NOT NULL,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (schedule_id, prompt_id, engine, slot_ts),
    FOREIGN KEY (org_id, project_id) REFERENCES projects(org_id, id)
        ON DELETE CASCADE ON UPDATE CASCADE,
    FOREIGN KEY (org_id, schedule_id) REFERENCES schedules(org_id, id)
        ON DELETE CASCADE ON UPDATE CASCADE,
    -- A project rename re-keys prompt ids, hence ON UPDATE CASCADE.
    FOREIGN KEY (org_id, prompt_id) REFERENCES prompts(org_id, id)
        ON DELETE CASCADE ON UPDATE CASCADE,
    FOREIGN KEY (org_id, prompt_run_id) REFERENCES prompt_runs(org_id, id)
        ON DELETE SET NULL (prompt_run_id) ON UPDATE CASCADE
);

CREATE INDEX scheduled_run_slots_prompt_idx ON scheduled_run_slots (prompt_id);
CREATE INDEX scheduled_run_slots_run_idx ON scheduled_run_slots (prompt_run_id);
CREATE INDEX scheduled_run_slots_project_idx ON scheduled_run_slots (project_id, slot_ts);

-- Parent guards (see 20261229033000). The triggers are named apart from
-- zz_tenant_org_guard_*, which mark the tables whose org_id has a default.
DO $$
DECLARE
    spec TEXT[];
BEGIN
    FOREACH spec SLICE 1 IN ARRAY ARRAY[
        ['prompt_bulk_imports', 'project_id', 'projects'],
        ['scheduled_run_slots', 'project_id', 'projects'],
        ['scheduled_run_slots', 'schedule_id', 'schedules'],
        ['scheduled_run_slots', 'prompt_id', 'prompts'],
        ['scheduled_run_slots', 'prompt_run_id', 'prompt_runs']
    ] LOOP
        EXECUTE format(
            'CREATE TRIGGER %I AFTER INSERT ON %I FOR EACH ROW
             EXECUTE FUNCTION tenant_org_parent_guard(%L, %L)',
            'zz_tenant_parent_guard_' || spec[2] || '_insert', spec[1], spec[2], spec[3]
        );
        EXECUTE format(
            'CREATE TRIGGER %I AFTER UPDATE ON %I FOR EACH ROW
             WHEN (OLD.org_id IS DISTINCT FROM NEW.org_id OR OLD.%I IS DISTINCT FROM NEW.%I)
             EXECUTE FUNCTION tenant_org_parent_guard(%L, %L)',
            'zz_tenant_parent_guard_' || spec[2] || '_update', spec[1], spec[2], spec[2],
            spec[2], spec[3]
        );
    END LOOP;
END $$;

ALTER TABLE prompt_bulk_imports ENABLE ROW LEVEL SECURITY;
ALTER TABLE prompt_bulk_imports FORCE ROW LEVEL SECURITY;
CREATE POLICY rls_org_prompt_bulk_imports ON prompt_bulk_imports FOR ALL
    USING (org_id = NULLIF(current_setting('app.org', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('app.org', true), '')::uuid);

ALTER TABLE scheduled_run_slots ENABLE ROW LEVEL SECURITY;
ALTER TABLE scheduled_run_slots FORCE ROW LEVEL SECURITY;
CREATE POLICY rls_org_scheduled_run_slots ON scheduled_run_slots FOR ALL
    USING (org_id = NULLIF(current_setting('app.org', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('app.org', true), '')::uuid);

REVOKE ALL ON prompt_bulk_imports, scheduled_run_slots FROM PUBLIC;
