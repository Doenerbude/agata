-- The jobs without attempts of instances that exist, for the list of failed instances. The
-- job of a start has only a key instead of an instance (ADR-0077 point 12), and there can
-- be many of them; two of these kinds come later (docs/plans/m5-events-and-scopes.md).
--
-- Only the statement for that list has the expression in the index, so it cannot use any
-- other index: one on the column itself would lead it through all jobs. The index
-- job_failed_process stays for the jobs of one instance.
--
-- Making it reads the whole table once, and writing waits for that long, as for the index
-- before it.
CREATE INDEX job_failed_instance
    ON job ((coalesce(process_instance_id, '00000000-0000-0000-0000-000000000000')))
    WHERE coalesce(retries <= 0, false)
        AND kind NOT IN ('timer_start', 'call_start', 'message_start');
