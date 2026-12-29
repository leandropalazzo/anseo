-- Story 70.2 — resolve_org_by_stripe_customer is SECURITY DEFINER and kept the
-- default PUBLIC EXECUTE. Revoke it and grant only the roles that can write
-- what the Stripe webhook writes. No role name is assumed: roles are read from
-- the catalog. A read-only role receives nothing. A runtime role created after
-- this migration is granted by the provisioning steps in
-- docs/runbooks/workos-legacy-auth-migration.md, section 1.1.

REVOKE EXECUTE ON FUNCTION resolve_org_by_stripe_customer(TEXT) FROM PUBLIC;

DO $$
DECLARE
    runtime_role TEXT;
BEGIN
    FOR runtime_role IN
        SELECT r.rolname FROM pg_roles r
        WHERE NOT r.rolsuper
          AND r.rolname NOT LIKE 'pg\_%'
          AND has_table_privilege(r.oid, 'public.stripe_customer_orgs', 'INSERT')
          AND has_table_privilege(r.oid, 'public.stripe_payment_dedup', 'INSERT')
          AND has_table_privilege(r.oid, 'public.org_entitlements', 'UPDATE')
          AND has_table_privilege(r.oid, 'public.credit_ledger', 'INSERT')
    LOOP
        EXECUTE format(
            'GRANT EXECUTE ON FUNCTION public.resolve_org_by_stripe_customer(TEXT) TO %I',
            runtime_role
        );
    END LOOP;
END $$;
