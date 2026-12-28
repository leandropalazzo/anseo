-- Source: analytics_src.src_scans (audit_runs, prompt_runs). Status: available.
-- Anonymous free scans are NOT YET AVAILABLE: nothing records them.
select
    scan_id,
    org_id,
    scan_kind,
    created_at,
    score,
    pages_crawled,
    gate_passed,
    status,
    provider,
    provider_model_version
from {{ source('analytics_src', 'src_scans') }}
