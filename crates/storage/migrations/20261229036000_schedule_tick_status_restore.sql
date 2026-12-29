-- Story 70.2 — 20261228120000 rebuilt schedule_ticks_status_check without the
-- original statuses, so the orphan reaper (which writes 'rolled_forward')
-- failed on every abandoned tick. Restore them alongside the newer one.
ALTER TABLE schedule_ticks
    DROP CONSTRAINT IF EXISTS schedule_ticks_status_check;

ALTER TABLE schedule_ticks
    ADD CONSTRAINT schedule_ticks_status_check
    CHECK (status IN (
        'planned',
        'claimed',
        'completed',
        'failed',
        'capped',
        'rolled_forward',
        'missed',
        'debounced',
        'paused_insufficient_credits'
    ));
