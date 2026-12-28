-- Story 66.1 — WorkOS AuthKit identity mapping. Forward-only.
--
-- No row-level-security policy, role, grant or SECURITY DEFINER object is
-- added or changed.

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
