SELECT r.provider_identity AS provider, COUNT(*) AS runs
FROM prompt_runs r
JOIN prompts p ON p.id = r.prompt_id
JOIN projects pj ON pj.id = p.project_id
WHERE p.project_id = $2 AND pj.org_id = $1 AND COALESCE(pj.organization_id, $1) = $1
  AND COALESCE(p.organization_id, $1) = $1 AND p.org_id = $1
  AND COALESCE(r.organization_id, $1) = $1 AND r.org_id = $1 AND r.status = 'ok'
  AND r.started_at >= $3 AND r.started_at < $4
  AND ($5::text[] IS NULL OR r.provider = ANY($5::text[]))
GROUP BY r.provider_identity
ORDER BY r.provider_identity
