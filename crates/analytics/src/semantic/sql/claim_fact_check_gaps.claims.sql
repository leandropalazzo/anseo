WITH claims AS (
  SELECT c.id, c.claim_text, c.entity, r.provider_identity AS provider, c.created_at
  FROM extracted_claims c
  JOIN prompt_runs r ON r.id = c.prompt_run_id
  JOIN prompts p ON p.id = r.prompt_id
  WHERE r.org_id = $1 AND p.org_id = $1 AND p.project_id = $2
    AND (c.organization_id IS NULL OR c.organization_id = $1)
    AND c.created_at >= $3 AND c.created_at < $4
), matches AS (
  SELECT c.id AS claim_id, f.fact_key,
    strpos(lower(c.claim_text), lower(f.fact_value)) > 0 AS value_match,
    strpos(lower(c.claim_text), lower(replace(f.fact_key, '_', ' '))) > 0 AS key_match
  FROM claims c
  JOIN brand_ground_truth_facts f ON f.project_id = $2 AND lower(f.entity) = lower(c.entity)
    AND (f.organization_id IS NULL OR f.organization_id = $1)
    AND (f.valid_from IS NULL OR f.valid_from <= c.created_at)
    AND (f.valid_to IS NULL OR f.valid_to > c.created_at)
), verdicts AS (
  SELECT v.claim_id, v.status,
    row_number() OVER (PARTITION BY v.claim_id ORDER BY v.evaluated_at DESC, v.id DESC) AS position
  FROM accuracy_verdicts v
  WHERE v.org_id = $1
)
SELECT c.claim_text, c.provider,
  CASE
    WHEN w.status = 'inaccurate' THEN 'contradicted'
    WHEN w.status = 'accurate' THEN 'supported'
    WHEN bool_or(x.value_match) THEN 'supported'
    WHEN bool_or(x.key_match) THEN 'contradicted'
    ELSE 'unsupported'
  END AS support,
  min(x.fact_key) FILTER (WHERE x.key_match) AS fact_key
FROM claims c
LEFT JOIN matches x ON x.claim_id = c.id
LEFT JOIN verdicts w ON w.claim_id = c.id AND w.position = 1
GROUP BY c.id, c.claim_text, c.provider, c.created_at, w.status
ORDER BY c.created_at DESC, c.id
