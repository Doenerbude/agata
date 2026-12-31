-- For the foreign key of the next migration, which looks here for what is attached to a
-- deleted element. element_instance_parent does the same for the parent.
CREATE INDEX element_instance_attached ON element_instance (attached_to)
    WHERE attached_to IS NOT NULL;
