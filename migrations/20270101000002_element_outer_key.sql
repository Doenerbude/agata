-- What the foreign keys refer to. A partial index would not do for them. Making it reads the
-- whole table once, and writing waits for that long; the same is true for the next one.
CREATE UNIQUE INDEX element_instance_outer_key ON element_instance (outer_key);
