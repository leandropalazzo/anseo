# PII exclusion rules

## Forbidden in staging models, marts, recipe outputs and fixtures

Email addresses, personal or organization names, logins, API keys, tokens,
password hashes, identity-provider subjects, IP addresses, user agents, payment
details and payment-provider identifiers, raw model responses, audited URLs,
and free-form references or property bags.

## Identifiers

- Only random internal UUIDs (`org_id`, `user_key`, `scan_id`, `ledger_id`,
  `run_key`). They are pseudonymous, not anonymous: joined back to the
  operational database they identify a customer, so treat outputs as internal.
- Nothing is hashed today. If hashing is ever needed, use a salted keyed hash
  (HMAC) with the salt held outside the warehouse, never a bare digest.

## What the checks match

- **Column names:** an exact list, plus any name containing `email` or
  `password`, having an `iban`, `card`, `phone`, `passport` or `ssn` part, or
  ending `_name`, `_token`, `_api_key`, `_secret`, `_ip`, `_ip_address` or
  `_address`. Exceptions are only `SAFE_COLUMNS` in `check_pii.py` (technical
  names such as `plan_name`, and `email_verified_at`).
- **Keys:** Anseo (both `anseo_` and the pre-rename prefix, which existing
  keys still carry), Stripe, OpenAI, Perplexity (pplx-), Anthropic, Google, xAI, Groq,
  GitHub, Slack and AWS key shapes, webhook secrets and JWTs.

## Enforcement

| Check | Where |
|---|---|
| Views list columns explicitly | `sql/analytics_src_views.sql` |
| View owner has column-level grants only | `sql/create_analytics_ro_role.sql` |
| Forbidden column names in models, schema YAML, recipes, SQL, fixture JSON | `scripts/check_pii.py` |
| Email, key, token, hash and IP patterns in those files | `scripts/check_pii.py` |
| Column names and every value in all analytics relations | `scripts/check_pii.py --dsn` |
| The checks fail on violations | `scripts/check_pii.py --self-test` |

Synthetic fixtures must fill some operational columns (`name`, `slug`, `login`,
and similar) with obviously synthetic values; the view and role SQL must name a
few excluded columns to filter or grant them. Those exceptions are listed per
file in `ALLOWED_IDENTIFIERS`. Adding one needs review.

Limits: pattern matching cannot recognize a person's name in free text, so the
primary control is that no free-text operational column is exposed. These checks
are not wired into CI; run them before any change to this directory.
