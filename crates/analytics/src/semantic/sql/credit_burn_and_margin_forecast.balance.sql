SELECT b.monthly_remaining_qcr, b.topup_remaining_qcr,
  to_char((b.monthly_reset_at AT TIME ZONE 'UTC')::date, 'YYYY-MM-DD') AS reset_date
FROM org_credit_balances b
WHERE b.org_id = $1
