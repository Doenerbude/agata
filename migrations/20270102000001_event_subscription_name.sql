-- Whatever waits for a message (ADR-0078, #201). This migration and the next two change one
-- thing each. Nodes of an earlier version go on: no version before this one has written a row
-- in event_subscription, and they leave instances with a newer format alone (ADR-0084).
--
-- For a search that begins with the name, and for one that has found an instance by something
-- else. The table is empty, so this takes only a moment. The column correlation_key and the
-- rows without an instance are for later features (docs/plans/m5-events-and-scopes.md).
--
-- A search names the condition in the same way. The coalesce keeps out the index
-- event_subscription_process: a plan from when the table was empty would read all of it.
CREATE INDEX event_subscription_name ON event_subscription (name, process_instance_id)
    WHERE kind = 'message' AND coalesce(process_instance_id IS NOT NULL, false);
