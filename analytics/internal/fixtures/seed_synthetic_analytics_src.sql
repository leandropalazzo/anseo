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

-- Trial credits used before a monthly grant: priced at 0 although org C is now Pro.
INSERT INTO credit_ledger (org_id, delta_qcr, bucket, reason, ref_id, engine_tier, created_at) VALUES
    ('c0000000-0000-4000-a000-00000000000c',   200, 'monthly', 'trial_grant',   NULL, NULL, '2026-08-05T11:00:00Z'),
    ('c0000000-0000-4000-a000-00000000000c',   -16, 'monthly', 'debit', 'synthetic-run-c0', 'tier3_premium_search', '2026-08-07T12:00:00Z'),
    ('c0000000-0000-4000-a000-00000000000c', 16800, 'monthly', 'monthly_grant', NULL, NULL, '2026-09-01T00:00:00Z');

-- Org E's only debit in its 30-day window is refunded: not retained.
INSERT INTO credit_ledger (org_id, delta_qcr, bucket, reason, ref_id, engine_tier, created_at) VALUES
    ('e0000000-0000-4000-a000-00000000000e',   -16, 'monthly', 'debit', 'synthetic-run-e1', 'tier3_premium_search', '2026-11-20T13:00:00Z'),
    ('e0000000-0000-4000-a000-00000000000e',    16, 'monthly', 'provider_error_refund', 'synthetic-run-e1', 'tier3_premium_search', '2026-11-20T13:01:00Z');

-- Default organization usage: excluded from marts.
INSERT INTO credit_ledger (org_id, delta_qcr, bucket, reason, ref_id, engine_tier, created_at)
SELECT id, -16, 'monthly', 'debit', 'synthetic-run-z1', 'tier3_premium_search', '2026-09-12T12:00:00Z'
FROM organizations WHERE slug = 'default';

-- An expired top-up allocation. d3 (top-up only) and d4 (split) failed after
-- expiry, so their top-up refunds are topup_expiry rows without ref_id, as
-- CreditRepo::refund_credits_atomic writes them. d5 succeeded.
INSERT INTO topup_allocations (id, org_id, sku, credits_qcr, remaining_qcr, expires_at, created_at) VALUES
    ('66000000-0000-4000-a000-0000000000ee', 'd0000000-0000-4000-a000-00000000000d', 'boost_750', 3000, 0, '2026-12-01T00:00:00Z', '2026-10-10T12:00:00Z');

INSERT INTO credit_ledger (org_id, delta_qcr, bucket, reason, ref_id, engine_tier, topup_allocation_id, created_at) VALUES
    ('d0000000-0000-4000-a000-00000000000d',  3000, 'topup',   'topup_purchase', NULL, NULL, '66000000-0000-4000-a000-0000000000ee', '2026-10-10T12:00:00Z'),
    ('d0000000-0000-4000-a000-00000000000d',   -20, 'topup',   'debit', 'synthetic-run-d3', 'frontier_managed',    '66000000-0000-4000-a000-0000000000ee', '2026-11-20T12:00:00Z'),
    ('d0000000-0000-4000-a000-00000000000d',    -8, 'monthly', 'debit', 'synthetic-run-d4', 'frontier_managed',    NULL, '2026-11-20T12:01:00Z'),
    ('d0000000-0000-4000-a000-00000000000d',   -12, 'topup',   'debit', 'synthetic-run-d4', 'frontier_managed',    '66000000-0000-4000-a000-0000000000ee', '2026-11-20T12:01:00Z'),
    ('d0000000-0000-4000-a000-00000000000d',   -16, 'topup',   'debit', 'synthetic-run-d5', 'gemini_flash_direct', '66000000-0000-4000-a000-0000000000ee', '2026-11-20T12:02:00Z'),
    ('d0000000-0000-4000-a000-00000000000d', -2952, 'topup',   'topup_expiry', NULL, NULL, '66000000-0000-4000-a000-0000000000ee', '2026-12-01T00:05:00Z'),
    ('d0000000-0000-4000-a000-00000000000d',   -20, 'topup',   'topup_expiry', NULL, NULL, '66000000-0000-4000-a000-0000000000ee', '2026-12-02T12:00:00Z'),
    ('d0000000-0000-4000-a000-00000000000d',     8, 'monthly', 'provider_error_refund', 'synthetic-run-d4', 'frontier_managed', NULL, '2026-12-03T12:00:00Z'),
    ('d0000000-0000-4000-a000-00000000000d',   -12, 'topup',   'topup_expiry', NULL, NULL, '66000000-0000-4000-a000-0000000000ee', '2026-12-03T12:00:00Z');

-- Of these subscriptions only A (in grace), C (cancels later) and D count in MRR.
UPDATE org_entitlements SET dunning_state = 'grace'
WHERE org_id = 'a0000000-0000-4000-a000-00000000000a';
UPDATE org_entitlements SET cancel_at_period_end = true, current_period_end = '2027-01-05T00:00:00Z'
WHERE org_id = 'c0000000-0000-4000-a000-00000000000c';

INSERT INTO organizations (id, slug, name, created_at, state) VALUES
    ('f0000000-0000-4000-a000-00000000000f', 'synthetic-org-f', 'Synthetic F', '2026-12-01T10:00:00Z', 'active'),
    ('f1000000-0000-4000-a000-0000000000f1', 'synthetic-org-g', 'Synthetic G', '2026-12-02T10:00:00Z', 'active'),
    ('f2000000-0000-4000-a000-0000000000f2', 'synthetic-org-h', 'Synthetic H', '2026-12-03T10:00:00Z', 'active'),
    ('f3000000-0000-4000-a000-0000000000f3', 'synthetic-org-i', 'Synthetic I', '2026-12-04T10:00:00Z', 'active');

INSERT INTO org_entitlements (org_id, plan, seat_count, billing_interval, stripe_subscription_id,
                              dunning_state, trial_end, cancel_at_period_end, current_period_end) VALUES
    ('f0000000-0000-4000-a000-00000000000f', 'starter', 1, 'month', 'synthetic-subscription-f', 'suspended',      NULL, false, NULL),
    ('f1000000-0000-4000-a000-0000000000f1', 'pro',     1, 'month', 'synthetic-subscription-g', 'active',         '2027-01-10T00:00:00Z', false, NULL),
    ('f2000000-0000-4000-a000-0000000000f2', 'agency',  1, 'month', 'synthetic-subscription-h', 'active',         NULL, true, '2026-12-15T00:00:00Z'),
    ('f3000000-0000-4000-a000-0000000000f3', 'starter', 1, 'month', 'synthetic-subscription-i', 'pending_delete', NULL, false, NULL);

COMMIT;
