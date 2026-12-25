-- Indexes for the lists of the API (ADR-0068, #117). Each list goes through one index in
-- the order of the IDs, which is the order of creation, and stops when the page is full.
-- So the filters come first in an index, and the ID last.
--
-- Each of these migrations changes one table. Those that create indexes come first; while
-- they run, everybody can read the table, and writing waits. Those that drop old ones come
-- after them, in transactions of their own (20261225000007 to 11): they need the table for
-- themselves, but only for a moment, and while they wait for it they hold nothing that a
-- command could need. Nodes of an earlier version work with the new indexes as before.
--
-- "IS NOT NULL" is always true for the columns that cannot be NULL, but it has a purpose:
-- while a table is small, PostgreSQL finds an index on (definition_id, id) as good as the
-- primary key for "id = $1". A connection that keeps this plan would later read the whole
-- index for one row. With the condition, only statements that compare the column can use
-- the index.
CREATE INDEX process_instance_definition_id ON process_instance (definition_id, id)
    WHERE definition_id IS NOT NULL;
CREATE INDEX process_instance_business_key_id ON process_instance (business_key, id)
    WHERE business_key IS NOT NULL;
-- Usually empty.
CREATE INDEX process_instance_stuck ON process_instance (id) WHERE stuck;
