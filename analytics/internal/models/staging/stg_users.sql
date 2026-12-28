-- Source: analytics_src.src_users (operators, operator_org_roles). Status: available.
-- There is no table called "users"; operators is the account identity table.
select
    user_key,
    created_at,
    is_verified,
    deactivated_at,
    first_org_id,
    first_org_role,
    org_count
from {{ source('analytics_src', 'src_users') }}
