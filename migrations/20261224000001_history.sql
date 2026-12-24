-- The history of M4 (ADR-0070, #113). No version of Agata has written these
-- tables before, so they are empty and the locks are short.

-- A command finds the elements that it ends by their ID. With the index on
-- process_instance_id alone, PostgreSQL may read the whole history of an instance.
CREATE INDEX hist_element_instance_id ON hist_element_instance (id);

-- Every index costs time in every command. Whoever needs the elements of a whole
-- tree finds its instances in hist_process_instance first.
DROP INDEX hist_element_instance_root;
