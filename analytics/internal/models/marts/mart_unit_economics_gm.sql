-- Grain: debit month (UTC) x current plan tier x engine tier.
-- MODELLED economics: revenue = credits consumed x list net revenue per credit
-- (top-up pack rate for pack-funded credits), COGS = runs x recorded per-run
-- rate. A group with any unknown rate has NULL for that measure.
-- Excluded: the default org and refunded runs (including top-up refunds written
-- as topup_expiry; see stg_run_credit_ledger). Trial credits earn 0.
-- LIMITATION: plan_tier is the org's CURRENT plan, so usage before an upgrade,
-- downgrade or cancellation is re-priced at today's plan.
{% set cogs_rates = {} %}
{% do cogs_rates.update(var('cogs_usd_per_run')) %}
{% do cogs_rates.update(var('cogs_usd_per_run_overrides')) %}

with entries as (
    select
        l.org_id,
        l.run_key,
        l.delta_qcr,
        l.bucket,
        l.engine_tier,
        l.pack_sku,
        l.created_at,
        coalesce(s.plan, 'free') as plan_tier,
        l.is_trial_funded
            or (l.bucket = 'monthly' and coalesce(l.created_at < s.trial_end, false)) as is_trial
    from {{ ref('stg_run_credit_ledger') }} as l
    inner join {{ ref('stg_orgs') }} as o on o.org_id = l.org_id and not o.is_default_org
    left join {{ ref('stg_stripe_subscriptions') }} as s on s.org_id = l.org_id
    where l.reason = 'debit'
      and not l.is_refunded_run
      and l.created_at <= {{ as_of() }}
),

priced as (
    select
        *,
        -delta_qcr / 4.0 as credits,
        case
            when is_trial then 0
            when bucket = 'monthly' then {{ rate_case('plan_tier', var('plan_net_usd_per_credit')) }}
            when bucket = 'topup' then {{ rate_case('pack_sku', var('pack_net_usd_per_credit')) }}
        end as usd_per_credit
    from entries
),

runs as (
    select
        org_id,
        run_key,
        plan_tier,
        date_trunc('month', min(created_at) at time zone 'UTC')::date as period_month,
        coalesce(max(engine_tier), 'unrecorded') as engine_tier,
        sum(credits) as credits,
        case when count(*) = count(usd_per_credit) then sum(credits * usd_per_credit) end as revenue_usd
    from priced
    group by org_id, run_key, plan_tier
),

grouped as (
    select
        period_month,
        plan_tier,
        engine_tier,
        count(*) as run_count,
        sum(credits) as credits_consumed,
        case when count(*) = count(revenue_usd) then sum(revenue_usd) end as revenue_usd
    from runs
    group by period_month, plan_tier, engine_tier
),

costed as (
    select
        *,
        run_count * {{ rate_case('engine_tier', cogs_rates) }} as ai_cogs_usd
    from grouped
)

select
    period_month::text || ':' || plan_tier || ':' || engine_tier as economics_key,
    period_month,
    plan_tier,
    engine_tier,
    run_count,
    round(credits_consumed, 2) as credits_consumed,
    round(revenue_usd, 6) as revenue_usd,
    round(ai_cogs_usd, 6) as ai_cogs_usd,
    round(revenue_usd - ai_cogs_usd, 6) as gross_margin_usd,
    round((revenue_usd - ai_cogs_usd) / nullif(revenue_usd, 0), 4) as gross_margin_pct,
    case
        when revenue_usd is null or ai_cogs_usd is null then null
        when revenue_usd = 0 then case when ai_cogs_usd > 0 then true end
        else (revenue_usd - ai_cogs_usd) / revenue_usd < {{ var('gm_floor') }}
    end as below_gm_floor,
    case
        when revenue_usd is null then 'revenue_not_recorded'
        when ai_cogs_usd is null then 'cogs_not_recorded'
        when revenue_usd = 0 then 'zero_revenue'
        else 'computed'
    end as economics_status,
    {{ as_of() }} as as_of
from costed
