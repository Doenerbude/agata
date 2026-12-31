-- Finds process instances by the value of a variable (ADR-0078 point 10): only variables of
-- the process instance itself, and only those with at most 256 bytes of JSON, so that an
-- entry is always small. A search has to name the same condition and the same function, and
-- compares the name and the value itself afterwards.
--
-- One hash for both keeps the entries at 8 bytes. It also leaves no condition on the name
-- alone, for which a plan from when the table was empty could read all of another index.
--
-- Making it reads the whole table once. While it does, everybody can read the table, and
-- writing variables waits, so commands wait too; this takes longer with many variables. See
-- 20261225000002_list_instances.sql. For a large database, make the index before the upgrade
-- (docs/api.md, "Upgrades"): then this does nothing.
--
-- After an upgrade to a new major version of PostgreSQL, build it again (REINDEX INDEX
-- variable_value): PostgreSQL does not document jsonb_hash_extended and hashtextextended.
CREATE INDEX IF NOT EXISTS variable_value ON variable (jsonb_hash_extended(value, hashtextextended(name, 0)))
    WHERE scope_id = process_instance_id AND json_size <= 256;
