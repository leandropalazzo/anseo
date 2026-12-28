SELECT to_char((l.created_at AT TIME ZONE 'UTC')::date, 'YYYY-MM-DD') AS day,
  COALESCE(l.engine_tier, 'unspecified') AS engine_tier,
  (-SUM(l.delta_qcr))::bigint AS net_qcr
FROM credit_ledger l
WHERE l.org_id = $1 AND l.reason IN ('debit', 'provider_error_refund')
  AND l.created_at >= $2 AND l.created_at < $3
GROUP BY 1, 2
ORDER BY 1, 2
