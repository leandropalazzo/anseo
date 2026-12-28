-- Story 69.4: read-only, PII-stripped source views for internal analytics.
--
-- REVIEWED SPECIFICATION. NOT a migration. Never applied automatically and not
-- to be run against any shared or production database without Leandro's
-- approval. Verified against crates/storage/migrations at base SHA
-- e2a10ba3efc978130db8bfafd41f0ba09d82ab0f.
--
-- Every column is listed explicitly (no SELECT *), so a new operational column
-- never leaks into analytics by default.
--
-- Source map (table -> columns read; EXCLUDED columns are never exposed):
--   organizations          id, created_at, state, slug (boolean test only)
--                          EXCLUDED name, slug value, region, mfa_required
--   org_entitlements       org_id, plan, seat_count, billing_interval,
--                          cancel_at_period_end, dunning_state, current_period_end,
--                          trial_end, monthly_allowance_qcr, created_at, synced_at,
--                          stripe_subscription_id (presence test only)
--                          EXCLUDED stripe_customer_id, subscription id value,
--                          stripe_subscription_last_event_id
--   operators              id, created_at, email_verified_at, deactivated_at
--                          EXCLUDED login, display_name, email, idp_sub, password_hash
--   operator_org_roles     operator_id, org_id, role, granted_at
--   audit_runs             id, org_id, overall_score, pages_crawled, gate_passed,
--                          created_at.  EXCLUDED target, report
--   prompt_runs            id, org_id, provider, provider_model_version, status,
--                          created_at.  EXCLUDED raw_response, request_parameters
--   credit_ledger          id, org_id, delta_qcr, bucket, reason, engine_tier,
--                          topup_allocation_id, created_at, ref_id (grouping only)
--                          EXCLUDED ref_id value
--   org_credit_balances    org_id, monthly_remaining_qcr, topup_remaining_qcr,
--                          monthly_reset_at, updated_at
--   topup_allocations      id, org_id, sku, credits_qcr, created_at
--                          EXCLUDED stripe_payment_intent_id, stripe_session_id
--   stripe_payment_dedup   org_id, purchase_type, processed_at, payment_key
--                          (filter only).  EXCLUDED payment_key value
--   stripe_events          event_type, processed_at. EXCLUDED event_id.
--                          Has no org_id, so it cannot be joined to an org.
--
-- NOT YET AVAILABLE at this base SHA:
--   Agensi skill installs  no Agensi table exists. plugin_installs records Anseo
--                          Plugin SDK installs, a different product surface, and
--                          is deliberately not used as a stand-in.
--   Anonymous free scans   no free-scan table exists, and site_events (ephemeral
--                          session ids) records no scan event.
--   Subscription history   org_entitlements holds current state only.
--   Price and AI cost      neither is stored; see the vars in dbt_project.yml.

CREATE SCHEMA IF NOT EXISTS analytics_src;

CREATE OR REPLACE VIEW analytics_src.src_orgs AS
SELECT
    o.id                       AS org_id,
    o.created_at,
    o.state::text              AS org_state,
    (o.slug = 'default')       AS is_default_org,
    COALESCE(e.plan, 'free')   AS plan_tier
FROM public.organizations o
LEFT JOIN public.org_entitlements e ON e.org_id = o.id;

CREATE OR REPLACE VIEW analytics_src.src_users AS
SELECT
    u.id                                   AS user_key,
    u.created_at,
    (u.email_verified_at IS NOT NULL)      AS is_verified,
    u.deactivated_at,
    m.org_id                               AS first_org_id,
    m.role                                 AS first_org_role,
    COALESCE(c.org_count, 0)               AS org_count
FROM public.operators u
LEFT JOIN (
    SELECT DISTINCT ON (r.operator_id) r.operator_id, r.org_id, r.role::text AS role
    FROM public.operator_org_roles r
    ORDER BY r.operator_id, r.granted_at, r.org_id
) m ON m.operator_id = u.id
LEFT JOIN (
    SELECT r.operator_id, count(*) AS org_count
    FROM public.operator_org_roles r
    GROUP BY r.operator_id
) c ON c.operator_id = u.id;

