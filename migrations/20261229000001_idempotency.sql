-- Idempotency keys (ADR-0068 point 5, #119). No version has written to this table
-- before, so it is empty, and older nodes go on without it.
--
-- An answer is text and not jsonb, because a repeated request gets the same bytes.
ALTER TABLE idempotency_key
    DROP COLUMN response,
    ADD COLUMN status smallint NOT NULL,    -- of HTTP
    ADD COLUMN answer text NOT NULL;

-- Expired keys are deleted in batches, and their answers can be long.
ALTER TABLE idempotency_key
    SET (autovacuum_vacuum_scale_factor = 0.02, autovacuum_vacuum_threshold = 500);
