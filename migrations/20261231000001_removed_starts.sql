-- Timers that start processes (ADR-0077, #197). This migration and the next ones change
-- one thing each; the first two need their table only for a moment. Nodes of an earlier version go
-- on: none of their statements names the columns, and they leave jobs of the new kind alone.
--
-- How many failed starts of its timer a definition had that were removed because of the
-- limit. The default is a constant, so no row is written.
ALTER TABLE process_definition ADD COLUMN removed_starts integer NOT NULL DEFAULT 0;
