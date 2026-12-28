-- ===========================================================================
-- SYNTHETIC TEST DATA. NOT REAL CUSTOMERS, REVENUE OR USAGE. NO PII.
-- ===========================================================================
-- For a LOCAL THROWAWAY database only. analytics_src is made of views, so these
-- rows go into the operational tables behind them (built from the real
-- migrations), which also checks the view definitions against the real schema.
-- Requires a superuser (RLS is forced). Reporting clock: 2026-12-28T00:00:00Z.
-- Hand-computed results: expected_marts.json.

BEGIN;

INSERT INTO organizations (id, slug, name, created_at, state) VALUES
    ('a0000000-0000-4000-a000-00000000000a', 'synthetic-org-a', 'Synthetic A', '2026-08-03T10:00:00Z', 'active'),
    ('b0000000-0000-4000-a000-00000000000b', 'synthetic-org-b', 'Synthetic B', '2026-08-04T10:00:00Z', 'trial'),
    ('c0000000-0000-4000-a000-00000000000c', 'synthetic-org-c', 'Synthetic C', '2026-08-05T10:00:00Z', 'active'),
    ('d0000000-0000-4000-a000-00000000000d', 'synthetic-org-d', 'Synthetic D', '2026-10-05T10:00:00Z', 'active'),
    ('e0000000-0000-4000-a000-00000000000e', 'synthetic-org-e', 'Synthetic E', '2026-10-06T10:00:00Z', 'trial');

INSERT INTO operators (id, login, created_at, email_verified_at) VALUES
    ('11000000-0000-4000-a000-000000000001', 'synthetic-user-1', '2026-08-03T10:00:00Z', '2026-08-03T11:00:00Z'),
    ('11000000-0000-4000-a000-000000000002', 'synthetic-user-2', '2026-08-05T10:00:00Z', '2026-08-05T11:00:00Z'),
    ('11000000-0000-4000-a000-000000000003', 'synthetic-user-3', '2026-10-05T10:00:00Z', NULL);

INSERT INTO operator_org_roles (operator_id, org_id, role, granted_at) VALUES
    ('11000000-0000-4000-a000-000000000001', 'a0000000-0000-4000-a000-00000000000a', 'owner',  '2026-08-03T10:00:00Z'),
    ('11000000-0000-4000-a000-000000000002', 'c0000000-0000-4000-a000-00000000000c', 'owner',  '2026-08-05T10:00:00Z'),
    ('11000000-0000-4000-a000-000000000002', 'e0000000-0000-4000-a000-00000000000e', 'viewer', '2026-10-06T10:00:00Z'),
    ('11000000-0000-4000-a000-000000000003', 'd0000000-0000-4000-a000-00000000000d', 'owner',  '2026-10-05T10:00:00Z');

-- B and E have no entitlement row and are therefore Free.
INSERT INTO org_entitlements (org_id, plan, seat_count, billing_interval, stripe_subscription_id) VALUES
    ('a0000000-0000-4000-a000-00000000000a', 'starter', 2,  'month', 'synthetic-subscription-a'),
    ('c0000000-0000-4000-a000-00000000000c', 'pro',     5,  'month', 'synthetic-subscription-c'),
    ('d0000000-0000-4000-a000-00000000000d', 'agency',  15, 'year',  'synthetic-subscription-d');

INSERT INTO projects (id, name, org_id) VALUES
    ('22000000-0000-4000-a000-00000000000a', 'synthetic-project-a', 'a0000000-0000-4000-a000-00000000000a'),
    ('22000000-0000-4000-a000-00000000000b', 'synthetic-project-b', 'b0000000-0000-4000-a000-00000000000b'),
    ('22000000-0000-4000-a000-00000000000c', 'synthetic-project-c', 'c0000000-0000-4000-a000-00000000000c'),
    ('22000000-0000-4000-a000-00000000000e', 'synthetic-project-e', 'e0000000-0000-4000-a000-00000000000e');

INSERT INTO prompts (id, project_id, name, text, org_id) VALUES
    ('33000000-0000-4000-a000-00000000000a', '22000000-0000-4000-a000-00000000000a', 'synthetic-prompt', 'synthetic', 'a0000000-0000-4000-a000-00000000000a'),
    ('33000000-0000-4000-a000-00000000000e', '22000000-0000-4000-a000-00000000000e', 'synthetic-prompt', 'synthetic', 'e0000000-0000-4000-a000-00000000000e');

INSERT INTO prompt_runs (id, prompt_id, provider, provider_model_version, started_at, status, created_at, org_id) VALUES
    ('44000000-0000-4000-a000-000000000001', '33000000-0000-4000-a000-00000000000a', 'openai', 'gpt-4o', '2026-10-10T12:00:00Z', 'ok', '2026-10-10T12:00:00Z', 'a0000000-0000-4000-a000-00000000000a'),
    ('44000000-0000-4000-a000-000000000002', '33000000-0000-4000-a000-00000000000a', 'openai', 'gpt-4o', '2026-11-10T12:00:00Z', 'ok', '2026-11-10T12:00:00Z', 'a0000000-0000-4000-a000-00000000000a'),
    -- Failed run: must not count as retention activity.
    ('44000000-0000-4000-a000-000000000003', '33000000-0000-4000-a000-00000000000e', 'openai', 'gpt-4o', '2026-11-20T12:00:00Z', 'failed', '2026-11-20T12:00:00Z', 'e0000000-0000-4000-a000-00000000000e');

