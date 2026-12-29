-- Story 70.2 — finding the owning organization, and due background work, before
-- any tenant is known.
--
-- Both functions are SECURITY INVOKER, like lookup_api_key_by_hash: row
-- security stays in force, one organization is visited at a time with a
-- transaction-local app.org, and the previous value is restored. They grant a
-- caller nothing it could not already read by setting app.org itself, and they
-- return identifiers and timestamps only, never tenant content. Every query
-- also names the organization, so a role that bypasses row security gets the
-- same answer.

-- The organization that owns a project, or NULL when no project has that id.
CREATE FUNCTION lookup_project_org(p_project UUID) RETURNS UUID
LANGUAGE plpgsql
AS $$
DECLARE
    candidate UUID;
    owner     UUID;
    previous  TEXT := COALESCE(current_setting('app.org', true), '');
BEGIN
    FOR candidate IN SELECT o.id FROM organizations o LOOP
        PERFORM set_config('app.org', candidate::text, true);
        SELECT p.org_id INTO owner FROM projects p
         WHERE p.id = p_project AND p.org_id = candidate;
        EXIT WHEN owner IS NOT NULL;
    END LOOP;
    PERFORM set_config('app.org', previous, true);
    RETURN owner;
END
$$;

-- Due background work across organizations. Kinds:
--   project           active projects (work_id = project id)
--   schedule_project  projects with an unpaused schedule (work_id = project id)
--   webhook_delivery  pending deliveries due at p_before (work_id = delivery id)
--   stale_tick        ticks claimed before p_before and never completed
--                     (work_id = tick id)
-- p_limit bounds the rows read per organization; NULL reads all.
CREATE FUNCTION discover_background_work(p_kind TEXT, p_before TIMESTAMPTZ, p_limit BIGINT)
RETURNS TABLE (work_id UUID, org_id UUID, due_at TIMESTAMPTZ, queued_at TIMESTAMPTZ)
LANGUAGE plpgsql
AS $$
#variable_conflict use_column
DECLARE
    candidate UUID;
    previous  TEXT := COALESCE(current_setting('app.org', true), '');
BEGIN
    IF p_kind IS NULL
       OR p_kind NOT IN ('project', 'schedule_project', 'webhook_delivery', 'stale_tick') THEN
        RAISE EXCEPTION 'unknown background work kind: %', p_kind;
    END IF;

    FOR candidate IN SELECT o.id FROM organizations o LOOP
        PERFORM set_config('app.org', candidate::text, true);
        IF p_kind = 'project' THEN
            RETURN QUERY
                SELECT p.id, p.org_id, p.created_at, p.created_at FROM projects p
                 WHERE p.org_id = candidate AND p.archived_at IS NULL
                 ORDER BY p.created_at, p.id
                 LIMIT p_limit;
        ELSIF p_kind = 'schedule_project' THEN
            RETURN QUERY
                SELECT DISTINCT s.project_id, s.org_id, NULL::timestamptz, NULL::timestamptz
                  FROM schedules s
                 WHERE s.org_id = candidate AND s.paused = FALSE
                 LIMIT p_limit;
        ELSIF p_kind = 'webhook_delivery' THEN
            RETURN QUERY
                SELECT d.id, d.org_id, d.next_attempt_at, d.created_at
                  FROM webhook_deliveries d
                 WHERE d.org_id = candidate
                   AND d.status = 'pending'
                   AND (d.next_attempt_at IS NULL OR d.next_attempt_at <= p_before)
                 ORDER BY d.next_attempt_at NULLS FIRST, d.created_at
                 LIMIT p_limit;
        ELSE
            RETURN QUERY
                SELECT t.id, t.org_id, t.claimed_at, t.claimed_at FROM schedule_ticks t
                 WHERE t.org_id = candidate
                   AND t.status = 'claimed'
                   AND t.completed_at IS NULL
                   AND t.claimed_at < p_before
                 LIMIT p_limit;
        END IF;
    END LOOP;
    PERFORM set_config('app.org', previous, true);
END
$$;
