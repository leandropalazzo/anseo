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
), brand_domains AS (
  SELECT DISTINCT lower(c.domain) AS domain
  FROM runs r
  JOIN mentions m ON m.prompt_run_id = r.id AND COALESCE(m.organization_id, $1) = $1 AND m.org_id IN ($1, (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1))
  JOIN projects pj ON pj.id = $2 AND COALESCE(pj.organization_id, pj.org_id) = $1
  JOIN citations c ON c.prompt_run_id = r.id AND COALESCE(c.organization_id, $1) = $1 AND c.org_id IN ($1, (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1))
  WHERE lower(m.entity) = lower(pj.name)
)
SELECT lower(c.domain) AS domain, m.entity AS competitor,
  SUM(c.frequency)::bigint AS citations
FROM runs r
JOIN mentions m ON m.prompt_run_id = r.id AND COALESCE(m.organization_id, $1) = $1 AND m.org_id IN ($1, (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1))
JOIN projects pj ON pj.id = $2 AND COALESCE(pj.organization_id, pj.org_id) = $1
JOIN citations c ON c.prompt_run_id = r.id AND COALESCE(c.organization_id, $1) = $1 AND c.org_id IN ($1, (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1))
WHERE lower(m.entity) <> lower(pj.name)
  AND NOT EXISTS (SELECT 1 FROM brand_domains b WHERE b.domain = lower(c.domain))
GROUP BY 1, 2
ORDER BY 1, 2
