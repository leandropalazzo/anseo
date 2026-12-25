-- Rollback statements for migration 20261225000000_enable_rls_provisioning_tables.sql.
--
-- NOT a migration: this file lives outside crates/storage/migrations and is
-- never applied automatically. The repository's migrations are forward-only;
-- withdrawing these changes in a deployed database means shipping these
-- statements, after review, as a new forward migration.
--
-- Rehearsed against a scratch database by
-- crates/storage/tests/provisioning_saga_rls.rs::rollback_statements_restore_previous_state.
--
-- After applying these statements the database is in the state it was in
-- before migration 20261225000000:
--   - FORCE ROW LEVEL SECURITY on both tables (preserved from prior migrations)
--   - NO ENABLE ROW LEVEL SECURITY (the ENABLE is reversed by DISABLE below)
--   - Original two policies per table with the old expression
--     (current_setting('app.org', true)::uuid, without NULLIF)
--   - No token-lookup policy on org_provisioning_sagas

-- ---------------------------------------------------------------------------
-- org_provisioning_sagas: reverse ENABLE, drop new policies, restore old ones
-- ---------------------------------------------------------------------------

DROP POLICY IF EXISTS rls_org_provisioning_sagas           ON org_provisioning_sagas;
DROP POLICY IF EXISTS rls_org_insert_provisioning_sagas    ON org_provisioning_sagas;
DROP POLICY IF EXISTS rls_token_lookup_provisioning_sagas  ON org_provisioning_sagas;

ALTER TABLE org_provisioning_sagas DISABLE ROW LEVEL SECURITY;

COMMENT ON TABLE org_provisioning_sagas IS NULL;

-- Restore original policies from migration 20260619110000_org_provisioning_sagas_rls.sql.
CREATE POLICY rls_org_provisioning_sagas ON org_provisioning_sagas
    USING (org_id = current_setting('app.org', true)::uuid);

CREATE POLICY rls_org_insert_provisioning_sagas ON org_provisioning_sagas
    FOR INSERT
    WITH CHECK (org_id = current_setting('app.org', true)::uuid);

-- ---------------------------------------------------------------------------
-- operator_notifications: reverse ENABLE, drop new policies, restore old ones
-- ---------------------------------------------------------------------------

DROP POLICY IF EXISTS rls_org_operator_notifications        ON operator_notifications;
DROP POLICY IF EXISTS rls_org_insert_operator_notifications ON operator_notifications;

ALTER TABLE operator_notifications DISABLE ROW LEVEL SECURITY;

COMMENT ON TABLE operator_notifications IS NULL;

-- Restore original policies from migration 20260619120000_operator_notifications.sql.
CREATE POLICY rls_org_operator_notifications ON operator_notifications
    USING (org_id = current_setting('app.org', true)::uuid);

CREATE POLICY rls_org_insert_operator_notifications ON operator_notifications
    FOR INSERT
    WITH CHECK (org_id = current_setting('app.org', true)::uuid);
