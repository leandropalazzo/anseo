SELECT GREATEST(
  (SELECT MAX(l.created_at) FROM credit_ledger l WHERE l.org_id = $1),
  (SELECT MAX(b.updated_at) FROM org_credit_balances b WHERE b.org_id = $1)
) AS as_of
