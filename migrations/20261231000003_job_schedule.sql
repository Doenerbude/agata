-- The jobs of a schedule in the order of their times (ADR-0077 point 8). It is also the
-- guard: nobody can plan the same start twice. No job has this kind yet, so the index is
-- empty, but making it reads the whole table once. While it does, everybody can read the
-- table, and writing waits, which takes longer with many jobs; see
-- 20261225000002_list_instances.sql.
CREATE UNIQUE INDEX job_schedule ON job (definition_id, planned_at) WHERE kind = 'timer_start';
