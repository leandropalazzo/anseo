# Governed internal recipes

| recipe_id | Reads | Availability |
|---|---|---|
| `weekly_funnel_crawl_walk_run` | `mart_funnel_conversion` | Walk not yet available |
| `cohort_retention_30_60_90` | `mart_retention_cohorts` | available |
| `gross_margin_by_tier_and_model` | `mart_unit_economics_gm` | modelled revenue and cost |
| `stripe_mrr_waterfall` | `stg_stripe_subscriptions` | movements not yet available |
| `agensi_skill_to_ci_upgrade` | `stg_agensi_installs`, `stg_stripe_subscriptions` | not yet available |

## Contract (Story 69.1 conventions)

Each file declares `recipe_id`, `version`, `title`, `description`, `topics`,
`synonyms`, `source_availability`, typed `parameters` (position, default,
allowlist), `date_range.max_span_days`, one read-only `sql` statement with
`$1…$n` bind parameters, `output_shape` and `lineage`.

A runner must validate parameters (type, allowlist, span, no unknown names)
**before** executing, bind them (for example `PREPARE` / `EXECUTE`), and run in a
`READ ONLY` transaction as `anseo_analytics_ro`. SQL uses the default schemas
`analytics_staging` and `analytics_marts` (profile schema `analytics`).

The repository contains no production recipe runner for these files.
`scripts/verify_local.py` executes them locally; `scripts/lint_recipes.py`
checks the contract statically.

## dbt-nova discovery mapping

| Recipe concept | Where it lives in the dbt project |
|---|---|
| Discovery (`search_recipes`) | `title`, `description`, `topics`, `synonyms` here |
| Recipe to model link | `meta.dbt_nova.recipes` on every model the SQL reads |
| Metric definitions | `meta.dbt_nova.metrics` in `models/**/schema.yml` |
| Grain, domain, availability | `meta.dbt_nova` on each model |
| Lineage | dbt `ref()` / `source()` edges in `target/manifest.json` |

The linter enforces that the `meta.dbt_nova.recipes` links match the SQL.

**Not verified:** this has not been run against a `dbt-nova` server. The
`meta.dbt_nova` keys and this YAML format are Anseo's convention. Before
activation, check them against the `dbt-nova` version chosen
(<https://github.com/joe-broadhead/dbt-nova>); `get_recipe` / `run_recipe` over
these files may need a small adapter or conversion to its recipe format.
