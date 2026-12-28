-- Grain: signup month (UTC) x period offset (30, 60, 90 days).
-- Retained at N: at least one activity in [signup + N days, signup + N + 30 days).
-- An org is eligible only once that whole window has elapsed.
with orgs as (
    select
        org_id,
        created_at,
        signup_month as cohort_month
    from {{ ref('stg_orgs') }}
    where not is_default_org
      and created_at <= {{ as_of() }}
),

activity as (
    select org_id, created_at as active_at
    from {{ ref('stg_scans') }}
    where status = 'ok'

    union all

    select org_id, created_at
    from {{ ref('stg_run_credit_ledger') }}
    where reason = 'debit'
      -- A failed, refunded run is not activity.
      and not is_refunded_run
),

offsets as (
    select 30 as period_offset_days
    union all select 60
    union all select 90
),

org_offsets as (
    select
        o.org_id,
        o.cohort_month,
        f.period_offset_days,
        o.created_at + make_interval(days => f.period_offset_days + 30) <= {{ as_of() }} as is_eligible,
        exists (
            select 1
            from activity as a
            where a.org_id = o.org_id
              and a.active_at >= o.created_at + make_interval(days => f.period_offset_days)
              and a.active_at < o.created_at + make_interval(days => f.period_offset_days + 30)
        ) as was_active
    from orgs as o
    cross join offsets as f
),

counted as (
    select
        cohort_month,
        period_offset_days,
        count(*) as cohort_size,
        count(*) filter (where is_eligible) as eligible_orgs,
        count(*) filter (where is_eligible and was_active) as active_orgs
    from org_offsets
    group by cohort_month, period_offset_days
)

select
    cohort_month::text || ':' || period_offset_days::text as cohort_key,
    cohort_month,
    period_offset_days,
    cohort_size,
    eligible_orgs,
    case when eligible_orgs > 0 then active_orgs end as retained_orgs,
    round(active_orgs::numeric / nullif(eligible_orgs, 0), 4) as retention_rate,
    eligible_orgs = cohort_size as is_mature,
    {{ as_of() }} as as_of
from counted
