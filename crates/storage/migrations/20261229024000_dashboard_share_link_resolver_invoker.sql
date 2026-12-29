-- Story 69.2 — runs resolve_dashboard_share_link as SECURITY INVOKER with a
-- fixed search_path, so a role with table privileges needs no further grant.
--
-- Row-level security on dashboard_share_links is unchanged (ENABLE + FORCE).

ALTER FUNCTION resolve_dashboard_share_link(BYTEA) SECURITY INVOKER;
ALTER FUNCTION resolve_dashboard_share_link(BYTEA) SET search_path = pg_catalog, public;

GRANT EXECUTE ON FUNCTION resolve_dashboard_share_link(BYTEA) TO PUBLIC;
