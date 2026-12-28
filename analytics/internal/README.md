# Anseo internal analytics blueprint (Story 69.4)

A staged dbt project and governed recipes so an internal analytics agent can
answer funnel, retention and unit-economics questions about Citation
Intelligence the same way every time. **Blueprint only: nothing runs against
production, nothing is deployed, no production role exists.**

Base: `feat/60-4-finance-margin-credit-tier-hardening` @
`e2a10ba3efc978130db8bfafd41f0ba09d82ab0f`.

## Flow

```
Operational Postgres (forced row-level security)
        |
        v
analytics_src      read-only views, PII stripped   sql/analytics_src_views.sql
        |
        v
analytics_staging  6 dbt staging models            models/staging
        |
        v
analytics_marts    3 dbt marts                     models/marts
        |
        v
manifest.json + 5 recipes  ->  dbt-nova (MCP)      recipes/
                               read as anseo_analytics_ro
```

## Source availability

| Staging model | Real source | Status |
|---|---|---|
| `stg_orgs` | `organizations` | available |
| `stg_users` | `operators`, `operator_org_roles` | available |
| `stg_scans` | `audit_runs`, `prompt_runs` | available; anonymous free scans not yet available |
| `stg_run_credit_ledger` | `credit_ledger`, `org_credit_balances`, `topup_allocations` | available |
| `stg_stripe_subscriptions` | `org_entitlements`, `stripe_payment_dedup`, `topup_allocations` | current state only |
| `stg_agensi_installs` | none | **not yet available**, zero rows |

`stripe_events` is exposed as `src_stripe_events` but has no organization column.
Column-level mapping is in the header of `sql/analytics_src_views.sql`.

Revenue and AI cost are **not stored** in the database. The margin mart models
them from list prices and per-run rates recorded in this repository (see `vars`
in `dbt_project.yml`); tiers without a rate show `cogs_not_recorded`.

## Local validation

```bash
/tmp/dbt-venv/bin/python analytics/internal/scripts/verify_local.py
/tmp/dbt-venv/bin/python analytics/internal/scripts/lint_recipes.py --self-test
/tmp/dbt-venv/bin/python analytics/internal/scripts/check_pii.py --self-test
```

CI does not run dbt. Setup and review steps: `docs/runbook-dec-30.md`. Rules:
`docs/pii-rules.md`, `docs/role-spec.md`.

## Attribution

The recipe and semantic-metadata pattern follows
[`joe-broadhead/dbt-nova`](https://github.com/joe-broadhead/dbt-nova) (MIT
License, © its authors). No dbt-nova code is vendored, copied or installed here.
If any is added later, preserve its license and copyright notice.
