-- Indexes for the list of jobs (#117), see 20261225000002_list_instances.sql.
CREATE INDEX job_process_id ON job (process_instance_id, id) WHERE process_instance_id IS NOT NULL;
-- Jobs without attempts, as in 20261225000004_list_external_tasks.sql.
CREATE INDEX job_failed ON job (id) WHERE retries <= 0 AND id IS NOT NULL;
CREATE INDEX job_failed_process ON job (process_instance_id, id)
    WHERE retries <= 0 AND process_instance_id IS NOT NULL;
