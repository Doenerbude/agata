-- See 20261231000001_removed_starts.sql. The time from which the cycle in "repeat" counts.
-- NULL for a job without a cycle.
ALTER TABLE job ADD COLUMN repeat_from timestamptz;
