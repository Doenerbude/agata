-- See 20261230000002_instance_format.sql. The format of the instance that has written the
-- task, so a node leaves alone what it does not know. NULL: one of the formats up to 4,
-- which every node reads that knows this column.
ALTER TABLE external_task ADD COLUMN compiled_format smallint;
