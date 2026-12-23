-- Rows of these tables change often, and only in columns without an index. Free
-- space in each page lets PostgreSQL keep the new version of a row next to the old
-- one, without touching an index (a "HOT" update). Measured with
-- crates/agata-engine/examples/measure.rs.
--
-- They are also small compared to what passes through them, so the vacuum starts
-- after a fixed number of rows and not only when a fifth of the table is dead.
-- This changes settings only: no table is rewritten, and nobody is blocked.

ALTER TABLE process_instance SET
    (fillfactor = 80, autovacuum_vacuum_scale_factor = 0.02, autovacuum_vacuum_threshold = 1000);
ALTER TABLE external_task SET
    (fillfactor = 80, autovacuum_vacuum_scale_factor = 0.02, autovacuum_vacuum_threshold = 1000);
ALTER TABLE job SET
    (fillfactor = 80, autovacuum_vacuum_scale_factor = 0.02, autovacuum_vacuum_threshold = 1000);
