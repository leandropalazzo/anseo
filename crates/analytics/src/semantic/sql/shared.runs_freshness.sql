SELECT MAX(COALESCE(r.finished_at, r.started_at)) AS as_of
FROM prompt_runs r
JOIN prompts p ON p.id = r.prompt_id
JOIN projects pj ON pj.id = p.project_id
WHERE p.project_id = $2 AND r.status = 'ok' AND COALESCE(pj.organization_id, pj.org_id) = $1
  AND COALESCE(p.organization_id, $1) = $1 AND p.org_id IN ($1, (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1))
  AND COALESCE(r.organization_id, $1) = $1 AND r.org_id IN ($1, (SELECT id FROM organizations WHERE slug = 'default' LIMIT 1))
