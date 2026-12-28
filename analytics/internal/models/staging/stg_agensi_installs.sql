-- NOT YET AVAILABLE: no Agensi install table exists at base SHA e2a10ba3.
-- plugin_installs is the Anseo Plugin SDK audit log and is not a substitute.
-- This placeholder always returns zero rows.
select
    install_id,
    org_id,
    skill_id,
    installed_at
from {{ source('analytics_src', 'src_agensi_installs') }}
where false
