-- Timers and formats of instances (ADR-0077, ADR-0084, #196). This migration and the next
-- two add one column each to one table. A column that can be NULL and has no default only
-- changes the catalog, so each needs its table only for a moment. Nodes of an earlier
-- version go on: none of their statements names the columns.
--
-- The oldest format that a node must know for this instance, if that is higher than the
-- one of its definition. NULL: that of the definition.
ALTER TABLE process_instance ADD COLUMN required_format smallint;
