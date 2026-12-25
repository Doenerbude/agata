-- Indexes for the list of user tasks (#117), see 20261225000002_list_instances.sql.
CREATE INDEX user_task_process_id ON user_task (process_instance_id, id)
    WHERE process_instance_id IS NOT NULL;
CREATE INDEX user_task_assignee_id ON user_task (assignee, id) WHERE assignee IS NOT NULL;
-- Tasks that nobody will find in a list of their own.
CREATE INDEX user_task_unassigned ON user_task (id)
    WHERE assignee IS NULL AND candidate_users = '{}' AND candidate_groups = '{}';
DROP INDEX user_task_process;
DROP INDEX user_task_assignee;
