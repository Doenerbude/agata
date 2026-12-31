-- Reads the table once for each of them. Others can read and write it meanwhile.
ALTER TABLE element_instance
    VALIDATE CONSTRAINT element_instance_outer_key_check,
    VALIDATE CONSTRAINT element_instance_parent_id_fkey,
    VALIDATE CONSTRAINT element_instance_attached_to_fkey;
