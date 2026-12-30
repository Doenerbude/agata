-- The index for jobs in the order of their priority (ADR-0075, #121). Nodes of an earlier
-- version work with it as before: they go on using job_due, which stays for the jobs that
-- have waited longest and for those of the future. While it is made, everybody can read
-- the table, and writing waits, see 20261225000002_list_instances.sql.
--
-- Its condition is that of job_due, but the last part is written in another way. So a
-- statement for one of the two indexes can never use the other one, which it would read
-- from the beginning to the end.
CREATE INDEX job_priority ON job (priority DESC, due_at, id)
    WHERE lock_expires_at IS NULL AND NOT suspended AND retries > 0
        AND coalesce(lost_leases = 0, false);
