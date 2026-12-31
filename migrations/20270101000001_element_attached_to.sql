-- Canceling a part of an instance (ADR-0079, ADR-0081, #198). This migration and the next
-- four change one table, each with as few locks as it can. Nodes of the last version go on:
-- none of their statements names the columns, and they have never written a parent.
--
-- Both only change the catalog. attached_to is the activity that a boundary event waits at.
-- outer_key is the ID of the element itself, if others are in it or attached to it; it is
-- what their foreign keys refer to. For each deleted row whose key is NULL, PostgreSQL has
-- nothing to check. If they referred to the ID, each deleted element would cost two searches.
ALTER TABLE element_instance
    ADD COLUMN attached_to uuid,
    ADD COLUMN outer_key   uuid;
