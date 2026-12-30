-- Story 66.6 — self-serve workspace provisioning for WorkOS sign-ups. Forward-only.
--
-- One row per self-created workspace, written in the transaction that creates
-- it. It is both the record that a WorkOS user has used self-serve creation
-- (UNIQUE workos_user_id) and the `workspace.provisioned` outbox event the
-- Story 66.3 welcome email consumes (UNIQUE org_id: one event per workspace).
--
-- The table is tenant scoped like every table with an org_id: a consumer visits
-- one organization at a time with a transaction-local app.org.

CREATE TABLE workspace_provisioning_events (
    id             UUID        PRIMARY KEY DEFAULT gen_random_uuid(),
    org_id         UUID        NOT NULL UNIQUE REFERENCES organizations (id) ON DELETE CASCADE,
    operator_id    UUID        NOT NULL REFERENCES operators (id) ON DELETE CASCADE,
    workos_user_id TEXT        NOT NULL UNIQUE,
    event_type     TEXT        NOT NULL CHECK (event_type = 'workspace.provisioned'),
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    consumed_at    TIMESTAMPTZ NULL
);

ALTER TABLE workspace_provisioning_events ENABLE ROW LEVEL SECURITY;
ALTER TABLE workspace_provisioning_events FORCE ROW LEVEL SECURITY;
CREATE POLICY rls_org_workspace_provisioning_events ON workspace_provisioning_events
    FOR ALL
    USING (org_id = NULLIF(current_setting('app.org', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('app.org', true), '')::uuid);

REVOKE ALL ON workspace_provisioning_events FROM PUBLIC;

-- Least privilege for runtime roles that exist already: only roles that can
-- create the organization and membership this row records. UPDATE is for the
-- consumer's consumed_at. A runtime role created later is covered by the grants
-- in docs/runbooks/workos-legacy-auth-migration.md, section 1.1.
DO $$
DECLARE
    runtime_role TEXT;
BEGIN
    FOR runtime_role IN
        SELECT r.rolname FROM pg_roles r
        WHERE NOT r.rolsuper
          AND r.rolname NOT LIKE 'pg\_%'
          AND has_table_privilege(r.oid, 'public.organizations', 'INSERT')
          AND has_table_privilege(r.oid, 'public.operator_org_roles', 'INSERT')
    LOOP
        EXECUTE format(
            'GRANT SELECT, INSERT, UPDATE ON public.workspace_provisioning_events TO %I',
            runtime_role
        );
    END LOOP;
END $$;
