-- Story 70.2 — rows are now stamped with their owning organization (writes and
-- the 20261229031000 backfill), so the SELECT-only app.analytics_read policies
-- of 20261229025000 are no longer needed.

DROP POLICY IF EXISTS rls_analytics_projects ON projects;
DROP POLICY IF EXISTS rls_analytics_prompts ON prompts;
DROP POLICY IF EXISTS rls_analytics_prompt_runs ON prompt_runs;
DROP POLICY IF EXISTS rls_analytics_mentions ON mentions;
DROP POLICY IF EXISTS rls_analytics_citations ON citations;
DROP POLICY IF EXISTS rls_analytics_audit_runs ON audit_runs;
DROP POLICY IF EXISTS rls_analytics_extracted_claims ON extracted_claims;
DROP POLICY IF EXISTS rls_analytics_brand_ground_truth_facts ON brand_ground_truth_facts;
