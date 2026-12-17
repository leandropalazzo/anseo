-- Row-level security on the organisation-scoped access tables.
--
-- Tables: impersonation_grants, operator_org_roles, brand_grants, org_invites.
--
-- Until this migration these four tables had no row-level security.
-- 20260617220000_rls_enable.sql described them as managed by the
-- application authorisation layer only, and the header of
-- 20260619140000_impersonation_grants.sql stated that RLS was enforced on
-- impersonation_grants although no policy was ever created. Both statements
-- are superseded by this migration; the applied files are left untouched
-- because sqlx verifies their checksums (see migrations/README.md).
--
-- Policy shape (one FOR ALL policy per table, USING and WITH CHECK equal):
--
--   <org column> = NULLIF(current_setting('app.org', true), '')::uuid
--
-- * current_setting(..., true) returns NULL when the setting was never
--   defined on the connection, so no row qualifies (fail closed).
-- * NULLIF(..., '') covers a pooled connection whose previous transaction
--   used set_config(..., true): after COMMIT the setting stays defined as
--   the empty string, and ''::uuid would raise instead of failing closed.
-- * WITH CHECK applies to INSERT and to the new row of UPDATE, so a row can
--   neither be created in nor moved to an organisation other than the one
--   the transaction is scoped to. INSERT ... ON CONFLICT DO UPDATE against a
--   row of another organisation is rejected because the existing row does
--   not satisfy the USING expression.
--
-- impersonation_grants has no org_id column; its organisation column is
-- target_org_id.
--
-- FORCE ROW LEVEL SECURITY makes the policies apply to the table owner too.
-- PostgreSQL exempts superusers and BYPASSRLS roles from row-level security
-- even with FORCE; the application role must be neither for these policies
-- to take effect. Runtime enforcement therefore depends on the application
-- connecting as a role that does not bypass row security; moving the
-- application to such a role is tracked as a follow-up. The explicit org
-- predicates in the repository queries apply regardless of the role.
--
-- Every application query on these tables runs inside a transaction whose
-- first statement is SELECT set_config('app.org', <org uuid>, true).
-- ON DELETE CASCADE from organizations / operators keeps working: the
-- referential-integrity actions are not subject to row-level security.
--
-- Safe on existing data: enabling row-level security neither rewrites nor
-- validates existing rows, and no column, constraint, grant or role changes.
-- No SECURITY DEFINER function is created.
--
-- Rollback: this repository's migrations are forward-only. The reverse
-- statements live in crates/storage/rollback/20261214210000_org_scoped_tables_rls.sql
-- (not a migration, never applied automatically) and are rehearsed by
-- crates/storage/tests/rls_org_scoped_tables.rs.

ALTER TABLE impersonation_grants ENABLE ROW LEVEL SECURITY;
ALTER TABLE impersonation_grants FORCE ROW LEVEL SECURITY;
CREATE POLICY rls_org_impersonation_grants ON impersonation_grants
    FOR ALL
    USING      (target_org_id = NULLIF(current_setting('app.org', true), '')::uuid)
    WITH CHECK (target_org_id = NULLIF(current_setting('app.org', true), '')::uuid);

ALTER TABLE operator_org_roles ENABLE ROW LEVEL SECURITY;
ALTER TABLE operator_org_roles FORCE ROW LEVEL SECURITY;
CREATE POLICY rls_org_operator_org_roles ON operator_org_roles
    FOR ALL
    USING      (org_id = NULLIF(current_setting('app.org', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('app.org', true), '')::uuid);

ALTER TABLE brand_grants ENABLE ROW LEVEL SECURITY;
ALTER TABLE brand_grants FORCE ROW LEVEL SECURITY;
CREATE POLICY rls_org_brand_grants ON brand_grants
    FOR ALL
    USING      (org_id = NULLIF(current_setting('app.org', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('app.org', true), '')::uuid);

ALTER TABLE org_invites ENABLE ROW LEVEL SECURITY;
ALTER TABLE org_invites FORCE ROW LEVEL SECURITY;
CREATE POLICY rls_org_org_invites ON org_invites
    FOR ALL
    USING      (org_id = NULLIF(current_setting('app.org', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('app.org', true), '')::uuid);

COMMENT ON TABLE impersonation_grants IS
    'Row-level security enabled and forced by migration 20261214210000; app.org must be set transaction-locally to target_org_id.';
COMMENT ON TABLE operator_org_roles IS
    'Row-level security enabled and forced by migration 20261214210000; app.org must be set transaction-locally to org_id.';
COMMENT ON TABLE brand_grants IS
    'Row-level security enabled and forced by migration 20261214210000; app.org must be set transaction-locally to org_id.';
COMMENT ON TABLE org_invites IS
    'Row-level security enabled and forced by migration 20261214210000; app.org must be set transaction-locally to org_id.';
