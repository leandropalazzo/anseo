-- Rollback statements for migration 20261214210000_org_scoped_tables_rls.sql.
--
-- NOT a migration: this file lives outside crates/storage/migrations and is
-- never applied automatically. The repository's migrations are forward-only;
-- withdrawing these policies in a deployed database means shipping these
-- statements, after review, as a new forward migration.
--
-- Rehearsed against a scratch database by
-- crates/storage/tests/rls_org_scoped_tables.rs::rollback_statements_restore_previous_state.

DROP POLICY IF EXISTS rls_org_impersonation_grants ON impersonation_grants;
ALTER TABLE impersonation_grants NO FORCE ROW LEVEL SECURITY;
ALTER TABLE impersonation_grants DISABLE ROW LEVEL SECURITY;
COMMENT ON TABLE impersonation_grants IS NULL;

DROP POLICY IF EXISTS rls_org_operator_org_roles ON operator_org_roles;
ALTER TABLE operator_org_roles NO FORCE ROW LEVEL SECURITY;
ALTER TABLE operator_org_roles DISABLE ROW LEVEL SECURITY;
COMMENT ON TABLE operator_org_roles IS NULL;

DROP POLICY IF EXISTS rls_org_brand_grants ON brand_grants;
ALTER TABLE brand_grants NO FORCE ROW LEVEL SECURITY;
ALTER TABLE brand_grants DISABLE ROW LEVEL SECURITY;
COMMENT ON TABLE brand_grants IS NULL;

DROP POLICY IF EXISTS rls_org_org_invites ON org_invites;
ALTER TABLE org_invites NO FORCE ROW LEVEL SECURITY;
ALTER TABLE org_invites DISABLE ROW LEVEL SECURITY;
COMMENT ON TABLE org_invites IS NULL;
