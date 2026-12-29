-- Source: analytics_src.src_orgs (organizations, org_entitlements.plan).
-- Status: available. plan_tier is the CURRENT plan; no entitlement row = free.
select
    org_id,
    created_at,
    date_trunc('week', created_at at time zone 'UTC')::date as signup_week,
    date_trunc('month', created_at at time zone 'UTC')::date as signup_month,
    plan_tier,
    org_state,
    is_default_org
from {{ source('analytics_src', 'src_orgs') }}
