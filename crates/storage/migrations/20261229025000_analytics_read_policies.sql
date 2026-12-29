-- Story 69.2 — adds SELECT-only row-level security policies to the tables
-- the analytics recipes read. They apply while app.analytics_read is 'on' and
-- expose rows owned by app.org through projects, including rows whose org_id
-- is the default organization.

CREATE POLICY rls_analytics_projects ON projects FOR SELECT USING (
    current_setting('app.analytics_read', true) = 'on'
    AND projects.organization_id = NULLIF(current_setting('app.org', true), '')::uuid
);

CREATE POLICY rls_analytics_prompts ON prompts FOR SELECT USING (
    current_setting('app.analytics_read', true) = 'on'
    AND prompts.org_id = (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1)
    AND (prompts.organization_id IS NULL OR prompts.organization_id = NULLIF(current_setting('app.org', true), '')::uuid)
    AND EXISTS (
        SELECT 1 FROM projects pj
         WHERE pj.id = prompts.project_id
           AND COALESCE(pj.organization_id, pj.org_id) = NULLIF(current_setting('app.org', true), '')::uuid
    )
);

CREATE POLICY rls_analytics_prompt_runs ON prompt_runs FOR SELECT USING (
    current_setting('app.analytics_read', true) = 'on'
    AND prompt_runs.org_id = (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1)
    AND (prompt_runs.organization_id IS NULL OR prompt_runs.organization_id = NULLIF(current_setting('app.org', true), '')::uuid)
    AND EXISTS (
        SELECT 1
          FROM prompts p
          JOIN projects pj ON pj.id = p.project_id
         WHERE p.id = prompt_runs.prompt_id
           AND COALESCE(pj.organization_id, pj.org_id) = NULLIF(current_setting('app.org', true), '')::uuid
           AND COALESCE(p.organization_id, NULLIF(current_setting('app.org', true), '')::uuid) = NULLIF(current_setting('app.org', true), '')::uuid AND p.org_id IN (NULLIF(current_setting('app.org', true), '')::uuid, (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1))
    )
);

CREATE POLICY rls_analytics_mentions ON mentions FOR SELECT USING (
    current_setting('app.analytics_read', true) = 'on'
    AND mentions.org_id = (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1)
    AND (mentions.organization_id IS NULL OR mentions.organization_id = NULLIF(current_setting('app.org', true), '')::uuid)
    AND EXISTS (
        SELECT 1
          FROM prompt_runs r
          JOIN prompts p ON p.id = r.prompt_id
          JOIN projects pj ON pj.id = p.project_id
         WHERE r.id = mentions.prompt_run_id
           AND COALESCE(pj.organization_id, pj.org_id) = NULLIF(current_setting('app.org', true), '')::uuid
           AND COALESCE(p.organization_id, NULLIF(current_setting('app.org', true), '')::uuid) = NULLIF(current_setting('app.org', true), '')::uuid AND p.org_id IN (NULLIF(current_setting('app.org', true), '')::uuid, (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1))
           AND COALESCE(r.organization_id, NULLIF(current_setting('app.org', true), '')::uuid) = NULLIF(current_setting('app.org', true), '')::uuid AND r.org_id IN (NULLIF(current_setting('app.org', true), '')::uuid, (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1))
    )
);

CREATE POLICY rls_analytics_citations ON citations FOR SELECT USING (
    current_setting('app.analytics_read', true) = 'on'
    AND citations.org_id = (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1)
    AND (citations.organization_id IS NULL OR citations.organization_id = NULLIF(current_setting('app.org', true), '')::uuid)
    AND EXISTS (
        SELECT 1
          FROM prompt_runs r
          JOIN prompts p ON p.id = r.prompt_id
          JOIN projects pj ON pj.id = p.project_id
         WHERE r.id = citations.prompt_run_id
           AND COALESCE(pj.organization_id, pj.org_id) = NULLIF(current_setting('app.org', true), '')::uuid
           AND COALESCE(p.organization_id, NULLIF(current_setting('app.org', true), '')::uuid) = NULLIF(current_setting('app.org', true), '')::uuid AND p.org_id IN (NULLIF(current_setting('app.org', true), '')::uuid, (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1))
           AND COALESCE(r.organization_id, NULLIF(current_setting('app.org', true), '')::uuid) = NULLIF(current_setting('app.org', true), '')::uuid AND r.org_id IN (NULLIF(current_setting('app.org', true), '')::uuid, (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1))
    )
);

CREATE POLICY rls_analytics_audit_runs ON audit_runs FOR SELECT USING (
    current_setting('app.analytics_read', true) = 'on'
    AND audit_runs.org_id = (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1)
    AND EXISTS (
        SELECT 1 FROM projects pj
         WHERE pj.id = audit_runs.project_id
           AND COALESCE(pj.organization_id, pj.org_id) = NULLIF(current_setting('app.org', true), '')::uuid
    )
);

CREATE POLICY rls_analytics_extracted_claims ON extracted_claims FOR SELECT USING (
    current_setting('app.analytics_read', true) = 'on'
    AND extracted_claims.organization_id IS NULL AND extracted_claims.tenant_id IS NULL
    AND EXISTS (
        SELECT 1
          FROM prompt_runs r
          JOIN prompts p ON p.id = r.prompt_id
          JOIN projects pj ON pj.id = p.project_id
         WHERE r.id = extracted_claims.prompt_run_id
           AND COALESCE(pj.organization_id, pj.org_id) = NULLIF(current_setting('app.org', true), '')::uuid
           AND COALESCE(p.organization_id, NULLIF(current_setting('app.org', true), '')::uuid) = NULLIF(current_setting('app.org', true), '')::uuid AND p.org_id IN (NULLIF(current_setting('app.org', true), '')::uuid, (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1))
           AND COALESCE(r.organization_id, NULLIF(current_setting('app.org', true), '')::uuid) = NULLIF(current_setting('app.org', true), '')::uuid AND r.org_id IN (NULLIF(current_setting('app.org', true), '')::uuid, (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1))
    )
);

CREATE POLICY rls_analytics_brand_ground_truth_facts ON brand_ground_truth_facts FOR SELECT USING (
    current_setting('app.analytics_read', true) = 'on'
    AND brand_ground_truth_facts.organization_id IS NULL AND brand_ground_truth_facts.tenant_id IS NULL
    AND EXISTS (
        SELECT 1 FROM projects pj
         WHERE pj.id = brand_ground_truth_facts.project_id
           AND COALESCE(pj.organization_id, pj.org_id) = NULLIF(current_setting('app.org', true), '')::uuid
    )
);
