WITH runs AS (
  SELECT r.id, r.provider_identity
  FROM prompt_runs r
  JOIN prompts p ON p.id = r.prompt_id
  JOIN projects pj ON pj.id = p.project_id
  WHERE p.project_id = $2 AND pj.org_id = $1 AND COALESCE(pj.organization_id, $1) = $1
    AND COALESCE(p.organization_id, $1) = $1 AND p.org_id = $1
    AND COALESCE(r.organization_id, $1) = $1 AND r.org_id = $1 AND r.status = 'ok'
    AND r.started_at >= $3 AND r.started_at < $4
), read AS (
  SELECT r.provider_identity AS provider, c.frequency,
    regexp_replace(lower(c.domain), '\.$', '') AS domain,
    CASE WHEN lower(c.url) LIKE 'http://%' OR lower(c.url) LIKE 'https://%'
      THEN regexp_replace(regexp_replace(regexp_replace(regexp_replace(
        lower(c.url), '^https?:[/\\]+([^/?#\\]*@)?', ''), '[/?#\\].*$', ''), ':[0-9]*$', ''), '\.$', '')
    END AS url_host
  FROM citations c
  JOIN runs r ON r.id = c.prompt_run_id
  WHERE COALESCE(c.organization_id, $1) = $1 AND c.org_id = $1
), cited AS (
  SELECT d.provider, d.frequency,
    CASE WHEN d.url_host <> '' THEN d.url_host ELSE d.domain END AS host
  FROM read d
)
SELECT x.host, x.provider, SUM(x.frequency)::bigint AS citations
FROM cited x
WHERE x.host = ANY($5::text[])
GROUP BY 1, 2
ORDER BY 1, 2
