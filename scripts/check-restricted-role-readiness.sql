-- Story 70.5 — go-live check for the restricted runtime database role.
-- Extends the 66.5 runbook's views-check.sql (6.3). Read-only.
--
--   psql -X -v ON_ERROR_STOP=1 -v runtime_role=anseo_app \
--        -f scripts/check-restricted-role-readiness.sql
--
-- Exits non-zero with "check failed: <name>". Run it after the migrations, after
-- every later migration, and after any rollback or restore.

\set ON_ERROR_STOP on
\if :{?runtime_role}
\else
  \set runtime_role anseo_app
\endif

BEGIN TRANSACTION READ ONLY;
SET LOCAL search_path = pg_catalog, public;
-- psql variables are not expanded inside DO blocks.
SELECT set_config('anseo.check_role', :'runtime_role', true) AS runtime_role;

-- The role exists.
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = current_setting('anseo.check_role')) THEN
        RAISE EXCEPTION 'check failed: runtime_role_exists: role "%" does not exist',
            current_setting('anseo.check_role');
    END IF;
END $$;

-- Neither the role nor any role it can switch to is a superuser or has BYPASSRLS.
DO $$
DECLARE
    rt     TEXT := current_setting('anseo.check_role');
    unsafe TEXT;
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = rt AND (rolsuper OR rolbypassrls)) THEN
        RAISE EXCEPTION 'check failed: runtime_role_attributes: "%" is SUPERUSER or BYPASSRLS', rt;
    END IF;
    SELECT string_agg(r.rolname, ', ' ORDER BY r.rolname) INTO unsafe
      FROM pg_roles r
     WHERE (r.rolsuper OR r.rolbypassrls) AND pg_has_role(rt, r.oid, 'MEMBER');
    IF unsafe IS NOT NULL THEN
        RAISE EXCEPTION 'check failed: runtime_role_membership: "%" is a member of %', rt, unsafe;
    END IF;
END $$;

-- It owns nothing in public and cannot create there.
DO $$
DECLARE
    rt    TEXT := current_setting('anseo.check_role');
    owned TEXT;
BEGIN
    SELECT string_agg(o.name, ', ' ORDER BY o.name) INTO owned
      FROM (
          SELECT c.oid::regclass::text AS name, c.relowner AS owner
            FROM pg_class c WHERE c.relnamespace = 'public'::regnamespace
          UNION ALL
          SELECT p.oid::regprocedure::text, p.proowner
            FROM pg_proc p WHERE p.pronamespace = 'public'::regnamespace
          UNION ALL
          SELECT t.oid::regtype::text, t.typowner
            FROM pg_type t WHERE t.typnamespace = 'public'::regnamespace
          UNION ALL
          SELECT 'schema public', n.nspowner
            FROM pg_namespace n WHERE n.nspname = 'public'
      ) o
     WHERE pg_has_role(rt, o.owner, 'MEMBER');
    IF owned IS NOT NULL THEN
        RAISE EXCEPTION 'check failed: runtime_role_owns_nothing: "%" owns %', rt, left(owned, 500);
    END IF;
    IF EXISTS (SELECT 1 FROM pg_roles r
                WHERE pg_has_role(rt, r.oid, 'MEMBER')
                  AND has_schema_privilege(r.oid, 'public', 'CREATE')) THEN
        RAISE EXCEPTION 'check failed: runtime_role_no_schema_create: "%" has CREATE on public', rt;
    END IF;
END $$;

-- Both tenant views exist and run with the caller's rights.
DO $$
DECLARE
    view_name TEXT;
BEGIN
    FOREACH view_name IN ARRAY ARRAY['public.brands', 'public.brand_cost_summary'] LOOP
        IF NOT EXISTS (
            SELECT 1 FROM pg_class c
             WHERE c.oid = to_regclass(view_name) AND c.relkind = 'v'
               AND COALESCE((SELECT o.option_value::boolean
                               FROM pg_options_to_table(c.reloptions) o
                              WHERE o.option_name = 'security_invoker'), false)
        ) THEN
            RAISE EXCEPTION 'check failed: tenant_views_security_invoker: % is missing or lacks security_invoker', view_name;
        END IF;
    END LOOP;
END $$;

-- Every other view over tenant data, directly or through other views, does too.
-- A materialized view cannot, so one over tenant data always fails.
DO $$
DECLARE
    unsafe TEXT;
