-- Source: analytics_src.src_orgs (organizations). Status: available.
select
    org_id,
    created_at,
    org_state,
    is_default_org
from {{ source('analytics_src', 'src_orgs') }}
