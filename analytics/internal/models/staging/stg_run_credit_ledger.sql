-- Source: analytics_src.src_run_credit_ledger (credit_ledger, topup_allocations)
-- and src_org_credit_balances (org_credit_balances). Status: available.
-- The current_* balance columns repeat on every entry of an org: do not sum them.
select
    l.ledger_id,
    l.org_id,
    l.run_key,
    l.delta_qcr,
    l.bucket,
    l.reason,
    l.engine_tier,
    l.pack_sku,
    l.created_at,
    b.monthly_remaining_qcr as current_monthly_remaining_qcr,
    b.topup_remaining_qcr   as current_topup_remaining_qcr,
    b.monthly_reset_at      as current_monthly_reset_at
from {{ source('analytics_src', 'src_run_credit_ledger') }} as l
left join {{ source('analytics_src', 'src_org_credit_balances') }} as b
    on b.org_id = l.org_id
