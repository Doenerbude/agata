-- Indexes for the list of external tasks (#117), see 20261225000002_list_instances.sql.
CREATE INDEX external_task_process_id ON external_task (process_instance_id, id)
    WHERE process_instance_id IS NOT NULL;
-- Tasks without retries. Usually there are few, so these indexes cost almost nothing. Each
-- one can only be used by statements that compare its first column.
CREATE INDEX external_task_failed ON external_task (id) WHERE retries <= 0 AND id IS NOT NULL;
CREATE INDEX external_task_failed_topic ON external_task (topic, id)
    WHERE retries <= 0 AND topic IS NOT NULL;
CREATE INDEX external_task_failed_process ON external_task (process_instance_id, id)
    WHERE retries <= 0 AND process_instance_id IS NOT NULL;