CREATE OR REPLACE VIEW analytics_src.src_scans AS
SELECT
    a.id                       AS scan_id,
    a.org_id,
    'site_audit'::text         AS scan_kind,
    a.created_at,
    a.overall_score::int       AS score,
    a.pages_crawled,
    a.gate_passed,
    'ok'::text                 AS status,
    NULL::text                 AS provider,
    NULL::text                 AS provider_model_version
FROM public.audit_runs a
UNION ALL
SELECT
    p.id,
    p.org_id,
    'prompt_run'::text,
    p.created_at,
    NULL::int,
    NULL::int,
    NULL::boolean,
    p.status,
    p.provider,
    p.provider_model_version
FROM public.prompt_runs p;

-- run_key groups the rows of one logical run (monthly/topup split and refunds
-- share a ref_id) without exposing the caller-supplied ref_id itself.
CREATE OR REPLACE VIEW analytics_src.src_run_credit_ledger AS
SELECT
    l.id                       AS ledger_id,
    l.org_id,
    first_value(l.id) OVER (
        PARTITION BY l.org_id, COALESCE(l.ref_id, l.id::text)
        ORDER BY l.created_at, l.id
    )                          AS run_key,
    l.delta_qcr,
    l.bucket,
    l.reason,
    l.engine_tier,
    t.sku                      AS pack_sku,
    l.created_at,
    t.id                       AS allocation_key,
    t.credits_qcr              AS allocation_credits_qcr
FROM public.credit_ledger l
-- One expiry writer (BillingRepo::expire_due_topups_in_tx) records the
-- allocation id in ref_id instead of topup_allocation_id.
LEFT JOIN public.topup_allocations t
       ON t.org_id = l.org_id
      AND t.id::text = COALESCE(
              l.topup_allocation_id::text,
              CASE WHEN l.reason = 'topup_expiry' THEN l.ref_id END);

CREATE OR REPLACE VIEW analytics_src.src_org_credit_balances AS
SELECT
    b.org_id,
    b.monthly_remaining_qcr,
    b.topup_remaining_qcr,
    b.monthly_reset_at,
    b.updated_at
FROM public.org_credit_balances b;

-- Current subscription state per org. Lazy annual renewals write a
-- 'subscription' dedup row that is not a payment, so it is filtered out.
CREATE OR REPLACE VIEW analytics_src.src_stripe_subscriptions AS
SELECT
    e.org_id,
    e.plan,
    e.seat_count,
    e.billing_interval,
    e.cancel_at_period_end,
    e.dunning_state::text                   AS dunning_state,
    e.current_period_end,
    e.trial_end,
    e.monthly_allowance_qcr,
    (e.stripe_subscription_id IS NOT NULL)  AS has_stripe_subscription,
    e.created_at,
    e.synced_at,
    COALESCE(d.subscription_payment_count, 0) AS subscription_payment_count,
    d.last_subscription_payment_at,
    COALESCE(t.topup_pack_count, 0)         AS topup_pack_count
FROM public.org_entitlements e
LEFT JOIN (
    SELECT p.org_id,
           count(*)             AS subscription_payment_count,
           max(p.processed_at)  AS last_subscription_payment_at
    FROM public.stripe_payment_dedup p
    WHERE p.purchase_type = 'subscription'
      AND p.payment_key NOT LIKE 'monthly_renewal:%'
    GROUP BY p.org_id
) d ON d.org_id = e.org_id
LEFT JOIN (
    SELECT a.org_id, count(*) AS topup_pack_count
    FROM public.topup_allocations a
    GROUP BY a.org_id
) t ON t.org_id = e.org_id;

CREATE OR REPLACE VIEW analytics_src.src_stripe_events AS
SELECT s.event_type, s.processed_at
FROM public.stripe_events s;

-- NOT YET AVAILABLE: typed, permanently empty. No Agensi table exists.
CREATE OR REPLACE VIEW analytics_src.src_agensi_installs AS
SELECT
    NULL::uuid        AS install_id,
    NULL::uuid        AS org_id,
    NULL::text        AS skill_id,
    NULL::timestamptz AS installed_at
WHERE FALSE;
