WITH audits AS (
  SELECT a.id, a.created_at, a.report, a.target,
    translate(a.target, 'ABCDEFGHIJKLMNOPQRSTUVWXYZ', 'abcdefghijklmnopqrstuvwxyz') AS folded
  FROM audit_runs a
  JOIN projects pj ON pj.id = a.project_id
  WHERE a.project_id = $2 AND pj.org_id = $1 AND COALESCE(pj.organization_id, $1) = $1
    AND a.org_id = $1 AND a.created_at >= $3 AND a.created_at < $4
), keyed AS (
  SELECT d.id, d.created_at, d.report, d.target,
    CASE WHEN d.folded ~ '[\t\n\r]' THEN d.target
      ELSE regexp_replace(regexp_replace(regexp_replace(regexp_replace(
        d.folded, '^https?:[/\\]+([^/?#\\]*@)?', ''), '[/?#\\].*$', ''), ':[0123456789]*$', ''), '([^.])[.]$', '\1')
    END AS host_key
  FROM audits d
  WHERE d.folded LIKE 'http://%' OR d.folded LIKE 'https://%'
), ranked AS (
  SELECT k.id, k.created_at, k.target, k.report,
    row_number() OVER (PARTITION BY k.host_key ORDER BY k.created_at DESC, k.id DESC) AS position
  FROM keyed k
  WHERE k.host_key <> ''
    AND ($5::text IS NULL OR regexp_replace(k.host_key, '^www\.', '') = $5::text
      OR k.host_key ~ '[^abcdefghijklmnopqrstuvwxyz0123456789.-]|\.$|(^|\.)(0x[0123456789abcdef]*|[0123456789]+)$')
), pages AS (
  SELECT k.id, k.created_at, k.target, page.value AS body,
    CASE WHEN jsonb_typeof(page.value -> 'url') = 'string' THEN page.value ->> 'url' END AS url
  FROM ranked k
  LEFT JOIN LATERAL jsonb_array_elements(
    CASE WHEN jsonb_typeof(k.report -> 'pages') = 'array' THEN k.report -> 'pages' ELSE '[]'::jsonb END
  ) AS page ON true
  WHERE k.position = 1
), page_keys AS (
  SELECT p.id, p.created_at, p.target, p.body, p.url,
    translate(p.url, 'ABCDEFGHIJKLMNOPQRSTUVWXYZ', 'abcdefghijklmnopqrstuvwxyz') AS folded
  FROM pages p
)
SELECT g.id AS audit_id, g.created_at, g.target,
  CASE WHEN g.folded LIKE 'http://%' OR g.folded LIKE 'https://%'
    THEN CASE WHEN g.folded ~ '[\t\n\r]' THEN g.url
      ELSE regexp_replace(regexp_replace(regexp_replace(regexp_replace(
        g.folded, '^https?:[/\\]+([^/?#\\]*@)?', ''), '[/?#\\].*$', ''), ':[0123456789]*$', ''), '([^.])[.]$', '\1')
    END
  END AS page_host_key,
  CASE
    WHEN g.body -> 'findings' @> '[{"rule_id":"identity.canonical_url","status":"pass"}]'::jsonb THEN 'declared'
    WHEN g.body -> 'findings' @> '[{"rule_id":"identity.canonical_url"}]'::jsonb THEN 'missing'
  END AS canonical,
  COUNT(g.body) AS pages
FROM page_keys g
GROUP BY 1, 2, 3, 4, 5
ORDER BY 2 DESC, 1 DESC, 4, 5
