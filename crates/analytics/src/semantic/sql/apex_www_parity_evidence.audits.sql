WITH audits AS (
  SELECT a.id, a.created_at, a.report, a.target,
    split_part(split_part(split_part(split_part(
      regexp_replace(lower(a.target), '^[a-z]+://([^/?#]*@)?', ''), '/', 1), '?', 1), '#', 1), ':', 1) AS target_host
  FROM audit_runs a
  JOIN projects pj ON pj.id = a.project_id
  WHERE a.project_id = $2 AND pj.org_id = $1 AND COALESCE(pj.organization_id, $1) = $1
    AND a.org_id = $1 AND a.created_at >= $3 AND a.created_at < $4
), ranked AS (
  SELECT d.target, d.target_host, d.report, regexp_replace(d.target_host, '^www\.', '') AS domain,
    row_number() OVER (PARTITION BY d.target_host ORDER BY d.created_at DESC, d.id DESC) AS position
  FROM audits d
), pages AS (
  SELECT k.target, k.target_host, page.value AS body
  FROM ranked k
  LEFT JOIN LATERAL jsonb_array_elements(
    CASE WHEN jsonb_typeof(k.report -> 'pages') = 'array' THEN k.report -> 'pages' ELSE '[]'::jsonb END
  ) AS page ON true
  WHERE k.position = 1 AND k.domain <> ''
    AND ($5::text IS NULL OR k.domain = $5::text OR k.domain LIKE 'xn--%' OR k.domain ~ '[^a-z0-9.-]')
)
SELECT p.target, p.target_host,
  CASE WHEN jsonb_typeof(p.body -> 'url') = 'string' THEN p.body ->> 'url' END AS page_url,
  CASE
    WHEN p.body -> 'findings' @> '[{"rule_id":"identity.canonical_url","status":"pass"}]'::jsonb THEN 'declared'
    WHEN p.body -> 'findings' @> '[{"rule_id":"identity.canonical_url"}]'::jsonb THEN 'missing'
  END AS canonical,
  COUNT(p.body) AS pages
FROM pages p
GROUP BY 1, 2, 3, 4
ORDER BY 1, 2, 3, 4
