-- Story 69.2 — a share link also pins the capability-gated widgets present
-- when it was created. A later widget that needs a capability is withheld
-- even when the link holds that capability. Links that already exist pin no
-- widgets, so their capability-gated widgets are withheld.
--
-- Row-level security on dashboard_share_links is unchanged (ENABLE + FORCE).

ALTER TABLE dashboard_share_links
    ADD COLUMN authorized_widget_ids UUID[] NOT NULL DEFAULT '{}';

-- The return type changes, so the resolver is dropped and recreated as
-- SECURITY INVOKER, as 20261229024000 set it. PUBLIC may execute it because
-- it runs with the caller's privileges.
DROP FUNCTION resolve_dashboard_share_link(BYTEA);

CREATE FUNCTION resolve_dashboard_share_link(p_token_hash BYTEA)
RETURNS TABLE (org_id UUID, dashboard_id UUID, authorized_capabilities TEXT[], authorized_brand_ids UUID[], snapshot_global_filters JSONB, authorized_widget_ids UUID[])
LANGUAGE plpgsql
VOLATILE
SECURITY INVOKER
SET search_path = pg_catalog, public
AS $$
DECLARE
    v_org       UUID;
    v_dashboard UUID;
    v_caps      TEXT[];
    v_brands    UUID[];
    v_filters   JSONB;
    v_widgets   UUID[];
    v_live      BOOLEAN;
    v_prev_hash TEXT := COALESCE(current_setting('app.share_token_hash', true), '');
    v_prev_org  TEXT := COALESCE(current_setting('app.org', true), '');
BEGIN
    PERFORM set_config('app.share_token_hash', encode(p_token_hash, 'hex'), true);
    SELECT l.org_id, l.dashboard_id, l.authorized_capabilities, l.authorized_brand_ids, l.snapshot_global_filters, l.authorized_widget_ids
      INTO v_org, v_dashboard, v_caps, v_brands, v_filters, v_widgets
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
        authorized_brand_ids := v_brands;
        snapshot_global_filters := v_filters;
        authorized_widget_ids := v_widgets;
        RETURN NEXT;
    END IF;
END
$$;

GRANT EXECUTE ON FUNCTION resolve_dashboard_share_link(BYTEA) TO PUBLIC;
