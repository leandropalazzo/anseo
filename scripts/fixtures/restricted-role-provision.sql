-- Grants of the 66.5 runbook, section 3.5, plus the function grants a role
-- created after the migrations needs. Run as the migration role. Replace
-- __ROLE__ with the runtime role name; the role must already exist.

GRANT USAGE ON SCHEMA public TO __ROLE__;
-- "ALL TABLES" includes views: SELECT there, writes on base tables only.
GRANT SELECT ON ALL TABLES IN SCHEMA public TO __ROLE__;
DO $$
DECLARE
    base_table REGCLASS;
BEGIN
    FOR base_table IN
        SELECT c.oid::regclass FROM pg_class c
         WHERE c.relnamespace = 'public'::regnamespace AND c.relkind IN ('r', 'p')
    LOOP
        EXECUTE format('GRANT INSERT, UPDATE, DELETE ON %s TO __ROLE__', base_table);
    END LOOP;
END $$;
GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO __ROLE__;

ALTER DEFAULT PRIVILEGES IN SCHEMA public
    GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO __ROLE__;
ALTER DEFAULT PRIVILEGES IN SCHEMA public
    GRANT USAGE, SELECT ON SEQUENCES TO __ROLE__;

REVOKE INSERT, UPDATE, DELETE ON _sqlx_migrations FROM __ROLE__;

REVOKE EXECUTE ON FUNCTION public.resolve_org_by_stripe_customer(TEXT) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION public.resolve_org_by_stripe_customer(TEXT) TO __ROLE__;
GRANT EXECUTE ON FUNCTION public.boot_active_api_key_count(UUID) TO __ROLE__;
GRANT EXECUTE ON FUNCTION public.boot_single_brand() TO __ROLE__;
