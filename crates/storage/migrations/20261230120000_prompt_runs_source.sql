-- Story 37.15 — provenance discriminator on prompt_runs.
--
-- `source` records whether a run's response came from a real provider call
-- ('live') or from a synthetic one ('mock': MockProvider, the API's mock
-- provider branch, test seeding). Activation (`GET /v1/setup/status`
-- `activation_state`) only advances to `activated` on a 'live' run.
--
-- TEXT + CHECK rather than a Postgres ENUM, matching `prompt_runs.status`
-- (see 20260525120000_initial.sql): a new variant is one ALTER ... CHECK.
--
-- NOT NULL DEFAULT 'live': every existing row predates the discriminator and
-- is backfilled to 'live', and an INSERT that omits the column gets 'live'.
-- A constant default makes this a metadata-only change on Postgres 11+ (no
-- table rewrite). Writers that produce synthetic runs must set 'mock'
-- explicitly.
--
-- Known limit of the backfill (Story 37.15 AC1 requires 'live' for existing
-- rows): the old schema did not record provenance, so synthetic runs stored
-- before this migration (`anseo prompt run --use-mock-provider`,
-- `POST /v1/prompt-runs` with provider "mock", `POST /test/seed`) are
-- indistinguishable from real ones and are also backfilled to 'live'. An
-- instance holding such a row with status 'ok' therefore still reports
-- `activated`. Rows written with provider = 'mock' are the only ones that can
-- be identified afterwards; an operator who wants them excluded can run, once,
-- after this migration:
--
--     UPDATE prompt_runs SET source = 'mock' WHERE provider = 'mock';
--
-- Rows from `--use-mock-provider` and `/test/seed` carry a real provider name
-- and cannot be told apart by any column; reclassify those by id or time
-- window if they matter. This migration deliberately does not guess. See
-- docs/manual/deploy.md, "Activation state".
--
-- Row-level security is unaffected: the prompt_runs policies key on org_id
-- only, and the `brand_cost_summary` view names its columns explicitly.

ALTER TABLE prompt_runs
    ADD COLUMN source TEXT NOT NULL DEFAULT 'live'
    CONSTRAINT prompt_runs_source_check CHECK (source IN ('live', 'mock'));
