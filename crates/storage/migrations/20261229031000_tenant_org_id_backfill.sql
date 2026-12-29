-- Story 70.2 — backfill org_id (the row-level-security column) with the owning
-- organization on rows written before every insert stamped it. Forward-only
-- and idempotent: a second run changes nothing.
--
-- Only hosted projects are touched. The owner is projects.organization_id, or
-- projects.org_id when organization_id is NULL and org_id is not the default
-- organization (hosted projects created through the API before this story);
-- those projects also get organization_id = org_id. Self-host projects
-- (organization_id NULL, org_id the default organization) are left unchanged.
-- Every other row takes the owner of its project. A row is left unchanged, and
-- counted, when the organization_id values along its parent chain disagree with
-- that owner, when its org_id is already a third organization, or when the
-- project's owner names no organization. To list such rows later, run
-- crates/storage/verification/tenant_org_ambiguous_rows.sql.
--
-- Runs under a NOSUPERUSER NOBYPASSRLS table owner with FORCE ROW LEVEL
-- SECURITY. Moving a row between organizations cannot satisfy the org_id
-- policies under any single app.org, so a permissive policy for the migration
-- role alone is created and dropped inside this transaction. Row security is
-- never disabled. The migration raises, and rolls back, when it cannot create
-- those policies, when a restrictive policy could hide rows, or when an
-- attributable row was not updated.

DO $backfill$
DECLARE
    -- Parents before children. The second element is the column that carries
    -- the owning organization.
    specs CONSTANT TEXT[][] := ARRAY[
        ['projects', 'org_id'],
        ['prompts', 'org_id'],
        ['schedules', 'org_id'],
        ['webhooks', 'org_id'],
        ['notification_targets', 'org_id'],
        ['api_keys', 'org_id'],
        ['benchmark_consent', 'org_id'],
        ['contributions', 'org_id'],
        ['recommendations', 'org_id'],
        ['audit_runs', 'org_id'],
        ['alert_rules', 'org_id'],
        ['prompt_runs', 'org_id'],
        ['schedule_ticks', 'org_id'],
        ['webhook_deliveries', 'org_id'],
        ['mentions', 'org_id'],
        ['citations', 'org_id'],
        ['anonymous_contributions', 'org_id'],
        -- No org_id column: their policies read COALESCE(organization_id, tenant_id).
        ['extracted_claims', 'organization_id'],
        ['brand_ground_truth_facts', 'organization_id']
    ];
    i            INT;
    tbl          TEXT;
    col          TEXT;
    dflt         UUID;
    expected     BIGINT;
    changed      BIGINT;
    remaining    BIGINT;
    ambiguous    BIGINT;
    restrictive  TEXT;