BEGIN
    WITH RECURSIVE reads (view_oid, rel_oid) AS (
        SELECT c.oid, c.oid FROM pg_class c
         WHERE c.relnamespace = 'public'::regnamespace AND c.relkind IN ('v', 'm')
        UNION
        SELECT r.view_oid, d.refobjid
          FROM reads r
          JOIN pg_rewrite w ON w.ev_class = r.rel_oid
          JOIN pg_depend d ON d.classid = 'pg_rewrite'::regclass AND d.objid = w.oid
                          AND d.refclassid = 'pg_class'::regclass AND d.refobjid <> r.rel_oid
    ),
    tenant_tables AS (
        SELECT c.oid FROM pg_class c
         WHERE c.relkind IN ('r', 'p', 'f')
           AND (c.relrowsecurity
                OR EXISTS (SELECT 1 FROM pg_attribute a
                            WHERE a.attrelid = c.oid AND NOT a.attisdropped
                              AND a.attname IN ('org_id', 'organization_id', 'tenant_id')))
           AND c.relnamespace NOT IN ('pg_catalog'::regnamespace,
                                      'information_schema'::regnamespace)
    )
    SELECT string_agg(DISTINCT r.view_oid::regclass::text, ', ') INTO unsafe
      FROM reads r
     WHERE EXISTS (SELECT 1 FROM reads t
                    WHERE t.view_oid = r.view_oid AND t.rel_oid IN (SELECT oid FROM tenant_tables))
       AND EXISTS (SELECT 1 FROM pg_class c
                    WHERE c.oid = r.rel_oid
                      AND (c.relkind = 'm'
                           OR (c.relkind = 'v'
                               AND NOT COALESCE((SELECT o.option_value::boolean
                                                   FROM pg_options_to_table(c.reloptions) o
                                                  WHERE o.option_name = 'security_invoker'), false))));
    IF unsafe IS NOT NULL THEN
        RAISE EXCEPTION 'check failed: all_tenant_views_security_invoker: %', unsafe;
    END IF;
END $$;

-- The role reads both tenant views and writes no view, not even one column,
-- directly or through any role it is a member of.
DO $$
DECLARE
    rt       TEXT := current_setting('anseo.check_role');
    writable TEXT;
BEGIN
    IF NOT (has_table_privilege(rt, 'public.brands', 'SELECT')
            AND has_table_privilege(rt, 'public.brand_cost_summary', 'SELECT')) THEN
        RAISE EXCEPTION 'check failed: runtime_role_reads_views: "%" cannot SELECT both tenant views', rt;
    END IF;
    SELECT string_agg(DISTINCT c.oid::regclass::text, ', ') INTO writable
      FROM pg_class c, pg_roles r
     WHERE c.relnamespace = 'public'::regnamespace AND c.relkind IN ('v', 'm')
       AND pg_has_role(rt, r.oid, 'MEMBER')
       AND (has_table_privilege(r.oid, c.oid, 'INSERT, UPDATE, DELETE, TRUNCATE')
            OR has_any_column_privilege(r.oid, c.oid, 'INSERT, UPDATE'));
    IF writable IS NOT NULL THEN
        RAISE EXCEPTION 'check failed: runtime_role_no_view_writes: "%" can write %', rt, writable;
    END IF;
END $$;

-- PUBLIC cannot run the cross-organization functions; the role can.
DO $$
DECLARE
    rt        TEXT := current_setting('anseo.check_role');
    signature TEXT;
    fn        OID;
BEGIN
    FOREACH signature IN ARRAY ARRAY[
        'public.boot_active_api_key_count(uuid)',
        'public.boot_single_brand()',
        'public.resolve_org_by_stripe_customer(text)'
    ] LOOP
        fn := to_regprocedure(signature);
        IF fn IS NULL THEN
            RAISE EXCEPTION 'check failed: function_exists: %', signature;
        END IF;
        IF EXISTS (SELECT 1 FROM pg_proc p,
                          aclexplode(COALESCE(p.proacl, acldefault('f', p.proowner))) a
                    WHERE p.oid = fn AND a.grantee = 0 AND a.privilege_type = 'EXECUTE') THEN
            RAISE EXCEPTION 'check failed: public_no_execute: PUBLIC can execute %', signature;
        END IF;
        IF NOT has_function_privilege(rt, fn, 'EXECUTE') THEN
            RAISE EXCEPTION 'check failed: runtime_role_execute: "%" cannot execute %', rt, signature;
        END IF;
    END LOOP;
END $$;

-- The role only reads the migration ledger.
DO $$
DECLARE
    rt TEXT := current_setting('anseo.check_role');
BEGIN
    IF to_regclass('public._sqlx_migrations') IS NULL THEN
        RAISE EXCEPTION 'check failed: migration_ledger_exists: public._sqlx_migrations is missing';
    END IF;
    IF EXISTS (SELECT 1 FROM pg_roles r
                WHERE pg_has_role(rt, r.oid, 'MEMBER')
                  AND (has_table_privilege(r.oid, 'public._sqlx_migrations',
                                           'INSERT, UPDATE, DELETE, TRUNCATE')
                       OR has_any_column_privilege(r.oid, 'public._sqlx_migrations',
                                                   'INSERT, UPDATE'))) THEN
        RAISE EXCEPTION 'check failed: runtime_role_no_ledger_writes: "%" can write _sqlx_migrations', rt;
    END IF;
END $$;

-- The runbook 6.3 result, for the record. It is t once the checks above passed.
SELECT count(*) = 2 AND bool_and(invoker AND can_read AND NOT can_write) AS views_ok
  FROM (
      SELECT COALESCE((SELECT o.option_value::boolean FROM pg_options_to_table(c.reloptions) o
                        WHERE o.option_name = 'security_invoker'), false) AS invoker,
             has_table_privilege(:'runtime_role', c.oid, 'SELECT') AS can_read,
             has_table_privilege(:'runtime_role', c.oid, 'INSERT, UPDATE, DELETE, TRUNCATE')
               OR has_any_column_privilege(:'runtime_role', c.oid, 'INSERT, UPDATE') AS can_write
        FROM pg_class c
       WHERE c.oid IN (to_regclass('public.brands'), to_regclass('public.brand_cost_summary'))
  ) v;

ROLLBACK;
\echo restricted role readiness: PASS
