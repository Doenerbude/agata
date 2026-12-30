-- See 20261230000002_instance_format.sql. When a timer fires, apart from the time of the
-- next attempt in due_at: new retries never make it due before this. NULL for a job that
-- has no such time.
ALTER TABLE job ADD COLUMN planned_at timestamptz;
