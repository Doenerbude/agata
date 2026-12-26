-- Two indexes for fetching external tasks, one for tasks that nobody has locked and
-- one for locks that can expire (ADR-0067). So a fetch reads only tasks that it can
-- take, however many others are locked or paused.
--
-- A version without this migration still works with these indexes, but slower. All
-- statements lock the table only for a moment, unless it has very many tasks.

DROP INDEX external_task_fetch;

CREATE INDEX external_task_never_locked ON external_task (topic, priority DESC, created_at)
    WHERE lock_expires_at IS NULL AND NOT suspended AND (retries IS NULL OR retries > 0);

CREATE INDEX external_task_expiry ON external_task (topic, lock_expires_at)
    WHERE lock_expires_at IS NOT NULL AND NOT suspended AND (retries IS NULL OR retries > 0);
