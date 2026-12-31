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
  SELECT r.provider_identity AS provider, c.frequency, c.url,
    translate(c.url, 'ABCDEFGHIJKLMNOPQRSTUVWXYZ', 'abcdefghijklmnopqrstuvwxyz') AS url_folded,
    regexp_replace(translate(c.domain, 'ABCDEFGHIJKLMNOPQRSTUVWXYZ', 'abcdefghijklmnopqrstuvwxyz'),
      '([^.])[.]$', '\1') AS domain_key
  FROM citations c
  JOIN runs r ON r.id = c.prompt_run_id
  WHERE COALESCE(c.organization_id, $1) = $1 AND c.org_id = $1
), split AS (
  SELECT d.provider, d.frequency, d.domain_key,
    CASE WHEN d.url_folded LIKE 'http://%' OR d.url_folded LIKE 'https://%'
      THEN CASE WHEN d.url_folded ~ '[\t\n\r]' THEN d.url
        ELSE regexp_replace(regexp_replace(regexp_replace(regexp_replace(
          d.url_folded, '^https?:[/\\]+([^/?#\\]*@)?', ''), '[/?#\\].*$', ''), ':[0123456789]*$', ''), '([^.])[.]$', '\1')
      END
    END AS url_key
  FROM read d
), cited AS (
  SELECT s.provider, s.frequency,
    CASE WHEN s.url_key <> '' THEN s.url_key ELSE s.domain_key END AS host_key
  FROM split s
)
SELECT x.host_key, x.provider, SUM(x.frequency)::bigint AS citations
FROM cited x
WHERE x.host_key = ANY($5::text[])
GROUP BY 1, 2
ORDER BY 1, 2
