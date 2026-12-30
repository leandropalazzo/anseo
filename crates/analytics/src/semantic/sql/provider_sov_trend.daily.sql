WITH runs AS (
  SELECT r.id, r.provider_identity, r.started_at
  FROM prompt_runs r
  JOIN prompts p ON p.id = r.prompt_id
  JOIN projects pj ON pj.id = p.project_id
  WHERE p.project_id = $2 AND pj.org_id = $1 AND COALESCE(pj.organization_id, $1) = $1
    AND COALESCE(p.organization_id, $1) = $1 AND p.org_id = $1
    AND COALESCE(r.organization_id, $1) = $1 AND r.org_id = $1 AND r.status = 'ok'
    AND r.started_at >= $3 AND r.started_at < $5
    AND ($6::text[] IS NULL OR r.provider = ANY($6::text[]))
), entity_runs AS (
  SELECT CASE WHEN r.started_at >= $4 THEN 'current' ELSE 'previous' END AS period,
    CASE WHEN r.started_at >= $4 THEN to_char(r.started_at AT TIME ZONE 'UTC', 'YYYY-MM-DD') END AS day,
    r.provider_identity AS provider,
    m.entity AS entity,
    (lower(m.entity) = lower(pj.name)) AS is_brand,
    COUNT(DISTINCT m.prompt_run_id) AS mention_runs
  FROM runs r
  JOIN mentions m ON m.prompt_run_id = r.id AND COALESCE(m.organization_id, $1) = $1 AND m.org_id = $1
  JOIN projects pj ON pj.id = $2 AND pj.org_id = $1 AND COALESCE(pj.organization_id, $1) = $1
  GROUP BY 1, 2, 3, 4, 5
)
SELECT e.period, e.day, e.provider,
  COALESCE(SUM(CASE WHEN e.is_brand THEN e.mention_runs ELSE 0 END), 0)::bigint AS brand_runs,
  SUM(e.mention_runs)::bigint AS total_runs
FROM entity_runs e
GROUP BY e.period, e.day, e.provider
ORDER BY e.period, e.day, e.provider
