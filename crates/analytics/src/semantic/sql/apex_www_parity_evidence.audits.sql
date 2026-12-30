WITH audits AS (
  SELECT a.id, a.created_at, a.report, a.target
  FROM audit_runs a
  JOIN projects pj ON pj.id = a.project_id
  WHERE a.project_id = $2 AND pj.org_id = $1 AND COALESCE(pj.organization_id, $1) = $1
    AND a.org_id = $1 AND a.created_at >= $3 AND a.created_at < $4
    AND ($5::text IS NULL OR $5::text IS NOT NULL)
), ranked AS (
  SELECT d.id, d.created_at, d.target, d.report,
    row_number() OVER (PARTITION BY d.target ORDER BY d.created_at DESC, d.id DESC) AS position
  FROM audits d
), pages AS (
  SELECT k.id, k.created_at, k.target, page.value AS body
  FROM ranked k
  LEFT JOIN LATERAL jsonb_array_elements(
    CASE WHEN jsonb_typeof(k.report -> 'pages') = 'array' THEN k.report -> 'pages' ELSE '[]'::jsonb END
  ) AS page ON true
  WHERE k.position = 1
)
SELECT p.id AS audit_id, p.created_at, p.target,
  CASE WHEN jsonb_typeof(p.body -> 'url') = 'string' THEN p.body ->> 'url' END AS page_url,
  CASE
    WHEN p.body -> 'findings' @> '[{"rule_id":"identity.canonical_url","status":"pass"}]'::jsonb THEN 'declared'
    WHEN p.body -> 'findings' @> '[{"rule_id":"identity.canonical_url"}]'::jsonb THEN 'missing'
  END AS canonical,
  COUNT(p.body) AS pages
FROM pages p
GROUP BY 1, 2, 3, 4, 5
ORDER BY 2, 1, 4, 5
