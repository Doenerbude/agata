-- A command names every element that it deletes. If it forgets one that is in another one or
-- attached to it, that is an error now, and the row is not deleted without a sign. Deleting
-- an instance still deletes all its rows.
--
-- The check makes sure that outer_key can only be the ID of its own row, so that what refers
-- to it refers to an element.
--
-- NOT VALID needs the table only for a moment, because no row is read. New rows are checked
-- from here on.
ALTER TABLE element_instance
    DROP CONSTRAINT element_instance_parent_id_fkey,
    ADD CONSTRAINT element_instance_outer_key_check CHECK (outer_key = id) NOT VALID,
    ADD CONSTRAINT element_instance_parent_id_fkey
        FOREIGN KEY (parent_id) REFERENCES element_instance (outer_key) NOT VALID,
    ADD CONSTRAINT element_instance_attached_to_fkey
        FOREIGN KEY (attached_to) REFERENCES element_instance (outer_key) NOT VALID;
