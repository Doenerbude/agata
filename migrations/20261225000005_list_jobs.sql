-- Indexes for the list of jobs (#117), see 20261225000002_list_instances.sql.
CREATE INDEX job_process_id ON job (process_instance_id, id) WHERE process_instance_id IS NOT NULL;
-- Jobs without attempts. Usually there are few, so these indexes cost almost nothing.
CREATE INDEX job_failed ON job (id) WHERE retries <= 0;
CREATE INDEX job_failed_process ON job (process_instance_id, id) WHERE retries <= 0;
DROP INDEX job_process;
