# Read-only analytics role specification

**Nothing here has been executed against a shared or production database. Doing
so requires Leandro's explicit approval.** Script:
[`../sql/create_analytics_ro_role.sql`](../sql/create_analytics_ro_role.sql).

## Roles

| Role | Attributes | Purpose |
|---|---|---|
| `anseo_analytics_ro` | `LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS`, `default_transaction_read_only = on`, `statement_timeout = '5s'` | Used by the analytics agent |
| `anseo_analytics_owner` | `NOLOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS NOINHERIT` | Owns the `analytics_src` views |

`anseo_analytics_ro` gets `USAGE` and `SELECT` only, on `analytics_src`,
`analytics_staging` and `analytics_marts`. It has no grant on any operational
table. No password is stored; the script takes it as a psql variable.

## Cross-organization reporting without BYPASSRLS

Tenant tables use `FORCE ROW LEVEL SECURITY`, so a plain view returns no rows.
The approach:

1. `anseo_analytics_owner` receives **column-level** `SELECT` on only the columns
   the views need. It cannot read email, key or raw-response columns at all.
2. Each RLS table used gets one `FOR SELECT TO anseo_analytics_owner USING (true)`
   policy. Tenant policies are unchanged.
3. The views are owned by that role, and expose pseudonymous columns only.

Never grant membership in `anseo_analytics_owner` to anyone: its policies would
follow. Any `BYPASSRLS` exception needs Leandro's explicit approval, recorded
here. **None is requested.**

These views are row-level (pseudonymous), not aggregated: the marts need
per-organization rows for cohorts. Restrict the login to internal analytics.

## Who can run the script

A superuser, or a non-superuser with `CREATEROLE` that owns the operational
tables, the `analytics_*` schemas and their relations, and is the dbt role (or a
member of it). `ALTER VIEW ... OWNER TO` needs `SET ROLE` on the new owner, so
the script grants `anseo_analytics_owner` to `CURRENT_USER` and revokes it before
`COMMIT`. On PostgreSQL 16+ a non-superuser creator keeps `ADMIN OPTION` on the
roles it created: it confers no data access, but it can grant membership again,
so treat that account as privileged.

## Limits to review before activation

- `default_transaction_read_only` and `statement_timeout` are defaults a session
  can override. The enforced barrier against writes is the absence of grants.
- The role inherits `PUBLIC` privileges. In particular,
  `resolve_org_by_stripe_customer(text)` (`SECURITY DEFINER`, from the Stripe
  migration) is executable by `PUBLIC`; it maps a known Stripe customer id to an
  org id. Decide whether to `REVOKE EXECUTE ... FROM PUBLIC` and grant it to the
  app role instead. On Postgres 14 or earlier, `PUBLIC` can also create objects
  in `public`.
- The new policies are on operational tables but are not a migration, so the
  repository RLS tests do not cover them. A later `db` review should include them.

## Local test

`scripts/verify_local.py` creates a throwaway `anseo_analytics_deployer`
(`NOSUPERUSER CREATEROLE`), gives it ownership of the tables and analytics
relations, and applies the script as that role. It then connects as
`anseo_analytics_ro`, checks the attributes, reads every mart, turns
`default_transaction_read_only` off and requires `INSERT`, `UPDATE`, `DELETE`,
non-granted `SELECT` and `SET ROLE` to fail with `42501`.

## Removal

Drop the eight `analytics_owner_read` policies, drop the `analytics_src`,
`analytics_staging` and `analytics_marts` schemas, then
`DROP OWNED BY anseo_analytics_ro, anseo_analytics_owner; DROP ROLE ...`.
