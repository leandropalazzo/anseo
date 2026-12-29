WITH runs AS (
  SELECT r.id, r.provider, r.provider_identity, r.started_at, p.name AS prompt_name
  FROM prompt_runs r
  JOIN prompts p ON p.id = r.prompt_id
  JOIN projects pj ON pj.id = p.project_id
  WHERE p.project_id = $2 AND COALESCE(pj.organization_id, pj.org_id) = $1
    AND COALESCE(p.organization_id, $1) = $1 AND p.org_id IN ($1, (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1))
    AND COALESCE(r.organization_id, $1) = $1 AND r.org_id IN ($1, (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1)) AND r.status = 'ok'
    AND r.started_at >= $3 AND r.started_at < $4
    AND ($5::text[] IS NULL OR r.provider = ANY($5::text[]))
)
SELECT COUNT(DISTINCT m.prompt_run_id) AS competitor_runs
FROM runs r
JOIN mentions m ON m.prompt_run_id = r.id AND COALESCE(m.organization_id, $1) = $1 AND m.org_id IN ($1, (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1))
JOIN projects pj ON pj.id = $2 AND COALESCE(pj.organization_id, pj.org_id) = $1
WHERE lower(m.entity) <> lower(pj.name)
