-- Story 69.2 — Citation Intelligence custom dashboards.
--
-- 1. custom_dashboards      — org-owned dashboards (soft delete)
-- 2. dashboard_widgets      — governed recipe bindings on a 12-column grid
-- 3. dashboard_share_links  — expiring read-only links (token hash only)
-- 4. resolve_dashboard_share_link — the one lookup that runs before app.org
--                                   is known
--
-- Forward-only. Existing migrations are not edited. All three tables follow
-- the policy shape of 20261214210000_org_scoped_tables_rls.sql.

CREATE TABLE custom_dashboards (
    id             UUID        PRIMARY KEY DEFAULT gen_random_uuid(),
    org_id         UUID        NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    name           TEXT        NOT NULL CHECK (char_length(btrim(name)) BETWEEN 1 AND 120),
    description    TEXT        CHECK (description IS NULL OR char_length(description) <= 1000),
    template_id    TEXT,
    global_filters JSONB       NOT NULL DEFAULT '{}'::jsonb,
    is_pinned      BOOLEAN     NOT NULL DEFAULT false,
    pinned_at      TIMESTAMPTZ,
    created_by     UUID,
    updated_by     UUID,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    deleted_at     TIMESTAMPTZ,
    -- Target of the children's composite foreign keys.
    CONSTRAINT custom_dashboards_org_id_key UNIQUE (org_id, id)
);

CREATE INDEX custom_dashboards_list_idx
    ON custom_dashboards (org_id, is_pinned, updated_at DESC);

CREATE TABLE dashboard_widgets (
    id             UUID        PRIMARY KEY DEFAULT gen_random_uuid(),
    org_id         UUID        NOT NULL,
    dashboard_id   UUID        NOT NULL,
    recipe_id      TEXT        NOT NULL,
    recipe_version INTEGER     NOT NULL,
    params         JSONB       NOT NULL DEFAULT '{}'::jsonb,
    widget_type    TEXT        NOT NULL CHECK (widget_type IN (
        'kpi', 'time_series', 'provider_bar', 'citation_matrix',
        'readiness_scatter', 'claim_gap_list')),
    title          TEXT        CHECK (title IS NULL OR char_length(title) <= 120),
    x              INTEGER     NOT NULL CHECK (x >= 0),
    y              INTEGER     NOT NULL CHECK (y >= 0),
    w              INTEGER     NOT NULL CHECK (w >= 1),
    h              INTEGER     NOT NULL CHECK (h >= 1 AND h <= 24),
    options        JSONB       NOT NULL DEFAULT '{}'::jsonb,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT dashboard_widgets_grid_width_check CHECK (x + w <= 12),
    CONSTRAINT dashboard_widgets_parent_fk FOREIGN KEY (org_id, dashboard_id)
        REFERENCES custom_dashboards (org_id, id) ON DELETE CASCADE
);

CREATE INDEX dashboard_widgets_dashboard_idx ON dashboard_widgets (dashboard_id);

CREATE TABLE dashboard_share_links (
    id           UUID        PRIMARY KEY DEFAULT gen_random_uuid(),
    org_id       UUID        NOT NULL,
    dashboard_id UUID        NOT NULL,
    token_hash   BYTEA       NOT NULL CHECK (octet_length(token_hash) = 32),
    expires_at   TIMESTAMPTZ NOT NULL DEFAULT now() + INTERVAL '7 days',
    revoked_at   TIMESTAMPTZ,
    created_by   UUID,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT dashboard_share_links_token_hash_key UNIQUE (token_hash),
    CONSTRAINT dashboard_share_links_max_expiry_check
        CHECK (expires_at <= created_at + INTERVAL '30 days'),
    CONSTRAINT dashboard_share_links_parent_fk FOREIGN KEY (org_id, dashboard_id)
        REFERENCES custom_dashboards (org_id, id) ON DELETE CASCADE
);

CREATE INDEX dashboard_share_links_dashboard_idx ON dashboard_share_links (dashboard_id);

