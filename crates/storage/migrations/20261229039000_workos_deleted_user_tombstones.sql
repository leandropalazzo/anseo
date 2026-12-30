-- Story 66.6 — tombstones for WorkOS users deleted before they were mapped to
-- an operator. Forward-only.
--
-- A user.deleted event for a WorkOS user id that has no operator yet leaves no
-- operator row to deactivate. Without a record, a still-valid access token
-- could provision a workspace for the deleted user afterwards. The row is the
-- record: provisioning checks it under the per-user advisory lock and refuses.
--
-- The table is keyed by the WorkOS user id and has no organization, so it is
-- not tenant scoped.

CREATE TABLE workos_deleted_users (
    workos_user_id TEXT        PRIMARY KEY,
    deleted_at     TIMESTAMPTZ NOT NULL DEFAULT now()
);

REVOKE ALL ON workos_deleted_users FROM PUBLIC;

-- Least privilege for runtime roles that exist already: roles that can create
-- operators read the tombstones, and roles that deactivate operators record
-- them. A runtime role created later is covered by the grants in
-- docs/runbooks/workos-legacy-auth-migration.md, section 1.1.
DO $$
DECLARE
    runtime_role TEXT;
BEGIN
    FOR runtime_role IN
        SELECT r.rolname FROM pg_roles r
        WHERE NOT r.rolsuper
          AND r.rolname NOT LIKE 'pg\_%'
          AND (has_table_privilege(r.oid, 'public.operators', 'INSERT')
               OR has_table_privilege(r.oid, 'public.operators', 'UPDATE'))
    LOOP
        EXECUTE format('GRANT SELECT ON public.workos_deleted_users TO %I', runtime_role);
        IF has_table_privilege(runtime_role, 'public.operators', 'UPDATE') THEN
            EXECUTE format('GRANT INSERT ON public.workos_deleted_users TO %I', runtime_role);
        END IF;
    END LOOP;
END $$;
