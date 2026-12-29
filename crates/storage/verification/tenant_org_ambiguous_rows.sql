-- Story 70.2 — rows of hosted projects that are not attributed to the project's
-- organization, counted per table. These are the rows the backfill
-- (migration 20261229031000) reports as ambiguous and leaves unchanged.
--
-- Run it as the migration role (the table owner):
--   psql "$MIGRATION_DATABASE_URL" -f tenant_org_ambiguous_rows.sql
--
-- Seeing across organizations needs a temporary SELECT policy for that role.
-- The transaction rolls back, so nothing is left behind and no data changes. A
-- role that does not own the tables gets an error, never an empty report.

BEGIN;

DO $$
DECLARE
    tbl TEXT;
BEGIN
    FOREACH tbl IN ARRAY ARRAY[
        'projects', 'prompts', 'schedules', 'webhooks', 'notification_targets', 'api_keys',
        'benchmark_consent', 'contributions', 'recommendations', 'audit_runs', 'alert_rules',
        'prompt_runs', 'schedule_ticks', 'webhook_deliveries', 'mentions', 'citations',
        'anonymous_contributions', 'extracted_claims', 'brand_ground_truth_facts'
    ] LOOP
        EXECUTE format(
            'CREATE POLICY tenant_verify_70_2 ON %I FOR SELECT TO CURRENT_USER USING (true)',
            tbl
        );
    END LOOP;
END $$;

-- owner:    the row's owning-organization column.
-- declared: every organization_id on the row and on its parents.
WITH rows (table_name, project_id, owner, declared) AS (
    SELECT 'projects', p.id, p.org_id, ARRAY[]::uuid[] FROM projects p
    UNION ALL
    SELECT 'prompts', x.project_id, x.org_id, ARRAY[x.organization_id] FROM prompts x
    UNION ALL
    SELECT 'schedules', x.project_id, x.org_id, ARRAY[x.organization_id] FROM schedules x
    UNION ALL
    SELECT 'webhooks', x.project_id, x.org_id, ARRAY[x.organization_id] FROM webhooks x
    UNION ALL
    SELECT 'notification_targets', x.project_id, x.org_id, ARRAY[x.organization_id]
      FROM notification_targets x
    UNION ALL
    SELECT 'api_keys', x.project_id, x.org_id, ARRAY[x.organization_id] FROM api_keys x
    UNION ALL
    SELECT 'benchmark_consent', x.project_id, x.org_id, ARRAY[x.organization_id]
      FROM benchmark_consent x
    UNION ALL
    SELECT 'contributions', x.project_id, x.org_id, ARRAY[b.organization_id]
      FROM contributions x JOIN benchmark_consent b ON b.id = x.consent_record_id
    UNION ALL
    SELECT 'recommendations', x.project_id, x.org_id, ARRAY[]::uuid[] FROM recommendations x
    UNION ALL
    SELECT 'audit_runs', x.project_id, x.org_id, ARRAY[]::uuid[] FROM audit_runs x
    UNION ALL
    SELECT 'alert_rules', x.project_id, x.org_id, ARRAY[]::uuid[] FROM alert_rules x
    UNION ALL
    SELECT 'prompt_runs', p.project_id, r.org_id, ARRAY[r.organization_id, p.organization_id]
      FROM prompt_runs r JOIN prompts p ON p.id = r.prompt_id
    UNION ALL
    SELECT 'schedule_ticks', s.project_id, t.org_id, ARRAY[t.organization_id, s.organization_id]
      FROM schedule_ticks t JOIN schedules s ON s.id = t.schedule_id
    UNION ALL
    SELECT 'webhook_deliveries', h.project_id, d.org_id,
           ARRAY[d.organization_id, h.organization_id]
      FROM webhook_deliveries d JOIN webhooks h ON h.id = d.webhook_id
    UNION ALL
    SELECT 'mentions', p.project_id, x.org_id,
           ARRAY[x.organization_id, r.organization_id, p.organization_id]
      FROM mentions x
      JOIN prompt_runs r ON r.id = x.prompt_run_id
      JOIN prompts p ON p.id = r.prompt_id
    UNION ALL
    SELECT 'citations', p.project_id, x.org_id,
           ARRAY[x.organization_id, r.organization_id, p.organization_id]
      FROM citations x
      JOIN prompt_runs r ON r.id = x.prompt_run_id
      JOIN prompts p ON p.id = r.prompt_id
    UNION ALL
    SELECT 'anonymous_contributions', x.project_id, x.org_id,
           ARRAY[b.organization_id, r.organization_id, p.organization_id]
      FROM anonymous_contributions x
      JOIN benchmark_consent b ON b.id = x.consent_record_id
      JOIN prompt_runs r ON r.id = x.prompt_run_id
      JOIN prompts p ON p.id = r.prompt_id
    UNION ALL
    SELECT 'extracted_claims', p.project_id, c.organization_id,
           ARRAY[r.organization_id, p.organization_id]
      FROM extracted_claims c
      JOIN prompt_runs r ON r.id = c.prompt_run_id
      JOIN prompts p ON p.id = r.prompt_id
    UNION ALL
    SELECT 'brand_ground_truth_facts', f.project_id, f.organization_id, ARRAY[]::uuid[]
      FROM brand_ground_truth_facts f
)
-- hosted:   each hosted project and its owner: organization_id, or org_id when
--           organization_id is NULL and org_id is not the default organization.
, hosted (project_id, owner) AS (
    SELECT p.id, COALESCE(p.organization_id, p.org_id)
      FROM projects p
     WHERE p.organization_id IS NOT NULL
        OR p.org_id <> (SELECT id FROM organizations WHERE slug = 'default')
)
SELECT r.table_name::text, count(*) AS ambiguous_rows
  FROM rows r
  JOIN hosted h ON h.project_id = r.project_id
 WHERE r.owner IS DISTINCT FROM h.owner
    OR EXISTS (SELECT 1 FROM unnest(r.declared) d WHERE d <> h.owner)
    OR NOT EXISTS (SELECT 1 FROM organizations o WHERE o.id = h.owner)
 GROUP BY r.table_name
 ORDER BY r.table_name;

ROLLBACK;
