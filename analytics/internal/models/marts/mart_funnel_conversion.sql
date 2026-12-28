-- Grain: signup week (UTC, Monday) x funnel stage (Crawl -> Walk -> Run).
with orgs as (
    select org_id, signup_week as period_start
    from {{ ref('stg_orgs') }}
    where not is_default_org
      and created_at <= {{ as_of() }}
),

paid as (
    select org_id
    from {{ ref('stg_stripe_subscriptions') }}
    where plan in ('starter', 'pro', 'agency', 'enterprise')
),

-- Walk: zero rows until an Agensi install source exists.
installers as (
    select distinct org_id
    from {{ ref('stg_agensi_installs') }}
    where installed_at <= {{ as_of() }}
),

cohorts as (
    select
        o.period_start,
        count(*) as crawl_count,
        count(i.org_id) as walk_count,
        count(p.org_id) as run_count
    from orgs as o
    left join paid as p on p.org_id = o.org_id
    left join installers as i on i.org_id = o.org_id
    group by o.period_start
),

stages as (
    select
        period_start,
        'crawl' as funnel_stage,
        1 as stage_order,
        crawl_count as org_count,
        null::numeric as conversion_rate_from_previous,
        1.0::numeric as conversion_rate_from_crawl,
        'available' as availability_status,
        null::text as availability_reason
    from cohorts

    union all

    -- Walk needs Agensi installs, which do not exist yet: NULL, never zero.
    select
        period_start,
        'walk',
        2,
        nullif(walk_count, 0),
        null::numeric,
        null::numeric,
        'not_yet_available',
        'no Agensi install source (stg_agensi_installs)'
    from cohorts

    union all

    -- Previous stage (Walk) is unavailable, so only the Crawl-based rate exists.
    select
        period_start,
        'run',
        3,
        run_count,
        null::numeric,
        round(run_count::numeric / nullif(crawl_count, 0), 4),
        'available',
        null::text
    from cohorts
)

select
    period_start::text || ':' || funnel_stage as funnel_key,
    period_start,
    funnel_stage,
    stage_order,
    org_count,
    conversion_rate_from_previous,
    conversion_rate_from_crawl,
    availability_status,
    availability_reason,
    {{ as_of() }} as as_of
from stages
