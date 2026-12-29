-- Story 69.2 — a share link is pinned to the recipe capabilities required by
-- the widgets present when it was created, limited to those the creator held
-- (for example `billing:read`). Rendering never exceeds them, so later edits
-- never widen the capabilities a link can reach. A widget added later still
-- appears when it stays inside those pinned capabilities and the brands pinned by 20261229022000. Links that already
-- exist hold none.
--
-- Row-level security on dashboard_share_links is unchanged (ENABLE + FORCE).

ALTER TABLE dashboard_share_links
    ADD COLUMN authorized_capabilities TEXT[] NOT NULL DEFAULT '{}';

-- The return type changes, so the resolver is dropped and recreated. Its body
-- differs from 20261229020000 only by the new column.
DROP FUNCTION resolve_dashboard_share_link(BYTEA);

CREATE FUNCTION resolve_dashboard_share_link(p_token_hash BYTEA)
RETURNS TABLE (org_id UUID, dashboard_id UUID, authorized_capabilities TEXT[])
LANGUAGE plpgsql
VOLATILE
SECURITY DEFINER
SET search_path = public, pg_temp
AS $$
DECLARE
    v_org       UUID;
    v_dashboard UUID;
    v_caps      TEXT[];
    v_live      BOOLEAN;
    v_prev_hash TEXT := COALESCE(current_setting('app.share_token_hash', true), '');
    v_prev_org  TEXT := COALESCE(current_setting('app.org', true), '');
BEGIN
    PERFORM set_config('app.share_token_hash', encode(p_token_hash, 'hex'), true);
    SELECT l.org_id, l.dashboard_id, l.authorized_capabilities
      INTO v_org, v_dashboard, v_caps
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
        authorized_capabilities := v_caps;
        RETURN NEXT;
    END IF;
END
$$;

-- A runtime role that does not own the function needs an explicit
-- GRANT EXECUTE, and any earlier grant must be repeated after the DROP.
REVOKE ALL ON FUNCTION resolve_dashboard_share_link(BYTEA) FROM PUBLIC;
