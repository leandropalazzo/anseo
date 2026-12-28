-- Story 69.4: read-only analytics roles (see docs/role-spec.md).
--
-- REVIEWED SPECIFICATION. NOT a migration. MUST NOT be executed against any
-- shared or production database without Leandro's explicit approval. The only
-- sanctioned execution today is on a local throwaway database by
-- scripts/verify_local.py.
--
-- Prerequisites: analytics_src_views.sql applied and `dbt build` completed.
-- Run as a superuser, or as a non-superuser with CREATEROLE that owns the
-- operational tables, the analytics_* schemas and every relation in them, and
-- is the dbt role (or a member of it). scripts/verify_local.py tests the
-- non-superuser path:
--   psql -v ON_ERROR_STOP=1 -v ro_password="$ANSEO_ANALYTICS_RO_PASSWORD" \
--        -v dbt_role="$ANSEO_ANALYTICS_DB_USER" -f create_analytics_ro_role.sql
-- No password is stored in this file. Fails if the roles already exist.

\set ON_ERROR_STOP on

BEGIN;

-- ---------------------------------------------------------------------------
-- 1. View owner: cannot log in, cannot bypass RLS, holds column grants only.
-- ---------------------------------------------------------------------------
CREATE ROLE anseo_analytics_owner
    NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS NOINHERIT;

GRANT USAGE ON SCHEMA public TO anseo_analytics_owner;

GRANT SELECT (id, created_at, state, slug) ON public.organizations TO anseo_analytics_owner;
GRANT SELECT (org_id, plan, seat_count, billing_interval, cancel_at_period_end,
              dunning_state, current_period_end, trial_end, monthly_allowance_qcr,
              stripe_subscription_id, created_at, synced_at)
    ON public.org_entitlements TO anseo_analytics_owner;
GRANT SELECT (id, created_at, email_verified_at, deactivated_at)
    ON public.operators TO anseo_analytics_owner;
GRANT SELECT (operator_id, org_id, role, granted_at)
    ON public.operator_org_roles TO anseo_analytics_owner;
GRANT SELECT (id, org_id, overall_score, pages_crawled, gate_passed, created_at)
    ON public.audit_runs TO anseo_analytics_owner;
GRANT SELECT (id, org_id, provider, provider_model_version, status, created_at)
    ON public.prompt_runs TO anseo_analytics_owner;
GRANT SELECT (id, org_id, delta_qcr, bucket, reason, ref_id, engine_tier,
              topup_allocation_id, created_at)
    ON public.credit_ledger TO anseo_analytics_owner;
GRANT SELECT (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at, updated_at)
    ON public.org_credit_balances TO anseo_analytics_owner;
GRANT SELECT (id, org_id, sku, credits_qcr, created_at)
    ON public.topup_allocations TO anseo_analytics_owner;
GRANT SELECT (org_id, purchase_type, processed_at, payment_key)
    ON public.stripe_payment_dedup TO anseo_analytics_owner;
GRANT SELECT (event_type, processed_at) ON public.stripe_events TO anseo_analytics_owner;

-- ---------------------------------------------------------------------------
-- 2. Cross-organization read WITHOUT BYPASSRLS: one SELECT-only policy per
--    RLS table, scoped to the non-login owner. Existing tenant policies are
--    unchanged, and no other role gains anything. CREATE POLICY takes a brief
--    exclusive lock on each table.
-- ---------------------------------------------------------------------------
CREATE POLICY analytics_owner_read ON public.org_entitlements
    FOR SELECT TO anseo_analytics_owner USING (true);
CREATE POLICY analytics_owner_read ON public.operator_org_roles
    FOR SELECT TO anseo_analytics_owner USING (true);
CREATE POLICY analytics_owner_read ON public.audit_runs
    FOR SELECT TO anseo_analytics_owner USING (true);
CREATE POLICY analytics_owner_read ON public.prompt_runs
    FOR SELECT TO anseo_analytics_owner USING (true);
CREATE POLICY analytics_owner_read ON public.credit_ledger
    FOR SELECT TO anseo_analytics_owner USING (true);
CREATE POLICY analytics_owner_read ON public.org_credit_balances
    FOR SELECT TO anseo_analytics_owner USING (true);
CREATE POLICY analytics_owner_read ON public.topup_allocations
    FOR SELECT TO anseo_analytics_owner USING (true);
CREATE POLICY analytics_owner_read ON public.stripe_payment_dedup
    FOR SELECT TO anseo_analytics_owner USING (true);

-- ---------------------------------------------------------------------------
-- 3. Hand the source views to the controlled owner.
-- ---------------------------------------------------------------------------
GRANT USAGE, CREATE ON SCHEMA analytics_src TO anseo_analytics_owner;
-- A non-superuser must be able to SET ROLE to the new owner to hand views over,
-- and needs its privileges for the grants below. Revoked before COMMIT.
GRANT anseo_analytics_owner TO CURRENT_USER;
ALTER VIEW analytics_src.src_orgs                  OWNER TO anseo_analytics_owner;
ALTER VIEW analytics_src.src_users                 OWNER TO anseo_analytics_owner;
ALTER VIEW analytics_src.src_scans                 OWNER TO anseo_analytics_owner;
ALTER VIEW analytics_src.src_run_credit_ledger     OWNER TO anseo_analytics_owner;
ALTER VIEW analytics_src.src_org_credit_balances   OWNER TO anseo_analytics_owner;
ALTER VIEW analytics_src.src_stripe_subscriptions  OWNER TO anseo_analytics_owner;
ALTER VIEW analytics_src.src_stripe_events         OWNER TO anseo_analytics_owner;
ALTER VIEW analytics_src.src_agensi_installs       OWNER TO anseo_analytics_owner;
REVOKE CREATE ON SCHEMA analytics_src FROM anseo_analytics_owner;

-- ---------------------------------------------------------------------------
-- 4. The login role used by the analytics agent.
-- ---------------------------------------------------------------------------
CREATE ROLE anseo_analytics_ro
    LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS
    PASSWORD :'ro_password';
ALTER ROLE anseo_analytics_ro SET default_transaction_read_only = on;
ALTER ROLE anseo_analytics_ro SET statement_timeout = '5s';

GRANT USAGE ON SCHEMA analytics_src, analytics_staging, analytics_marts TO anseo_analytics_ro;
GRANT SELECT ON ALL TABLES IN SCHEMA analytics_src, analytics_staging, analytics_marts
    TO anseo_analytics_ro;

-- The dbt role keeps reading the sources, and relations it rebuilds stay readable.
GRANT USAGE ON SCHEMA analytics_src TO :"dbt_role";
GRANT SELECT ON ALL TABLES IN SCHEMA analytics_src TO :"dbt_role";
ALTER DEFAULT PRIVILEGES FOR ROLE :"dbt_role" IN SCHEMA analytics_staging, analytics_marts
    GRANT SELECT ON TABLES TO anseo_analytics_ro;

-- Drop the temporary membership. On PostgreSQL 16+ a non-superuser creator
-- keeps the automatic ADMIN OPTION only, which confers no data access.
REVOKE anseo_analytics_owner FROM CURRENT_USER;

COMMIT;
