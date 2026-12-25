-- Indexes that others have replaced (#117),
-- see 20261225000002_list_instances.sql.
DROP INDEX user_task_process;
DROP INDEX user_task_assignee;
-- Rows of this table live for a short time, as those of `job`: see 20261225000001_jobs.sql.
ALTER TABLE user_task
    SET (autovacuum_vacuum_scale_factor = 0.02, autovacuum_vacuum_threshold = 500);
