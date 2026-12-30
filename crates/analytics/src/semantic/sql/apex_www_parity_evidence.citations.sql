WITH runs AS (
  SELECT r.id, r.provider_identity
  FROM prompt_runs r
  JOIN prompts p ON p.id = r.prompt_id
  JOIN projects pj ON pj.id = p.project_id
  WHERE p.project_id = $2 AND pj.org_id = $1 AND COALESCE(pj.organization_id, $1) = $1
    AND COALESCE(p.organization_id, $1) = $1 AND p.org_id = $1
    AND COALESCE(r.organization_id, $1) = $1 AND r.org_id = $1 AND r.status = 'ok'
    AND r.started_at >= $3 AND r.started_at < $4
    AND ($5::text IS NULL OR $5::text IS NOT NULL)
)
SELECT CASE WHEN lower(c.url) LIKE 'http://%' OR lower(c.url) LIKE 'https://%'
    THEN split_part(split_part(split_part(split_part(
      regexp_replace(lower(c.url), '^https?://([^/?#]*@)?', ''), '/', 1), '?', 1), '#', 1), ':', 1)
  END AS url_host,
  lower(c.domain) AS domain,
  r.provider_identity AS provider,
  SUM(c.frequency)::bigint AS citations
FROM citations c
JOIN runs r ON r.id = c.prompt_run_id
WHERE COALESCE(c.organization_id, $1) = $1 AND c.org_id = $1
GROUP BY 1, 2, 3
ORDER BY 1, 2, 3
