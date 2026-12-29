WITH audits AS (
  SELECT regexp_replace(split_part(split_part(regexp_replace(lower(a.target), '^[a-z]+://', ''), '/', 1), ':', 1), '^www\.', '') AS domain, a.overall_score, a.created_at, a.id
  FROM audit_runs a
  JOIN projects pj ON pj.id = a.project_id
  WHERE a.project_id = $2 AND COALESCE(pj.organization_id, pj.org_id) = $1
    AND a.org_id IN ($1, (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1)) AND a.created_at >= $3 AND a.created_at < $4
), ranked AS (
  SELECT d.domain, d.overall_score,
    row_number() OVER (PARTITION BY d.domain ORDER BY d.created_at DESC, d.id DESC) AS position
  FROM audits d
), runs AS (
  SELECT r.id, r.provider, r.provider_identity, r.started_at, p.name AS prompt_name
  FROM prompt_runs r
  JOIN prompts p ON p.id = r.prompt_id
  JOIN projects pj ON pj.id = p.project_id
  WHERE p.project_id = $2 AND COALESCE(pj.organization_id, pj.org_id) = $1
    AND COALESCE(p.organization_id, $1) = $1 AND p.org_id IN ($1, (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1))
    AND COALESCE(r.organization_id, $1) = $1 AND r.org_id IN ($1, (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1)) AND r.status = 'ok'
    AND r.started_at >= $3 AND r.started_at < $4
), cited AS (
  SELECT c.prompt_run_id, regexp_replace(lower(c.domain), '^www\.', '') AS domain
  FROM citations c
  JOIN runs r ON r.id = c.prompt_run_id
  WHERE COALESCE(c.organization_id, $1) = $1 AND c.org_id IN ($1, (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1))
)
SELECT k.domain, k.overall_score AS readiness_score,
  (SELECT COUNT(*) FROM runs) AS total_runs,
  COUNT(DISTINCT x.prompt_run_id) AS citing_runs
FROM ranked k
LEFT JOIN cited x ON x.domain = k.domain
WHERE k.position = 1 AND ($5::text IS NULL OR k.domain = $5::text)
GROUP BY k.domain, k.overall_score
ORDER BY k.domain
