-- Story 69.1 — Citation Intelligence Analytics Agent.
--
-- 1. org_provider_keys     — admit the dedicated `analytics_llm` vault entry
-- 2. analytics_llm_configs — per-org BYOK endpoint and model (no secrets)
-- 3. analytics_fair_use    — per-org question counters shared by API instances
--
-- Forward-only. Epic 60 migrations are not edited.

ALTER TABLE org_provider_keys
    DROP CONSTRAINT org_provider_keys_provider_check,
    ADD CONSTRAINT org_provider_keys_provider_check
        CHECK (provider IN ('openai','anthropic','gemini','perplexity','grok','mistral','openrouter','analytics_llm'));

-- The analytics entry is organization-wide only.
ALTER TABLE org_provider_keys
    ADD CONSTRAINT org_provider_keys_analytics_org_scope_check
        CHECK (provider <> 'analytics_llm' OR project_id IS NULL);

CREATE TABLE analytics_llm_configs (
    org_id              UUID        PRIMARY KEY REFERENCES organizations(id) ON DELETE CASCADE,
    base_url            TEXT        NOT NULL,
    model               TEXT        NOT NULL,
    use_managed_default BOOLEAN     NOT NULL DEFAULT false,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT now()
);

ALTER TABLE analytics_llm_configs ENABLE ROW LEVEL SECURITY;
ALTER TABLE analytics_llm_configs FORCE ROW LEVEL SECURITY;

CREATE POLICY rls_org_analytics_llm_configs ON analytics_llm_configs
    FOR ALL
    USING  (org_id = NULLIF(current_setting('app.org', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('app.org', true), '')::uuid);

REVOKE ALL ON analytics_llm_configs FROM PUBLIC;

CREATE TABLE analytics_fair_use (
    org_id       UUID        NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    window_kind  TEXT        NOT NULL CHECK (window_kind IN ('hour', 'day')),
    window_start TIMESTAMPTZ NOT NULL,
    used         INT         NOT NULL CHECK (used > 0),
    PRIMARY KEY (org_id, window_kind, window_start)
);

ALTER TABLE analytics_fair_use ENABLE ROW LEVEL SECURITY;
ALTER TABLE analytics_fair_use FORCE ROW LEVEL SECURITY;

CREATE POLICY rls_org_analytics_fair_use ON analytics_fair_use
    FOR ALL
    USING  (org_id = NULLIF(current_setting('app.org', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('app.org', true), '')::uuid);

REVOKE ALL ON analytics_fair_use FROM PUBLIC;
