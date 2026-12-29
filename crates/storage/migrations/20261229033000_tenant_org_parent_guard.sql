-- Story 70.2 — a row's org_id must be its parent's owning organization.
--
-- Stops an insert that omits org_id outside a tenant scope (and so falls back
-- to the default organization) from storing a row under a parent that belongs
-- to another organization.
--
-- The triggers run AFTER the row so that row-security and foreign-key errors
-- are raised first and keep their meaning. An update is checked only when it
-- changes org_id or the parent key, so rows the backfill reported as ambiguous
-- can still change status; they cannot be re-attributed or re-parented wrongly.
--
-- contributions and anonymous_contributions are checked against their project.
--
-- Not covered: plugin_installs (organization-level, no parent).

-- A hosted project's row-security column is its organization_id. Rows whose
-- organization_id names no organization are left alone.
CREATE FUNCTION tenant_org_project_guard() RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    IF NEW.organization_id IS NOT NULL
       AND NEW.organization_id <> NEW.org_id
       AND EXISTS (SELECT 1 FROM organizations o WHERE o.id = NEW.organization_id) THEN
        RAISE EXCEPTION 'project % belongs to another organization than its org_id', NEW.id
            USING ERRCODE = '23514', CONSTRAINT = 'tenant_org_parent_guard';
    END IF;
    RETURN NULL;
END
$$;

-- TG_ARGV[0] = parent key column, TG_ARGV[1] = parent table.
--
-- The parent chain is read with app.org set to the row's org_id, so it works
-- under forced row security; every link also names that organization, so it
-- holds for roles that bypass row security.
CREATE FUNCTION tenant_org_parent_guard() RETURNS trigger
LANGUAGE plpgsql
AS $$
DECLARE
    previous TEXT := COALESCE(current_setting('app.org', true), '');
    parent   UUID;
    owned    BOOLEAN;
    projects_join CONSTANT TEXT :=
        ' AND pj.org_id = $2 AND (pj.organization_id IS NULL OR pj.organization_id = $2
          OR NOT EXISTS (SELECT 1 FROM organizations o WHERE o.id = pj.organization_id))';
    chain    TEXT;
BEGIN
    EXECUTE format('SELECT ($1).%I', TG_ARGV[0]) INTO parent USING NEW;
    IF parent IS NULL THEN
        RETURN NULL;
    END IF;

    chain := CASE TG_ARGV[1]
        WHEN 'projects' THEN
            'FROM projects pj WHERE pj.id = $1'
        WHEN 'prompts' THEN
            'FROM prompts p JOIN projects pj ON pj.id = p.project_id
             WHERE p.id = $1 AND p.org_id = $2'
        WHEN 'prompt_runs' THEN
            'FROM prompt_runs r JOIN prompts p ON p.id = r.prompt_id
             JOIN projects pj ON pj.id = p.project_id
             WHERE r.id = $1 AND r.org_id = $2 AND p.org_id = $2'
        WHEN 'schedules' THEN
            'FROM schedules s JOIN projects pj ON pj.id = s.project_id
             WHERE s.id = $1 AND s.org_id = $2'
        WHEN 'webhooks' THEN
            'FROM webhooks w JOIN projects pj ON pj.id = w.project_id
             WHERE w.id = $1 AND w.org_id = $2'
    END;

    PERFORM set_config('app.org', NEW.org_id::text, true);
    EXECUTE 'SELECT EXISTS (SELECT 1 ' || chain || projects_join || ')'
        INTO owned USING parent, NEW.org_id;

    -- recommendations.project_id has no foreign key: a project that does not
    -- exist at all has no owner to contradict.
    IF NOT owned AND TG_ARGV[1] = 'projects' THEN
        owned := NOT tenant_project_exists(parent);
    END IF;
    PERFORM set_config('app.org', previous, true);

    IF NOT owned THEN
        RAISE EXCEPTION
            '% row does not belong to the organization of its parent %', TG_TABLE_NAME, TG_ARGV[1]
            USING ERRCODE = '23514', CONSTRAINT = 'tenant_org_parent_guard';
    END IF;
    RETURN NULL;
END
$$;

CREATE TRIGGER zz_tenant_org_guard_insert
    AFTER INSERT ON projects FOR EACH ROW
    EXECUTE FUNCTION tenant_org_project_guard();
CREATE TRIGGER zz_tenant_org_guard_update
    AFTER UPDATE ON projects FOR EACH ROW
    WHEN (OLD.org_id IS DISTINCT FROM NEW.org_id
          OR OLD.organization_id IS DISTINCT FROM NEW.organization_id)
    EXECUTE FUNCTION tenant_org_project_guard();

DO $$
DECLARE
    spec TEXT[];
BEGIN
    FOREACH spec SLICE 1 IN ARRAY ARRAY[
        ['prompts', 'project_id', 'projects'],
        ['schedules', 'project_id', 'projects'],
        ['webhooks', 'project_id', 'projects'],
        ['alert_rules', 'project_id', 'projects'],
        ['recommendations', 'project_id', 'projects'],
        ['audit_runs', 'project_id', 'projects'],
        ['api_keys', 'project_id', 'projects'],
        ['notification_targets', 'project_id', 'projects'],
        ['benchmark_consent', 'project_id', 'projects'],
        ['contributions', 'project_id', 'projects'],
        ['anonymous_contributions', 'project_id', 'projects'],
        ['prompt_runs', 'prompt_id', 'prompts'],
        ['mentions', 'prompt_run_id', 'prompt_runs'],
        ['citations', 'prompt_run_id', 'prompt_runs'],
        ['schedule_ticks', 'schedule_id', 'schedules'],
        ['webhook_deliveries', 'webhook_id', 'webhooks']
    ] LOOP
        EXECUTE format(
            'CREATE TRIGGER zz_tenant_org_guard_insert AFTER INSERT ON %I FOR EACH ROW
             EXECUTE FUNCTION tenant_org_parent_guard(%L, %L)',
            spec[1], spec[2], spec[3]
        );
        EXECUTE format(
            'CREATE TRIGGER zz_tenant_org_guard_update AFTER UPDATE ON %I FOR EACH ROW
             WHEN (OLD.org_id IS DISTINCT FROM NEW.org_id OR OLD.%I IS DISTINCT FROM NEW.%I)
             EXECUTE FUNCTION tenant_org_parent_guard(%L, %L)',
            spec[1], spec[2], spec[2], spec[2], spec[3]
        );
    END LOOP;
END $$;