ALTER TABLE custom_dashboards ENABLE ROW LEVEL SECURITY;
ALTER TABLE custom_dashboards FORCE ROW LEVEL SECURITY;
CREATE POLICY rls_org_custom_dashboards ON custom_dashboards
    FOR ALL
    USING      (org_id = NULLIF(current_setting('app.org', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('app.org', true), '')::uuid);

ALTER TABLE dashboard_widgets ENABLE ROW LEVEL SECURITY;
ALTER TABLE dashboard_widgets FORCE ROW LEVEL SECURITY;
CREATE POLICY rls_org_dashboard_widgets ON dashboard_widgets
    FOR ALL
    USING      (org_id = NULLIF(current_setting('app.org', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('app.org', true), '')::uuid);

ALTER TABLE dashboard_share_links ENABLE ROW LEVEL SECURITY;
ALTER TABLE dashboard_share_links FORCE ROW LEVEL SECURITY;
CREATE POLICY rls_org_dashboard_share_links ON dashboard_share_links
    FOR ALL
    USING      (org_id = NULLIF(current_setting('app.org', true), '')::uuid)
    WITH CHECK (org_id = NULLIF(current_setting('app.org', true), '')::uuid);

-- FORCE ROW LEVEL SECURITY also binds the table owner, so SECURITY DEFINER
-- alone returns no row unless the owner is a superuser or has BYPASSRLS (see
-- 20261227160000). This SELECT-only policy exposes exactly the live link
-- whose SHA-256 hash the transaction already holds, and nothing else.
CREATE POLICY rls_share_token_dashboard_share_links ON dashboard_share_links
    FOR SELECT
    USING (
        token_hash = decode(NULLIF(current_setting('app.share_token_hash', true), ''), 'hex')
        AND revoked_at IS NULL
        AND expires_at > now()
    );

REVOKE ALL ON custom_dashboards, dashboard_widgets, dashboard_share_links FROM PUBLIC;

-- Resolve a token hash to its organization and dashboard before app.org is
-- known. Returns no row for unknown, revoked or expired links and for soft
-- deleted dashboards. Both settings are restored before it returns.
CREATE FUNCTION resolve_dashboard_share_link(p_token_hash BYTEA)
RETURNS TABLE (org_id UUID, dashboard_id UUID)
LANGUAGE plpgsql
VOLATILE
SECURITY DEFINER
SET search_path = public, pg_temp
AS $$
DECLARE
    v_org       UUID;
    v_dashboard UUID;
    v_live      BOOLEAN;
    v_prev_hash TEXT := COALESCE(current_setting('app.share_token_hash', true), '');
    v_prev_org  TEXT := COALESCE(current_setting('app.org', true), '');
BEGIN
    PERFORM set_config('app.share_token_hash', encode(p_token_hash, 'hex'), true);
    SELECT l.org_id, l.dashboard_id INTO v_org, v_dashboard
      FROM public.dashboard_share_links l
     WHERE l.token_hash = p_token_hash
       AND l.revoked_at IS NULL
       AND l.expires_at > now();
    PERFORM set_config('app.share_token_hash', v_prev_hash, true);
    IF v_org IS NULL THEN
        RETURN;
    END IF;

    PERFORM set_config('app.org', v_org::text, true);
    SELECT EXISTS (
        SELECT 1 FROM public.custom_dashboards d
         WHERE d.org_id = v_org AND d.id = v_dashboard AND d.deleted_at IS NULL
    ) INTO v_live;
    PERFORM set_config('app.org', v_prev_org, true);

    IF v_live THEN
        org_id := v_org;
        dashboard_id := v_dashboard;
        RETURN NEXT;
    END IF;
END
$$;

-- A runtime role that does not own the function needs an explicit
-- GRANT EXECUTE, like the table privileges revoked above.
REVOKE ALL ON FUNCTION resolve_dashboard_share_link(BYTEA) FROM PUBLIC;
