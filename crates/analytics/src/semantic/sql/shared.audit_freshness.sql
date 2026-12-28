SELECT GREATEST(
  (SELECT MAX(a.created_at) FROM audit_runs a WHERE a.org_id = $1 AND a.project_id = $2),
  (SELECT MAX(COALESCE(r.finished_at, r.started_at))
     FROM prompt_runs r
     JOIN prompts p ON p.id = r.prompt_id
     WHERE r.org_id = $1 AND p.org_id = $1 AND p.project_id = $2 AND r.status = 'ok')
) AS as_of
