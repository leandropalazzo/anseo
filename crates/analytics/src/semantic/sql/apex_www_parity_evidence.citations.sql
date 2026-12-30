WITH audited AS (
  SELECT DISTINCT regexp_replace(split_part(split_part(regexp_replace(lower(a.target), '^[a-z]+://', ''), '/', 1), ':', 1), '^www\.', '') AS domain
  FROM audit_runs a
  JOIN projects pj ON pj.id = a.project_id
  WHERE a.project_id = $2 AND pj.org_id = $1 AND COALESCE(pj.organization_id, $1) = $1
    AND a.org_id = $1 AND a.created_at >= $3 AND a.created_at < $4
), runs AS (
  SELECT r.id, r.provider_identity
  FROM prompt_runs r
  JOIN prompts p ON p.id = r.prompt_id
  JOIN projects pj ON pj.id = p.project_id
  WHERE p.project_id = $2 AND pj.org_id = $1 AND COALESCE(pj.organization_id, $1) = $1
    AND COALESCE(p.organization_id, $1) = $1 AND p.org_id = $1
    AND COALESCE(r.organization_id, $1) = $1 AND r.org_id = $1 AND r.status = 'ok'
    AND r.started_at >= $3 AND r.started_at < $4
), cited AS (
  SELECT r.provider_identity AS provider, c.frequency,
    CASE WHEN lower(c.url) LIKE 'http://%' OR lower(c.url) LIKE 'https://%'
      THEN split_part(split_part(split_part(split_part(
        regexp_replace(lower(c.url), '^https?://([^/?#]*@)?', ''), '/', 1), '?', 1), '#', 1), ':', 1)
      ELSE lower(c.domain)
    END AS host
  FROM citations c
  JOIN runs r ON r.id = c.prompt_run_id
  WHERE COALESCE(c.organization_id, $1) = $1 AND c.org_id = $1
)
SELECT d.domain,
  CASE WHEN x.host = d.domain THEN 'apex' ELSE 'www' END AS variant,
  x.provider,
  SUM(x.frequency)::bigint AS citations
FROM audited d
JOIN cited x ON regexp_replace(x.host, '^www\.', '') = d.domain
WHERE ($5::text IS NULL OR d.domain = $5::text)
GROUP BY 1, 2, 3
ORDER BY 1, 2, 3