INSERT INTO audit_runs (id, project_id, target, overall_score, pages_crawled, report, created_at, org_id) VALUES
    ('55000000-0000-4000-a000-000000000001', '22000000-0000-4000-a000-00000000000b', 'synthetic', 61, 3, '{}', '2026-08-05T12:00:00Z', 'b0000000-0000-4000-a000-00000000000b'),
    ('55000000-0000-4000-a000-000000000002', '22000000-0000-4000-a000-00000000000c', 'synthetic', 82, 9, '{}', '2026-10-15T12:00:00Z', 'c0000000-0000-4000-a000-00000000000c');

INSERT INTO org_credit_balances (org_id, monthly_remaining_qcr, topup_remaining_qcr, monthly_reset_at) VALUES
    ('a0000000-0000-4000-a000-00000000000a', 3968,  0,     '2027-01-03T00:00:00Z'),
    ('c0000000-0000-4000-a000-00000000000c', 16792, 0,     '2027-01-05T00:00:00Z'),
    ('d0000000-0000-4000-a000-00000000000d', 49924, 27160, '2027-01-05T00:00:00Z');

INSERT INTO topup_allocations (id, org_id, sku, credits_qcr, remaining_qcr, expires_at, created_at) VALUES
    ('66000000-0000-4000-a000-00000000000d', 'd0000000-0000-4000-a000-00000000000d', 'agency_6800', 27200, 27160, '2027-02-01T00:00:00Z', '2026-11-01T12:00:00Z');

INSERT INTO credit_ledger (org_id, delta_qcr, bucket, reason, ref_id, engine_tier, topup_allocation_id, created_at) VALUES
    ('a0000000-0000-4000-a000-00000000000a',  4000, 'monthly', 'monthly_grant', NULL, NULL, NULL, '2026-08-03T10:00:00Z'),
    ('a0000000-0000-4000-a000-00000000000a',   -16, 'monthly', 'debit', 'synthetic-run-a1', 'tier3_premium_search', NULL, '2026-09-10T12:00:00Z'),
    ('a0000000-0000-4000-a000-00000000000a',   -16, 'monthly', 'debit', 'synthetic-run-a2', 'tier3_premium_search', NULL, '2026-09-10T12:01:00Z'),
    -- Fully refunded run: excluded from unit economics.
    ('a0000000-0000-4000-a000-00000000000a',   -16, 'monthly', 'debit', 'synthetic-run-a3', 'tier3_premium_search', NULL, '2026-09-10T12:02:00Z'),
    ('a0000000-0000-4000-a000-00000000000a',    16, 'monthly', 'provider_error_refund', 'synthetic-run-a3', 'tier3_premium_search', NULL, '2026-09-10T12:03:00Z'),
    ('b0000000-0000-4000-a000-00000000000b',   -16, 'monthly', 'debit', 'synthetic-run-b1', 'tier3_premium_search', NULL, '2026-09-15T12:00:00Z'),
    ('c0000000-0000-4000-a000-00000000000c',    -8, 'monthly', 'debit', 'synthetic-run-c1', 'tier2_fast_search', NULL, '2026-09-20T12:00:00Z'),
    ('d0000000-0000-4000-a000-00000000000d', 27200, 'topup',   'topup_purchase', NULL, NULL, '66000000-0000-4000-a000-00000000000d', '2026-11-01T12:00:00Z'),
    -- One run split across the monthly and top-up buckets.
    ('d0000000-0000-4000-a000-00000000000d',   -72, 'monthly', 'debit', 'synthetic-run-d1', 'frontier_managed', NULL, '2026-11-15T12:00:00Z'),
    ('d0000000-0000-4000-a000-00000000000d',   -40, 'topup',   'debit', 'synthetic-run-d1', 'frontier_managed', '66000000-0000-4000-a000-00000000000d', '2026-11-15T12:00:00Z'),
    ('d0000000-0000-4000-a000-00000000000d',    -4, 'monthly', 'debit', 'synthetic-run-d2', 'tier1_standard', NULL, '2026-11-15T12:05:00Z');

INSERT INTO stripe_payment_dedup (org_id, payment_key, purchase_type) VALUES
    ('a0000000-0000-4000-a000-00000000000a', 'synthetic-payment-a', 'subscription'),
    ('d0000000-0000-4000-a000-00000000000d', 'synthetic-payment-d', 'credit_pack');

INSERT INTO stripe_events (event_id, event_type) VALUES ('synthetic-event-1', 'invoice.paid');

COMMIT;
