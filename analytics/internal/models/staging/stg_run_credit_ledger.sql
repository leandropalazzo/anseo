-- Source: analytics_src.src_run_credit_ledger (credit_ledger, topup_allocations)
-- and src_org_credit_balances (org_credit_balances). Status: available.
-- The current_* balance columns repeat on every entry of an org: do not sum them.
--
-- is_refunded_run: a refund always covers the whole debit, so any refund
-- evidence marks every row of the run. Evidence is either
--   (a) a provider_error_refund row for the run, or
--   (b) for a top-up debit whose allocation had expired at refund time, a
--       topup_expiry row of minus the debit amount. It has no ref_id (see
--       CreditRepo::refund_credits_atomic), so it is matched by allocation and
--       amount to the latest unclaimed debit before it. Identical debits from
--       one allocation cannot be told apart, so this is best effort.
with ledger as (
    select * from {{ source('analytics_src', 'src_run_credit_ledger') }}
),

refunded_by_row as (
    select distinct org_id, run_key
    from ledger
    where reason = 'provider_error_refund'
),

-- What was left in each allocation when it expired: the one ordinary expiry
-- sweep removes exactly this. Any other expiry row is a refund of a debit.
unused as (
    select
        allocation_key,
        max(allocation_credits_qcr)
            + coalesce(sum(delta_qcr) filter (where reason in ('debit', 'provider_error_refund')), 0)
            as unused_qcr
    from ledger
    where allocation_key is not null
    group by allocation_key
),

expiries as (
    select
        l.ledger_id,
        l.org_id,
        l.allocation_key,
        l.delta_qcr,
        l.created_at,
        l.delta_qcr = -u.unused_qcr as is_sweep_amount,
        row_number() over (
            partition by l.allocation_key, l.delta_qcr = -u.unused_qcr
            order by l.created_at, l.ledger_id
        ) as amount_rank
    from ledger as l
    inner join unused as u on u.allocation_key = l.allocation_key
    where l.reason = 'topup_expiry'
),

-- Expiry refunds not already explained by the monthly half of a split run,
-- which is written in the same transaction (same created_at) with a ref_id.
orphan_expiry_refunds as (
    select e.ledger_id, e.allocation_key, -e.delta_qcr as amount_qcr, e.created_at
    from expiries as e
    where not (e.is_sweep_amount and e.amount_rank = 1)
      and not exists (
          select 1
          from ledger as m
          inner join ledger as d
              on d.org_id = m.org_id and d.run_key = m.run_key and d.reason = 'debit'
          where m.org_id = e.org_id
            and m.reason = 'provider_error_refund'
            and m.bucket = 'monthly'
            and m.created_at = e.created_at
            and d.allocation_key = e.allocation_key
            and d.delta_qcr = e.delta_qcr
      )
),

-- Unrefunded-by-row debits (+1) and unexplained expiry refunds (-1).
events as (
    select
        d.ledger_id, d.org_id, d.run_key, d.allocation_key,
        -d.delta_qcr as amount_qcr, d.created_at, 1 as step
    from ledger as d
    where d.reason = 'debit'
      and d.allocation_key is not null
      and not exists (
          select 1 from refunded_by_row as r
          where r.org_id = d.org_id and r.run_key = d.run_key
      )

    union all

    select ledger_id, null, null, allocation_key, amount_qcr, created_at, -1
    from orphan_expiry_refunds
),

depths as (
    select
        *,
        sum(step) over (
            partition by allocation_key, amount_qcr
            order by created_at, step desc, ledger_id
            rows between unbounded preceding and current row
        ) as depth
    from events
),

-- Bracket matching: a debit is refunded if the running depth later drops below it.
matched as (
    select
        *,
        min(depth) over (
            partition by allocation_key, amount_qcr
            order by created_at, step desc, ledger_id
            rows between 1 following and unbounded following
        ) < depth as is_matched
    from depths
),

refunded_runs as (
    select org_id, run_key from refunded_by_row
    union
    select org_id, run_key from matched where step = 1 and is_matched
)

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
    r.run_key is not null as is_refunded_run,
    -- Trial credits are granted into the monthly bucket; a later monthly_grant
    -- resets that bucket and replaces them.
    l.bucket = 'monthly' and coalesce((
        select f.reason = 'trial_grant'
        from ledger as f
        where f.org_id = l.org_id
          and f.reason in ('trial_grant', 'monthly_grant')
          and f.created_at <= l.created_at
        order by f.created_at desc, f.reason = 'monthly_grant' desc
        limit 1
    ), false) as is_trial_funded,
    b.monthly_remaining_qcr as current_monthly_remaining_qcr,
    b.topup_remaining_qcr   as current_topup_remaining_qcr,
    b.monthly_reset_at      as current_monthly_reset_at
from ledger as l
left join refunded_runs as r on r.org_id = l.org_id and r.run_key = l.run_key
left join {{ source('analytics_src', 'src_org_credit_balances') }} as b
    on b.org_id = l.org_id
