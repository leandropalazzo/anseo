SELECT pj.name, pj.site_url
FROM projects pj
WHERE pj.id = $1 AND COALESCE(pj.organization_id, pj.org_id) = $2
