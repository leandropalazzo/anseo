SELECT MAX(COALESCE(r.finished_at, r.started_at)) AS as_of
FROM prompt_runs r
JOIN prompts p ON p.id = r.prompt_id
WHERE r.org_id = $1 AND p.org_id = $1 AND p.project_id = $2 AND r.status = 'ok'
