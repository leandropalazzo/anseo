-- Story 57.18 — Enable row-level security on org_provisioning_sagas and
-- operator_notifications; recreate their policies with the NULLIF-safe
-- expression; add a narrow token-lookup policy for the verify-email flow.
--
-- Context: migrations 20260619110000 and 20260619120000 set FORCE ROW LEVEL
-- SECURITY and created policies on these tables but omitted ENABLE ROW LEVEL
-- SECURITY, so the policies were inert (unenforced). This migration activates
-- them and fixes the policy expressions to use NULLIF(current_setting(...), '')
-- (the same pattern used by 20261214210000_org_scoped_tables_rls.sql), which
-- prevents ''::uuid errors on a pooled connection whose previous transaction
-- left app.org as the empty string.
--
-- Policy shape (org_provisioning_sagas):
--
--   1. rls_org_provisioning_sagas (FOR ALL)
--      USING / WITH CHECK: org_id = NULLIF(current_setting('app.org', true), '')::uuid
--      Standard tenant-isolation policy; every query that knows the org runs
--      inside begin_in_org, which sets app.org transaction-locally.
--
--   2. rls_org_insert_provisioning_sagas (FOR INSERT WITH CHECK)
--      WITH CHECK: org_id = NULLIF(current_setting('app.org', true), '')::uuid
--      Supplementary INSERT-specific guard (kept for structural parity with
--      the prior migration).
--
--   3. rls_token_lookup_provisioning_sagas (FOR SELECT)
--      USING: id   = NULLIF(current_setting('app.saga_lookup_id', true), '')::uuid
--             AND verify_token_hash
--               = NULLIF(current_setting('app.token_hash', true), '')
--      Narrow capability policy for the verify-email flow, where the org is not
--      yet known. Possession of the cryptographically random token (SHA-256 of a
--      UUID, stored only as a hash) is the access capability. The GUCs are set
--      transaction-locally by ProvisioningSagaRepo::get_by_token before the
--      SELECT, so they never outlive the transaction. Fail-closed: unset GUCs
--      produce NULL comparisons that return false, exposing no rows. This policy
--      does NOT apply to INSERT/UPDATE/DELETE; those require app.org to be set.
--      No BYPASSRLS, no USING(true), no SECURITY DEFINER function.
--
-- Policy shape (operator_notifications):
--
--   4. rls_org_operator_notifications (FOR ALL)
--      USING / WITH CHECK: org_id = NULLIF(current_setting('app.org', true), '')::uuid
--
--   5. rls_org_insert_operator_notifications (FOR INSERT WITH CHECK)
--      WITH CHECK: org_id = NULLIF(current_setting('app.org', true), '')::uuid
--
-- FORCE ROW LEVEL SECURITY is preserved (already set by prior migrations).
--
-- Safe on existing data: ENABLE ROW LEVEL SECURITY neither rewrites nor
-- validates existing rows; no column, constraint, grant or role changes.
--
-- Rollback: reverse statements live in
-- crates/storage/rollback/20261225000000_enable_rls_provisioning_tables.sql
-- (not a migration, never applied automatically) and are rehearsed by
-- crates/storage/tests/provisioning_saga_rls.rs.

-- ---------------------------------------------------------------------------
-- org_provisioning_sagas
-- ---------------------------------------------------------------------------

ALTER TABLE org_provisioning_sagas ENABLE ROW LEVEL SECURITY;

-- Drop old policies (expression lacked NULLIF; replace with safe versions).
DROP POLICY IF EXISTS rls_org_provisioning_sagas        ON org_provisioning_sagas;
DROP POLICY IF EXISTS rls_org_insert_provisioning_sagas ON org_provisioning_sagas;

-- Standard tenant-isolation policy (FOR ALL covers SELECT/INSERT/UPDATE/DELETE).
CREATE POLICY rls_org_provisioning_sagas ON org_provisioning_sagas
    FOR ALL
    USING      (org_id = NULLIF(current_setting('app.org', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('app.org', true), '')::uuid);

-- Supplementary INSERT guard (structural parity with prior migration).
CREATE POLICY rls_org_insert_provisioning_sagas ON org_provisioning_sagas
    FOR INSERT
    WITH CHECK (org_id = NULLIF(current_setting('app.org', true), '')::uuid);

-- Narrow token-lookup policy: permits reading a single saga row when the
-- caller presents the correct saga_id (via app.saga_lookup_id) and token
-- hash (via app.token_hash). Both GUCs must be set; unset/empty → no rows.
-- FOR SELECT only: writes still require app.org via the policy above.
CREATE POLICY rls_token_lookup_provisioning_sagas ON org_provisioning_sagas
    FOR SELECT
    USING (
        id              = NULLIF(current_setting('app.saga_lookup_id', true), '')::uuid
        AND verify_token_hash
                        = NULLIF(current_setting('app.token_hash',      true), '')
    );

COMMENT ON TABLE org_provisioning_sagas IS
    'Row-level security enabled and forced by migration 20261225000000; '
    'app.org must be set transaction-locally to org_id for all DML. '
    'get_by_token may set app.saga_lookup_id + app.token_hash instead (narrow capability policy).';

-- ---------------------------------------------------------------------------
-- operator_notifications
-- ---------------------------------------------------------------------------

ALTER TABLE operator_notifications ENABLE ROW LEVEL SECURITY;

-- Drop old policies (expression lacked NULLIF; replace with safe versions).
DROP POLICY IF EXISTS rls_org_operator_notifications        ON operator_notifications;
DROP POLICY IF EXISTS rls_org_insert_operator_notifications ON operator_notifications;

CREATE POLICY rls_org_operator_notifications ON operator_notifications
    FOR ALL
    USING      (org_id = NULLIF(current_setting('app.org', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('app.org', true), '')::uuid);

CREATE POLICY rls_org_insert_operator_notifications ON operator_notifications
    FOR INSERT
    WITH CHECK (org_id = NULLIF(current_setting('app.org', true), '')::uuid);

COMMENT ON TABLE operator_notifications IS
    'Row-level security enabled and forced by migration 20261225000000; '
    'app.org must be set transaction-locally to org_id.';
