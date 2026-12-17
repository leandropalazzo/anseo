# Storage migrations

Forward-only sqlx migrations, applied in version order by `Storage::migrate()`.
Applied files must never be edited: sqlx stores a checksum per version and
refuses to start against a database whose recorded checksum differs. Corrections
to an applied migration are made in a new migration and recorded here.

## Corrections to applied migrations

- `20260619140000_impersonation_grants.sql`: its header says row-level security
  is enforced on `impersonation_grants` through `app.org`. No policy was created
  by that migration; row-level security on the table starts with
  `20261214210000_org_scoped_tables_rls.sql`.
- `20260617220000_rls_enable.sql`, lines 12-14: `operator_org_roles`,
  `brand_grants` and `org_invites` are no longer "managed by the authZ layer"
  only. Since `20261214210000_org_scoped_tables_rls.sql` they are under
  row-level security keyed on `org_id`, like the tenant tables.
- `20260617220000_rls_enable.sql`, lines 22-23: `FORCE ROW LEVEL SECURITY` binds
  the table owner, but PostgreSQL exempts superusers and roles with `BYPASSRLS`
  from row-level security even when it is forced. The policies only take effect
  for an application role that is neither.

## Rollback statements

Withdrawing a migration means shipping a new forward migration. Reviewed reverse
statements for selected migrations are kept, not applied, under
`crates/storage/rollback/` and are exercised by tests:

- `rollback/20261214210000_org_scoped_tables_rls.sql` — exercised by
  `tests/rls_org_scoped_tables.rs::rollback_statements_restore_previous_state`.
