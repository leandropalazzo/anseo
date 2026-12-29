WITH runs AS (
  SELECT r.id, r.provider, r.provider_identity, r.started_at, p.name AS prompt_name
  FROM prompt_runs r
  JOIN prompts p ON p.id = r.prompt_id
  JOIN projects pj ON pj.id = p.project_id
  WHERE p.project_id = $2 AND COALESCE(pj.organization_id, pj.org_id) = $1
    AND COALESCE(p.organization_id, $1) = $1 AND p.org_id IN ($1, (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1))
    AND COALESCE(r.organization_id, $1) = $1 AND r.org_id IN ($1, (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1)) AND r.status = 'ok'
    AND r.started_at >= $3 AND r.started_at < $5
    AND ($6::text[] IS NULL OR r.provider = ANY($6::text[]))
), parts AS (
  SELECT 'provider' AS dimension, r.provider_identity AS key,
    CASE WHEN r.started_at < $4 THEN c.frequency ELSE 0 END AS previous,
    CASE WHEN r.started_at >= $4 THEN c.frequency ELSE 0 END AS current
  FROM runs r
  JOIN citations c ON c.prompt_run_id = r.id AND COALESCE(c.organization_id, $1) = $1 AND c.org_id IN ($1, (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1))
  UNION ALL
  SELECT 'prompt' AS dimension, r.prompt_name AS key,
    CASE WHEN r.started_at < $4 THEN c.frequency ELSE 0 END AS previous,
    CASE WHEN r.started_at >= $4 THEN c.frequency ELSE 0 END AS current
  FROM runs r
  JOIN citations c ON c.prompt_run_id = r.id AND COALESCE(c.organization_id, $1) = $1 AND c.org_id IN ($1, (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1))
  UNION ALL
  SELECT 'domain' AS dimension, lower(c.domain) AS key,
    CASE WHEN r.started_at < $4 THEN c.frequency ELSE 0 END AS previous,
    CASE WHEN r.started_at >= $4 THEN c.frequency ELSE 0 END AS current
  FROM runs r
  JOIN citations c ON c.prompt_run_id = r.id AND COALESCE(c.organization_id, $1) = $1 AND c.org_id IN ($1, (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1))
)
SELECT x.dimension, x.key,
  SUM(x.previous)::bigint AS previous,
  SUM(x.current)::bigint AS current
FROM parts x
GROUP BY x.dimension, x.key
ORDER BY x.dimension, SUM(x.current) - SUM(x.previous), x.key
