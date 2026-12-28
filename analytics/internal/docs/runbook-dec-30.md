# Runbook: Wednesday 30 December 2026, 08:30 CET (15:30 WITA)

## A. Local self-test (no production access)

Needs a local Postgres 15+ with your user as superuser, `psql`, Python 3.10+ for
a fresh install, password login for local TCP roles (or `trust`), and no existing
`anseo_analytics_ro` / `anseo_analytics_owner` / `anseo_analytics_deployer`
roles. Check out the open PR head; do not merge.

```bash
python3 -m venv /tmp/dbt-venv
/tmp/dbt-venv/bin/pip install dbt-postgres psycopg2-binary sqlglot

/tmp/dbt-venv/bin/python analytics/internal/scripts/verify_local.py
```

Expect `RESULT: PASS`. Override the connection with
`ANSEO_ANALYTICS_DB_HOST`, `_PORT`, `_USER`, `_PASSWORD` (local hosts only).

To look around afterwards:

```bash
export ANSEO_ANALYTICS_RO_PASSWORD='choose-a-local-value'
/tmp/dbt-venv/bin/python analytics/internal/scripts/verify_local.py --keep

PGPASSWORD="$ANSEO_ANALYTICS_RO_PASSWORD" psql -h localhost -U anseo_analytics_ro -d anseo_69_4_analytics
```

```sql
select * from analytics_marts.mart_funnel_conversion order by period_start, stage_order;
select * from analytics_marts.mart_retention_cohorts order by cohort_month, period_offset_days;
select * from analytics_marts.mart_unit_economics_gm order by period_month, plan_tier, engine_tier;
select count(*) from analytics_staging.stg_agensi_installs;  -- 0: not yet available
select * from public.operators;                              -- permission denied
```

`--keep` prints the cleanup commands. Run them when finished.

For dbt docs (grain, definitions, lineage), after `--keep`:

```bash
cd analytics/internal
export ANSEO_ANALYTICS_DB_USER="$USER" ANSEO_ANALYTICS_DB_NAME=anseo_69_4_analytics
export DBT_SEND_ANONYMOUS_USAGE_STATS=false
cp profiles.example.yml profiles.yml   # git-ignored
/tmp/dbt-venv/bin/dbt docs generate --profiles-dir .
/tmp/dbt-venv/bin/dbt docs serve --profiles-dir .
```

### Review checklist

- [ ] `verify_local.py` ends with `RESULT: PASS`
- [ ] Marts match `fixtures/expected_marts.json`; three rows are below the floor
- [ ] dbt docs show grain, definitions and lineage for each mart
- [ ] Five recipes reviewed in `recipes/`
- [ ] PR is open, CI green, nothing deployed, no production role created

### Decisions for this review

1. Unit economics are modelled. Who supplies per-run cost for the tiers with no
   recorded figure (`cogs_usd_per_run` in `dbt_project.yml`)?
2. MRR movements need subscription history. Approve a daily dbt snapshot of
   `stg_stripe_subscriptions` as a follow-up?
3. `Walk` needs an Agensi install source.
4. `PUBLIC` execute on `resolve_org_by_stripe_customer` (see `role-spec.md`).

## B. Activation when live traffic lands

**Every step below requires Leandro's explicit approval before any production
action.**

| # | Step | Requires Leandro's approval |
|---|---|---|
| 1 | Re-verify source availability and column mapping against the then-current migrations; update the models that are no longer "not yet available" | Yes, before any production access |
| 2 | Choose the target (read replica preferred) and the dbt role | **Yes** |
| 3 | Apply `sql/analytics_src_views.sql` | **Yes** |
| 4 | Grant the dbt role `SELECT` on `analytics_src` and `CREATE` on the database (or pre-create `analytics_staging` and `analytics_marts` for it) | **Yes** |
| 5 | `dbt run` then `dbt test` with `as_of_ts` unset | **Yes** |
| 6 | Apply `sql/create_analytics_ro_role.sql` (creates roles and RLS policies) | **Yes** |
| 7 | Re-run `dbt test` and `scripts/check_pii.py --dsn ...` on the target | **Yes** |
| 8 | Schedule `dbt run` | **Yes** |
| 9 | `dbt docs generate`; load `target/manifest.json` into `dbt-nova`, connected as `anseo_analytics_ro`; validate recipe discovery (see `recipes/README.md`) | **Yes** |

Before step 6, a non-superuser dbt role sees **zero rows** through the views
because of forced row-level security. Run step 6 first if the dbt role is not a
superuser and the schemas already exist, then repeat step 5.

Rollback: see "Removal" in `role-spec.md` (also approval-gated).
