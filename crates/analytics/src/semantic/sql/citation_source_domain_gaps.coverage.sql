WITH runs AS (
  SELECT r.id, r.provider, r.provider_identity, r.started_at, p.name AS prompt_name
  FROM prompt_runs r
  JOIN prompts p ON p.id = r.prompt_id
  WHERE r.org_id = $1 AND p.org_id = $1 AND p.project_id = $2 AND r.status = 'ok'
    AND r.started_at >= $3 AND r.started_at < $4
    AND ($5::text[] IS NULL OR r.provider = ANY($5::text[]))
)
SELECT COUNT(DISTINCT m.prompt_run_id) AS competitor_runs
FROM runs r
JOIN mentions m ON m.prompt_run_id = r.id AND m.org_id = $1
JOIN projects pj ON pj.id = $2 AND pj.org_id = $1
WHERE lower(m.entity) <> lower(pj.name)
