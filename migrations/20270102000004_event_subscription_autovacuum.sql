-- As for the table job: rows come and go with each wait, so dead ones are removed early
-- (docs/plans/m5-events-and-scopes.md, section 2.4, #201).
ALTER TABLE event_subscription
    SET (autovacuum_vacuum_scale_factor = 0.02, autovacuum_vacuum_threshold = 500);
