SELECT GREATEST(
  (SELECT MAX(a.created_at)
     FROM audit_runs a
     JOIN projects pj ON pj.id = a.project_id
     WHERE a.project_id = $2 AND pj.org_id = $1 AND COALESCE(pj.organization_id, $1) = $1 AND a.org_id = $1),
  (SELECT MAX(COALESCE(r.finished_at, r.started_at))
     FROM prompt_runs r
     JOIN prompts p ON p.id = r.prompt_id
     JOIN projects pj ON pj.id = p.project_id
     WHERE p.project_id = $2 AND r.status = 'ok' AND pj.org_id = $1 AND COALESCE(pj.organization_id, $1) = $1
       AND COALESCE(p.organization_id, $1) = $1 AND p.org_id = $1
       AND COALESCE(r.organization_id, $1) = $1 AND r.org_id = $1)
) AS as_of
