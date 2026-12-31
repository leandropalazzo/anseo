-- Story 70.5 — tenant views run with the caller's rights.
--
-- A plain view runs with its owner's rights, so it can bypass the runtime
-- role's row security. security_invoker makes both views apply the caller's
-- policies. The views are read-only surfaces, so write privileges are removed
-- from every non-superuser role (read from the catalog; no role name is
-- assumed). SELECT stays.
--
-- The runtime role's default privileges also apply to views created later, so
-- scripts/provision-restricted-role.sql and then
-- scripts/check-restricted-role-readiness.sh have to run after every later
-- migration.

ALTER VIEW public.brands SET (security_invoker = true);
ALTER VIEW public.brand_cost_summary SET (security_invoker = true);

REVOKE INSERT, UPDATE, DELETE, TRUNCATE ON public.brands, public.brand_cost_summary FROM PUBLIC;

DO $$
DECLARE
    view_name    TEXT;
    runtime_role TEXT;
BEGIN
    FOREACH view_name IN ARRAY ARRAY['public.brands', 'public.brand_cost_summary'] LOOP
        FOR runtime_role IN
            SELECT r.rolname FROM pg_roles r
            WHERE NOT r.rolsuper
              AND r.rolname NOT LIKE 'pg\_%'
              AND (has_table_privilege(r.oid, view_name, 'INSERT, UPDATE, DELETE, TRUNCATE')
                   OR has_any_column_privilege(r.oid, view_name, 'INSERT, UPDATE'))
        LOOP
            -- A table-level REVOKE also removes the column-level grants.
            EXECUTE format(
                'REVOKE INSERT, UPDATE, DELETE, TRUNCATE ON %s FROM %I',
                view_name, runtime_role
            );
        END LOOP;
    END LOOP;
END $$;
