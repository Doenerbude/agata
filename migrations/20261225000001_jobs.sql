-- What running jobs needs (ADR-0066). No earlier version has written a job, so the
-- table is empty, and each statement locks it only for a moment.

ALTER TABLE job
    -- The stable code of `last_error`, as in the REST API.
    ADD COLUMN error_code text,
    -- Since when no node has been able to run the job, for example because its
    -- definition needs a newer version.
    ADD COLUMN unusable_since timestamptz,
    -- How often in a row it was put back without an attempt, because its instance, its
    -- node or the database was busy.
    ADD COLUMN put_backs integer NOT NULL DEFAULT 0;

DROP INDEX job_acquire;

-- Jobs that wait for a node. Those that are leased, suspended or without attempts are
-- not in it, and those of the future are behind all that are due. So looking for jobs
-- never reads past them.
CREATE INDEX job_due ON job (due_at, id)
    WHERE lock_expires_at IS NULL AND NOT suspended AND retries > 0 AND lost_leases = 0;

-- Jobs that have lost a lease and run alone. There are few.
CREATE INDEX job_suspect ON job (due_at, id)
    WHERE lock_expires_at IS NULL AND NOT suspended AND retries > 0 AND lost_leases > 0;

-- Leases, to find those that have expired.
CREATE INDEX job_lease ON job (lock_expires_at) WHERE lock_expires_at IS NOT NULL;

-- Rows of both tables live for a short time, and each lock moves its row in the
-- indexes. With the defaults, dead rows would add up to a fifth of the table first.
ALTER TABLE job SET (autovacuum_vacuum_scale_factor = 0.02, autovacuum_vacuum_threshold = 500);
ALTER TABLE external_task
    SET (autovacuum_vacuum_scale_factor = 0.02, autovacuum_vacuum_threshold = 500);
