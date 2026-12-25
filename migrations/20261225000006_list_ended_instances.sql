-- Indexes for the list of instances that have ended (#117), see
-- 20261225000002_list_instances.sql. Those that run are found in process_instance, so an
-- instance gets its entries only at its end.
--
-- The condition on the ID keeps the first index for statements that name no other filter.
CREATE INDEX hist_process_instance_state ON hist_process_instance (state, id)
    WHERE ended_at IS NOT NULL AND id IS NOT NULL;
CREATE INDEX hist_process_instance_definition ON hist_process_instance (definition_id, state, id)
    WHERE ended_at IS NOT NULL;
CREATE INDEX hist_process_instance_business_key ON hist_process_instance (business_key, state, id)
    WHERE ended_at IS NOT NULL AND business_key IS NOT NULL;
