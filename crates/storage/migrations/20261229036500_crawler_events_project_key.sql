-- Story 70.3 fix: crawler events are unique per project.
--
-- The key was UNIQUE (source_adapter, raw_event_id) for the whole deployment,
-- so one project's event id made every other project's row with the same id
-- disappear in the sink's ON CONFLICT DO NOTHING. The key now starts with
-- project_id.
--
-- Existing rows: every set of rows that is unique on (source_adapter,
-- raw_event_id) is also unique on (project_id, source_adapter, raw_event_id),
-- so the new index cannot fail on data the old key accepted. No row is changed.
--
-- Locks: the index build blocks writes to crawler_events (not reads) while it
-- runs; the constraint swap after it takes a short full lock. On a large table an
-- operator can avoid the write block by running this one statement by hand
-- before the upgrade, outside a transaction:
--
--   CREATE UNIQUE INDEX CONCURRENTLY crawler_events_project_source_raw_unique
--       ON crawler_events (project_id, source_adapter, raw_event_id);
--
-- The migration then adopts that index. A concurrent build that fails leaves
-- an invalid index of that name behind: run
--
--   DROP INDEX crawler_events_project_source_raw_unique;
--
-- and start the build again, or the migration stops. An index of that name with other
-- columns stops the migration here; an invalid, non-unique or partial one is
-- refused by ADD CONSTRAINT ... USING INDEX. Grants, ownership and row
-- security of the table are not touched.

DO $$
DECLARE
    found_columns text[];
BEGIN
    SELECT array_agg(a.attname::text ORDER BY k.ord)
      INTO found_columns
      FROM pg_index i
      JOIN pg_class c ON c.oid = i.indexrelid
      CROSS JOIN LATERAL unnest(i.indkey::smallint[]) WITH ORDINALITY AS k(attnum, ord)
      LEFT JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = k.attnum
     WHERE c.relname = 'crawler_events_project_source_raw_unique'
       AND c.relnamespace = 'public'::regnamespace;
    IF found_columns IS NOT NULL
       AND found_columns IS DISTINCT FROM ARRAY['project_id', 'source_adapter', 'raw_event_id'] THEN
        RAISE EXCEPTION
            'index crawler_events_project_source_raw_unique exists with columns %; drop it and run the migration again',
            found_columns;
    END IF;
END $$;

CREATE UNIQUE INDEX IF NOT EXISTS crawler_events_project_source_raw_unique
    ON public.crawler_events (project_id, source_adapter, raw_event_id);

ALTER TABLE public.crawler_events
    DROP CONSTRAINT IF EXISTS crawler_events_source_raw_unique,
    ADD CONSTRAINT crawler_events_project_source_raw_unique
        UNIQUE USING INDEX crawler_events_project_source_raw_unique;