BEGIN
    SELECT id INTO STRICT dflt FROM organizations WHERE slug = 'default';

    SELECT string_agg(c.relname || '.' || p.polname, ', ')
      INTO restrictive
      FROM pg_policy p
      JOIN pg_class c ON c.oid = p.polrelid
     WHERE NOT p.polpermissive
       AND c.relnamespace = 'public'::regnamespace
       AND c.relname IN (SELECT specs[n][1] FROM generate_subscripts(specs, 1) AS n);
    IF restrictive IS NOT NULL THEN
        RAISE EXCEPTION
            'tenant backfill: restrictive row-security policies could hide rows: %', restrictive;
    END IF;

    FOR i IN 1 .. array_length(specs, 1) LOOP
        tbl := specs[i][1];
        EXECUTE format('DROP POLICY IF EXISTS tenant_backfill_70_2 ON %I', tbl);
        EXECUTE format(
            'CREATE POLICY tenant_backfill_70_2 ON %I TO CURRENT_USER USING (true) WITH CHECK (true)',
            tbl
        );
    END LOOP;

    DROP TABLE IF EXISTS tenant_owner, tenant_attribution;

    CREATE TEMP TABLE tenant_owner ON COMMIT DROP AS
    SELECT p.id                                                 AS project_id,
           COALESCE(o.id, p.org_id)                             AS target,
           -- The project itself cannot be attributed, so nothing under it is.
           (o.id IS NULL OR p.org_id NOT IN (dflt, o.id))       AS blocked,
           -- Hosted by org_id alone: organization_id has to be set as well.
           p.organization_id IS NULL                            AS adopt
      FROM projects p
      LEFT JOIN organizations o ON o.id = COALESCE(p.organization_id, p.org_id)
     WHERE p.organization_id IS NOT NULL OR p.org_id <> dflt;

    CREATE TEMP TABLE tenant_attribution (
        tbl      TEXT    NOT NULL,
        id       UUID    NOT NULL,
        current  UUID    NOT NULL,
        target   UUID    NOT NULL,
        conflict BOOLEAN NOT NULL
    ) ON COMMIT DROP;

    INSERT INTO tenant_attribution
    SELECT 'projects', p.id, p.org_id, w.target, w.blocked
      FROM projects p JOIN tenant_owner w ON w.project_id = p.id;

    -- Children of a project that carry their own organization_id.
    FOREACH tbl IN ARRAY ARRAY[
        'prompts', 'schedules', 'webhooks', 'notification_targets', 'api_keys',
        'benchmark_consent'
    ] LOOP
        EXECUTE format(
            'INSERT INTO tenant_attribution
             SELECT %L, x.id, x.org_id, w.target,
                    w.blocked
                    OR COALESCE(x.organization_id, w.target) <> w.target
                    OR x.org_id NOT IN ($1, w.target)
               FROM %I x JOIN tenant_owner w ON w.project_id = x.project_id',
            tbl, tbl
        ) USING dflt;
    END LOOP;

    FOREACH tbl IN ARRAY ARRAY['recommendations', 'audit_runs', 'alert_rules'] LOOP
        EXECUTE format(
            'INSERT INTO tenant_attribution
             SELECT %L, x.id, x.org_id, w.target,
                    w.blocked OR x.org_id NOT IN ($1, w.target)
               FROM %I x JOIN tenant_owner w ON w.project_id = x.project_id',
            tbl, tbl
        ) USING dflt;
    END LOOP;

    INSERT INTO tenant_attribution
    SELECT 'prompt_runs', r.id, r.org_id, w.target,
           w.blocked
           OR COALESCE(r.organization_id, w.target) <> w.target
           OR COALESCE(p.organization_id, w.target) <> w.target
           OR p.org_id NOT IN (dflt, w.target)
           OR r.org_id NOT IN (dflt, w.target)
      FROM prompt_runs r
      JOIN prompts p ON p.id = r.prompt_id
      JOIN tenant_owner w ON w.project_id = p.project_id;

    INSERT INTO tenant_attribution
    SELECT 'schedule_ticks', t.id, t.org_id, w.target,
           w.blocked
           OR COALESCE(t.organization_id, w.target) <> w.target
           OR COALESCE(s.organization_id, w.target) <> w.target
           OR s.org_id NOT IN (dflt, w.target)
           OR t.org_id NOT IN (dflt, w.target)
      FROM schedule_ticks t
      JOIN schedules s ON s.id = t.schedule_id
      JOIN tenant_owner w ON w.project_id = s.project_id;

    INSERT INTO tenant_attribution
    SELECT 'webhook_deliveries', d.id, d.org_id, w.target,
           w.blocked
           OR COALESCE(d.organization_id, w.target) <> w.target
           OR COALESCE(h.organization_id, w.target) <> w.target
           OR h.org_id NOT IN (dflt, w.target)
           OR d.org_id NOT IN (dflt, w.target)
      FROM webhook_deliveries d
      JOIN webhooks h ON h.id = d.webhook_id
      JOIN tenant_owner w ON w.project_id = h.project_id;

    FOREACH tbl IN ARRAY ARRAY['mentions', 'citations'] LOOP
        EXECUTE format(
            'INSERT INTO tenant_attribution
             SELECT %L, x.id, x.org_id, w.target,
                    w.blocked
                    OR COALESCE(x.organization_id, w.target) <> w.target
                    OR COALESCE(r.organization_id, w.target) <> w.target
                    OR COALESCE(p.organization_id, w.target) <> w.target
                    OR r.org_id NOT IN ($1, w.target)
                    OR p.org_id NOT IN ($1, w.target)
                    OR x.org_id NOT IN ($1, w.target)
               FROM %I x
               JOIN prompt_runs r ON r.id = x.prompt_run_id
               JOIN prompts p ON p.id = r.prompt_id
               JOIN tenant_owner w ON w.project_id = p.project_id',
            tbl, tbl
        ) USING dflt;
    END LOOP;

    -- Contributions have no organization_id of their own: the project, the
    -- consent record and (anonymous tier) the prompt run must agree.
    INSERT INTO tenant_attribution
    SELECT 'contributions', x.id, x.org_id, w.target,
           w.blocked
           OR COALESCE(b.organization_id, w.target) <> w.target
           OR b.org_id NOT IN (dflt, w.target)
           OR b.project_id <> x.project_id
           OR x.org_id NOT IN (dflt, w.target)
      FROM contributions x
      JOIN benchmark_consent b ON b.id = x.consent_record_id
      JOIN tenant_owner w ON w.project_id = x.project_id;

    INSERT INTO tenant_attribution
    SELECT 'anonymous_contributions', x.id, x.org_id, w.target,
           w.blocked
           OR COALESCE(b.organization_id, w.target) <> w.target
           OR b.org_id NOT IN (dflt, w.target)
           OR b.project_id <> x.project_id
           OR COALESCE(r.organization_id, w.target) <> w.target
           OR COALESCE(p.organization_id, w.target) <> w.target
           OR r.org_id NOT IN (dflt, w.target)
           OR p.org_id NOT IN (dflt, w.target)
           OR p.project_id <> x.project_id
           OR x.org_id NOT IN (dflt, w.target)
      FROM anonymous_contributions x
      JOIN benchmark_consent b ON b.id = x.consent_record_id
      JOIN prompt_runs r ON r.id = x.prompt_run_id
      JOIN prompts p ON p.id = r.prompt_id
      JOIN tenant_owner w ON w.project_id = x.project_id;

    INSERT INTO tenant_attribution
    SELECT 'extracted_claims', c.id, COALESCE(c.organization_id, c.tenant_id, dflt), w.target,
           w.blocked
           OR COALESCE(r.organization_id, w.target) <> w.target
           OR COALESCE(p.organization_id, w.target) <> w.target
           OR COALESCE(c.organization_id, c.tenant_id, dflt) NOT IN (dflt, w.target)
      FROM extracted_claims c
      JOIN prompt_runs r ON r.id = c.prompt_run_id
      JOIN prompts p ON p.id = r.prompt_id
      JOIN tenant_owner w ON w.project_id = p.project_id;

    INSERT INTO tenant_attribution
    SELECT 'brand_ground_truth_facts', f.id,
           COALESCE(f.organization_id, f.tenant_id, dflt), w.target,
           w.blocked OR COALESCE(f.organization_id, f.tenant_id, dflt) NOT IN (dflt, w.target)
      FROM brand_ground_truth_facts f
      JOIN tenant_owner w ON w.project_id = f.project_id;

    FOR i IN 1 .. array_length(specs, 1) LOOP
        tbl := specs[i][1];
        col := specs[i][2];

        SELECT count(*) INTO expected
          FROM tenant_attribution a
         WHERE a.tbl = specs[i][1] AND NOT a.conflict AND a.current <> a.target;

        EXECUTE format(
            'UPDATE %I t SET %I = a.target
               FROM tenant_attribution a
              WHERE a.tbl = %L AND a.id = t.id AND NOT a.conflict AND a.current <> a.target',
            tbl, col, tbl
        );
        GET DIAGNOSTICS changed = ROW_COUNT;

        EXECUTE format(
            'SELECT count(*) FROM %I t JOIN tenant_attribution a ON a.id = t.id
              WHERE a.tbl = %L AND NOT a.conflict AND a.current <> a.target
                AND t.%I IS DISTINCT FROM a.target',
            tbl, tbl, col
        ) INTO remaining;

        IF changed <> expected OR remaining <> 0 THEN
            RAISE EXCEPTION
                'tenant backfill: % of % attributable rows in % were updated (% still wrong)',
                changed, expected, tbl, remaining;
        END IF;

        SELECT count(*) INTO ambiguous
          FROM tenant_attribution a
         WHERE a.tbl = specs[i][1] AND a.conflict;

        RAISE NOTICE 'tenant backfill: table=% updated=% ambiguous_unchanged=%',
            tbl, changed, ambiguous;
    END LOOP;

    SELECT count(*) INTO expected FROM tenant_owner w WHERE w.adopt AND NOT w.blocked;

    UPDATE projects p SET organization_id = w.target
      FROM tenant_owner w
     WHERE w.project_id = p.id AND w.adopt AND NOT w.blocked;
    GET DIAGNOSTICS changed = ROW_COUNT;

    SELECT count(*) INTO remaining
      FROM projects p JOIN tenant_owner w ON w.project_id = p.id
     WHERE w.adopt AND NOT w.blocked AND p.organization_id IS DISTINCT FROM w.target;

    IF changed <> expected OR remaining <> 0 THEN
        RAISE EXCEPTION
            'tenant backfill: organization_id was set on % of % hosted projects (% still wrong)',
            changed, expected, remaining;
    END IF;
    RAISE NOTICE 'tenant backfill: projects organization_id set=%', changed;

    FOR i IN 1 .. array_length(specs, 1) LOOP
        EXECUTE format('DROP POLICY tenant_backfill_70_2 ON %I', specs[i][1]);
    END LOOP;

    DROP TABLE tenant_owner, tenant_attribution;
END
$backfill$;

CREATE INDEX IF NOT EXISTS projects_organization_id_idx
    ON projects (organization_id) WHERE organization_id IS NOT NULL;
