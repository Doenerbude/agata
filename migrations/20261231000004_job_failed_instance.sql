-- The jobs without attempts of instances that exist, for the list of failed instances. The
-- job of a start names an instance that is still to come (ADR-0077 point 12), and there can
-- be many of them; two of these kinds come later (docs/plans/m5-events-and-scopes.md). The condition is written in another way than that of job_failed_process,
-- so a statement for one of the two indexes can never use the other one. That one stays for
-- the jobs of one instance.
CREATE INDEX job_failed_instance ON job (process_instance_id, id)
    WHERE coalesce(retries <= 0, false) AND process_instance_id IS NOT NULL
        AND kind NOT IN ('timer_start', 'call_start', 'message_start');
