-- Story 70.5 — what the API has to know at boot, across organizations.
--
-- A role subject to row security sees one organization at a time, so the
-- boot-time bind guard and brand overlay would only see the default
-- organization. Both functions are SECURITY INVOKER, like
-- discover_background_work: row security stays in force, one organization is
-- visited at a time with a transaction-local app.org, and the previous value is
-- restored. SECURITY DEFINER is not an option here: tenant tables use FORCE ROW
-- LEVEL SECURITY, which also binds an owner that is NOSUPERUSER NOBYPASSRLS, so
-- a definer function owned by the migration role sees no other organization.
--
-- They return a count and the brand columns of a sole active project. No key
-- hash, prefix or name is returned.

-- Non-revoked API keys of p_project across all organizations. With NULL, the
-- non-revoked keys of every project (a multi-tenant boot with no configured
-- project).
CREATE FUNCTION public.boot_active_api_key_count(p_project UUID DEFAULT NULL)
RETURNS BIGINT
LANGUAGE plpgsql
SET search_path = pg_catalog, public
AS $$
DECLARE
    candidate UUID;
    subtotal  BIGINT;
    total     BIGINT := 0;
    previous  TEXT := COALESCE(current_setting('app.org', true), '');
BEGIN
    FOR candidate IN SELECT o.id FROM public.organizations o LOOP
        PERFORM set_config('app.org', candidate::text, true);
        SELECT count(*) INTO subtotal FROM public.api_keys k
         WHERE k.org_id = candidate
           AND (p_project IS NULL OR k.project_id = p_project)
           AND k.revoked_at IS NULL;
        total := total + subtotal;
    END LOOP;
    PERFORM set_config('app.org', previous, true);
    RETURN total;
EXCEPTION WHEN OTHERS THEN
    PERFORM set_config('app.org', previous, true);
    RAISE;
END
$$;

-- The same answer as ProjectRepo::get_single_brand, across all organizations:
-- the sole non-archived project, or no row when there are none or several.
CREATE FUNCTION public.boot_single_brand()
RETURNS TABLE (id UUID, name TEXT, variants TEXT[], competitors JSONB, site_url TEXT)
LANGUAGE plpgsql
SET search_path = pg_catalog, public
AS $$
#variable_conflict use_column
DECLARE
    candidate UUID;
    project   RECORD;
    sole      RECORD;
    matches   INTEGER := 0;
    previous  TEXT := COALESCE(current_setting('app.org', true), '');
BEGIN
    FOR candidate IN SELECT o.id FROM public.organizations o LOOP
        PERFORM set_config('app.org', candidate::text, true);
        FOR project IN
            SELECT p.id, p.name, p.variants, p.competitors, p.site_url
              FROM public.projects p
             WHERE p.org_id = candidate AND p.archived_at IS NULL
             LIMIT 2
        LOOP
            matches := matches + 1;
            sole := project;
        END LOOP;
        EXIT WHEN matches > 1;
    END LOOP;
    PERFORM set_config('app.org', previous, true);
    IF matches = 1 THEN
        RETURN QUERY SELECT sole.id, sole.name, sole.variants, sole.competitors, sole.site_url;
    END IF;
EXCEPTION WHEN OTHERS THEN
    PERFORM set_config('app.org', previous, true);
    RAISE;
END
$$;

REVOKE EXECUTE ON FUNCTION public.boot_active_api_key_count(UUID) FROM PUBLIC;
REVOKE EXECUTE ON FUNCTION public.boot_single_brand() FROM PUBLIC;

-- Grant only the runtime roles: those that read the tables involved and hold the
-- runtime writes that 20261229035000 looks for. A read-only role receives
-- nothing. A runtime role created after this migration is granted by the
-- provisioning step in docs/runbooks/workos-legacy-auth-migration.md, section 1.1.
DO $$
DECLARE
    runtime_role TEXT;
BEGIN
    FOR runtime_role IN
        SELECT r.rolname FROM pg_roles r
        WHERE NOT r.rolsuper
          AND r.rolname NOT LIKE 'pg\_%'
          AND has_table_privilege(r.oid, 'public.organizations', 'SELECT')
          AND has_table_privilege(r.oid, 'public.projects', 'SELECT')
          AND has_table_privilege(r.oid, 'public.api_keys', 'SELECT')
          AND has_table_privilege(r.oid, 'public.stripe_customer_orgs', 'INSERT')
          AND has_table_privilege(r.oid, 'public.stripe_payment_dedup', 'INSERT')
          AND has_table_privilege(r.oid, 'public.org_entitlements', 'UPDATE')
          AND has_table_privilege(r.oid, 'public.credit_ledger', 'INSERT')
    LOOP
        EXECUTE format(
            'GRANT EXECUTE ON FUNCTION public.boot_active_api_key_count(UUID) TO %I',
            runtime_role
        );
        EXECUTE format(
            'GRANT EXECUTE ON FUNCTION public.boot_single_brand() TO %I',
            runtime_role
        );
    END LOOP;
END $$;
