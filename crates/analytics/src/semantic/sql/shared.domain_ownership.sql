SELECT 1 AS owned
FROM (
  SELECT regexp_replace(split_part(split_part(regexp_replace(lower(a.target), '^[a-z]+://', ''), '/', 1), ':', 1), '^www\.', '') AS domain FROM audit_runs a WHERE a.org_id = $1
  UNION ALL
  SELECT regexp_replace(split_part(split_part(regexp_replace(lower(pj.site_url), '^[a-z]+://', ''), '/', 1), ':', 1), '^www\.', '') AS domain
  FROM projects pj WHERE pj.org_id = $1
) AS owned_domains
WHERE owned_domains.domain = $2
LIMIT 1
