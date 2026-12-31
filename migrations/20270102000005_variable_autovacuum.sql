-- The index variable_value has the values, so an update of one always needs new entries in
-- all indexes of the table. Dead rows are removed earlier for that (#201).
ALTER TABLE variable
    SET (autovacuum_vacuum_scale_factor = 0.02, autovacuum_vacuum_threshold = 500);
