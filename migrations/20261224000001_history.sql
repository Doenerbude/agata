-- The history of M4 (ADR-0070, #113). No version of Agata has written these
-- tables before, so they are empty and the locks are short.

-- A command finds the elements that it ends by their ID. With the index on
-- (process_instance_id, id) alone, PostgreSQL may read the whole history of an
-- instance. Elements that have ended leave this index, so it stays small.
CREATE INDEX hist_element_instance_open_id ON hist_element_instance_open (id)
    WHERE ended_at IS NULL;

-- Every index costs time in every command. Whoever needs the rows of a whole tree
-- finds its instances in hist_process_instance first, and then their rows by
-- process_instance_id.
DROP INDEX hist_element_instance_root;
DROP INDEX hist_variable_root;
DROP INDEX hist_warning_root;

COMMENT ON COLUMN hist_warning.source IS
    'condition | input | output | field | field_not_set | more (there were more than are kept)';
