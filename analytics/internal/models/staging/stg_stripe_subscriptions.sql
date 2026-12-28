-- Source: analytics_src.src_stripe_subscriptions (org_entitlements,
-- stripe_payment_dedup, topup_allocations). Status: available, CURRENT STATE ONLY.
-- list_price_monthly_cents is the public list price from dbt_project.yml, not an
-- invoiced amount (no amounts are stored); NULL for custom-priced plans.
select
    org_id,
    plan,
    seat_count,
    billing_interval,
    cancel_at_period_end,
    dunning_state,
    current_period_end,
    trial_end,
    monthly_allowance_qcr,
    has_stripe_subscription,
    {{ rate_case('plan', var('plan_list_price_cents')) }} as list_price_monthly_cents,
    subscription_payment_count,
    last_subscription_payment_at,
    topup_pack_count,
    created_at,
    synced_at,
    {{ as_of() }} as as_of
from {{ source('analytics_src', 'src_stripe_subscriptions') }}
