-- Story 69.2 — a share link renders the dashboard's global filters as they
-- were when the link was created. Later filter edits (for example a domain)
-- do not reach existing links. NULL means no snapshot (links created before
-- this migration); the shared view then withholds the domain.
--
-- Row-level security on dashboard_share_links is unchanged (ENABLE + FORCE).

ALTER TABLE dashboard_share_links
    ADD COLUMN snapshot_global_filters JSONB;

-- The return type changes, so the resolver is dropped and recreated. Its body
-- differs from 20261229022000 only by the new column.
DROP FUNCTION resolve_dashboard_share_link(BYTEA);

CREATE FUNCTION resolve_dashboard_share_link(p_token_hash BYTEA)
RETURNS TABLE (org_id UUID, dashboard_id UUID, authorized_capabilities TEXT[], authorized_brand_ids UUID[], snapshot_global_filters JSONB)
LANGUAGE plpgsql
VOLATILE
SECURITY DEFINER
SET search_path = public, pg_temp
AS $$
DECLARE
    v_org       UUID;
    v_dashboard UUID;
    v_caps      TEXT[];
    v_brands    UUID[];
    v_filters   JSONB;
    v_live      BOOLEAN;
    v_prev_hash TEXT := COALESCE(current_setting('app.share_token_hash', true), '');
    v_prev_org  TEXT := COALESCE(current_setting('app.org', true), '');
BEGIN
    PERFORM set_config('app.share_token_hash', encode(p_token_hash, 'hex'), true);
    SELECT l.org_id, l.dashboard_id, l.authorized_capabilities, l.authorized_brand_ids, l.snapshot_global_filters
      INTO v_org, v_dashboard, v_caps, v_brands, v_filters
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
        RETURN NEXT;
    END IF;
END
$$;

REVOKE ALL ON FUNCTION resolve_dashboard_share_link(BYTEA) FROM PUBLIC;
