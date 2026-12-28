SELECT pj.name, pj.site_url
FROM projects pj
WHERE pj.id = $1 AND pj.org_id = $2
  AND (pj.organization_id IS NULL OR pj.organization_id = $2)
