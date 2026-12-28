-- Story 66.1 — WorkOS AuthKit identity mapping. Forward-only.
--
-- No role, grant or SECURITY DEFINER object is added. The row-level-security
-- policies of 20260617220000 are changed only to read an empty app.org as
-- unset.

ALTER TABLE operators     ADD COLUMN workos_user_id TEXT UNIQUE;
ALTER TABLE organizations ADD COLUMN workos_org_id  TEXT UNIQUE;

-- Organizations an operator belongs to, for a token that names none.
--
-- SECURITY INVOKER (the default): operator_org_roles stays under FORCE row
-- security, so the function visits one organization at a time with a
-- transaction-local app.org and restores the previous value before returning.
CREATE FUNCTION operator_member_orgs(p_operator UUID)
RETURNS TABLE (org_id UUID)
LANGUAGE plpgsql
AS $$
DECLARE
    candidate UUID;
    previous  TEXT := COALESCE(current_setting('app.org', true), '');
BEGIN
    FOR candidate IN SELECT o.id FROM organizations o LOOP
        PERFORM set_config('app.org', candidate::text, true);
        RETURN QUERY
            SELECT r.org_id FROM operator_org_roles r
            WHERE r.org_id = candidate AND r.operator_id = p_operator;
    END LOOP;
    PERFORM set_config('app.org', previous, true);
END
$$;

-- An INSERT that omits org_id inside a tenant-scoped transaction belongs to
-- that tenant, not to the default organization. With app.org unset (self-host)
-- the result is the default organization, as before.
CREATE OR REPLACE FUNCTION default_org_id() RETURNS UUID
    LANGUAGE SQL STABLE
AS $$
    SELECT COALESCE(
        NULLIF(current_setting('app.org', true), '')::uuid,
        (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1)
    )
$$;

-- After a transaction-local set_config ends, a pooled connection reports
-- app.org as '' rather than NULL. NULLIF makes an unscoped statement match no
-- rows instead of failing the uuid cast.
DO $$
DECLARE
    t TEXT;
    predicate CONSTANT TEXT :=
        'org_id = NULLIF(current_setting(''app.org'', true), '''')::uuid';
    tenant_tables TEXT[] := ARRAY[
        'projects',
        'prompts',
        'prompt_runs',
        'mentions',
        'citations',
        'api_keys',
        'webhooks',
        'webhook_deliveries',
        'notification_targets',
        'schedules',
        'schedule_ticks',
        'recommendations',
        'audit_runs',
        'anonymous_contributions',
        'benchmark_consent',
        'contributions',
        'alert_rules',
        'plugin_installs'
    ];
BEGIN
    FOREACH t IN ARRAY tenant_tables LOOP
        EXECUTE format('ALTER POLICY %I ON %I USING (%s)', 'rls_org_' || t, t, predicate);
        EXECUTE format(
            'ALTER POLICY %I ON %I WITH CHECK (%s)', 'rls_org_insert_' || t, t, predicate
        );
    END LOOP;
END $$;

-- The organization and project of an active API key, found before any tenant
-- is known. SECURITY INVOKER, like operator_member_orgs: api_keys stays under
-- FORCE row security, so one organization is visited at a time and the
-- previous app.org is restored before returning.
CREATE FUNCTION lookup_api_key_by_hash(p_hash TEXT)
RETURNS TABLE (org_id UUID, project_id UUID)
LANGUAGE plpgsql
AS $$
DECLARE
    candidate UUID;
    previous  TEXT := COALESCE(current_setting('app.org', true), '');
BEGIN
    FOR candidate IN SELECT o.id FROM organizations o LOOP
        PERFORM set_config('app.org', candidate::text, true);
        RETURN QUERY
            SELECT k.org_id, k.project_id FROM api_keys k
            WHERE k.org_id = candidate
              AND k.sha256_hash = p_hash
              AND k.revoked_at IS NULL;
        EXIT WHEN FOUND;
    END LOOP;
    PERFORM set_config('app.org', previous, true);
END
$$;

-- Upgrade every remaining public-schema RLS policy that casts
-- current_setting('app.org', true) without NULLIF so pooled connections
-- whose previous SET LOCAL transaction left app.org = '' always fail closed
-- (0 rows) instead of raising a UUID cast error.
DO $$
DECLARE
    rec RECORD;
    new_qual TEXT;
    new_check TEXT;
    stmt TEXT;
BEGIN
    FOR rec IN
        SELECT schemaname, tablename, policyname, qual, with_check
        FROM pg_policies
        WHERE schemaname = 'public'
          AND (
              (qual IS NOT NULL AND qual LIKE '%app.org%' AND qual NOT LIKE '%NULLIF%')
              OR (with_check IS NOT NULL AND with_check LIKE '%app.org%' AND with_check NOT LIKE '%NULLIF%')
          )
    LOOP
        stmt := format('ALTER POLICY %I ON %I.%I', rec.policyname, rec.schemaname, rec.tablename);
        IF rec.qual IS NOT NULL THEN
            new_qual := replace(
                rec.qual,
                $p$(current_setting('app.org'::text, true))::uuid$p$,
                $p$(NULLIF(current_setting('app.org'::text, true), ''))::uuid$p$
            );
            stmt := stmt || format(' USING (%s)', new_qual);
        END IF;
        IF rec.with_check IS NOT NULL THEN
            new_check := replace(
                rec.with_check,
                $p$(current_setting('app.org'::text, true))::uuid$p$,
                $p$(NULLIF(current_setting('app.org'::text, true), ''))::uuid$p$
            );
            stmt := stmt || format(' WITH CHECK (%s)', new_check);
        END IF;
        EXECUTE stmt;
    END LOOP;
END $$;
