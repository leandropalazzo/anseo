-- Story 70.5 — grants of the restricted runtime database role.
--
--   psql "$MIGRATION_DATABASE_URL" -X -v ON_ERROR_STOP=1 -v runtime_role=anseo_app \
--        -f scripts/provision-restricted-role.sql
--
-- Run as the migration role, which owns the tables. The runtime role must
-- already exist. Run it after the migrations, whenever the role was created,
-- and again after every later migration: the default privileges below also give
-- the role writes on views and on a new migration ledger, and only a run after
-- the migrations takes those away. It may also run on an empty database, before
-- the migrations. Every run ends in the same state.
--
-- This file is the only copy of these grants. The runbook
-- (docs/runbooks/workos-legacy-auth-migration.md, section 1.1), the harness
-- (scripts/test-restricted-role.sh) and the tests all run it.

\set ON_ERROR_STOP on
\if :{?runtime_role}
\else
  \set runtime_role anseo_app
\endif

BEGIN;
-- psql variables are not expanded inside DO blocks.
SELECT set_config('anseo.provision_role', :'runtime_role', true) AS runtime_role;

GRANT USAGE ON SCHEMA public TO :"runtime_role";
-- "ALL TABLES" includes views and the migration ledger: SELECT only.
GRANT SELECT ON ALL TABLES IN SCHEMA public TO :"runtime_role";
GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO :"runtime_role";

-- Objects that later migrations create.
ALTER DEFAULT PRIVILEGES IN SCHEMA public
    GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO :"runtime_role";
ALTER DEFAULT PRIVILEGES IN SCHEMA public
    GRANT USAGE, SELECT ON SEQUENCES TO :"runtime_role";

DO $$
DECLARE
    rt        TEXT := current_setting('anseo.provision_role');
    relation  RECORD;
    signature TEXT;
BEGIN
    -- Writes on base tables. None on views or on the migration ledger.
    FOR relation IN
        SELECT c.oid::regclass AS name,
               c.relkind IN ('r', 'p') AND c.relname <> '_sqlx_migrations' AS writable
          FROM pg_class c
         WHERE c.relnamespace = 'public'::regnamespace AND c.relkind IN ('r', 'p', 'v', 'm')
    LOOP
        IF relation.writable THEN
            EXECUTE format('GRANT INSERT, UPDATE, DELETE ON %s TO %I', relation.name, rt);
        ELSE
            EXECUTE format('REVOKE INSERT, UPDATE, DELETE, TRUNCATE ON %s FROM %I',
                           relation.name, rt);
        END IF;
    END LOOP;

    -- Lookups that run before any tenant is known. The migrations revoke them
    -- from PUBLIC and grant them to the runtime roles that exist at that time.
    -- Never grant them to a read-only or analytics role.
    FOREACH signature IN ARRAY ARRAY[
        'public.resolve_org_by_stripe_customer(text)',
        'public.boot_active_api_key_count(uuid)',
        'public.boot_single_brand()'
    ] LOOP
        IF to_regprocedure(signature) IS NOT NULL THEN
            EXECUTE format('GRANT EXECUTE ON FUNCTION %s TO %I', signature, rt);
        END IF;
    END LOOP;
END $$;
COMMIT;
\echo restricted role grants: applied
