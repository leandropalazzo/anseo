-- Story 69.2 — the share-link resolver runs with the caller's privileges.
--
-- The restricted runtime role owns no objects and receives only table and
-- sequence grants, so a SECURITY DEFINER resolver revoked from PUBLIC failed
-- for every share token. As SECURITY INVOKER the resolver can read only what
-- the caller may already read under the existing row-level security policies:
-- the one live link whose hash is set in app.share_token_hash, then that
-- link's dashboard with app.org set. Both settings are restored before it
-- returns.
--
-- Row-level security on dashboard_share_links is unchanged (ENABLE + FORCE).

ALTER FUNCTION resolve_dashboard_share_link(BYTEA) SECURITY INVOKER;
ALTER FUNCTION resolve_dashboard_share_link(BYTEA) SET search_path = pg_catalog, public;

-- PUBLIC may execute it because it no longer runs with the owner's rights.
GRANT EXECUTE ON FUNCTION resolve_dashboard_share_link(BYTEA) TO PUBLIC;
