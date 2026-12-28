-- Returns offending rows: the floor flag must agree with the margin.
select economics_key
from {{ ref('mart_unit_economics_gm') }}
where (gross_margin_pct < {{ var('gm_floor') }} - 0.0001 and below_gm_floor is not true)
   or (gross_margin_pct > {{ var('gm_floor') }} + 0.0001 and below_gm_floor is not false)
   or (economics_status in ('revenue_not_recorded', 'cogs_not_recorded') and below_gm_floor is not null)
