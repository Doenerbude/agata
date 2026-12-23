-- The store of M4 (docs/plans/m4-store-and-api.md, section 2.4).
-- No version of Agata has written the changed tables before, so they are empty:
-- new columns need no default, and unused ones can go.

-- ───────────────────────────── Runtime ─────────────────────────────

ALTER TABLE process_instance
    ADD COLUMN stuck               boolean NOT NULL,  -- only joins wait that nothing can reach (ADR-0057)
    -- The sums of all its variables, known before any of them is loaded (ADR-0064).
    ADD COLUMN variables_size      bigint NOT NULL CHECK (variables_size >= 0),
    ADD COLUMN variables_json_size bigint NOT NULL CHECK (variables_json_size >= 0);

ALTER TABLE element_instance
    DROP COLUMN state,
    ADD COLUMN kind    text NOT NULL,       -- async_before | async_after | join | external_task | user_task
    ADD COLUMN flow_id text;                -- the flow an async boundary was reached by, or goes on with
CREATE INDEX element_instance_parent ON element_instance (parent_id) WHERE parent_id IS NOT NULL;

ALTER TABLE variable
    -- What it counts towards the limit of the instance (ADR-0059).
    ADD COLUMN size      bigint NOT NULL CHECK (size >= 0),
    -- The bytes of value::text, which can be far more.
    ADD COLUMN json_size bigint NOT NULL CHECK (json_size >= 0);

-- A task has the ID of its element instance (ADR-0067).
ALTER TABLE external_task
    DROP COLUMN element_instance_id,
    ADD COLUMN not_set text[] NOT NULL;     -- fields of the model that gave no value (ADR-0061)
CREATE INDEX external_task_process ON external_task (process_instance_id);

ALTER TABLE user_task
    DROP COLUMN element_instance_id,
    ADD COLUMN not_set          text[] NOT NULL,
    ADD COLUMN form_ref         text,
    ADD COLUMN form_binding     text,       -- latest | deployment | version | version_tag
    ADD COLUMN form_version     integer,
    ADD COLUMN form_version_tag text;

CREATE INDEX event_subscription_process ON event_subscription (process_instance_id)
    WHERE process_instance_id IS NOT NULL;

ALTER TABLE job
    ADD COLUMN compiled_format smallint,    -- that of its definition (ADR-0063); NULL without one
    ADD COLUMN lost_leases     integer NOT NULL DEFAULT 0;

ALTER TABLE idempotency_key
    DROP CONSTRAINT idempotency_key_pkey,
    ADD PRIMARY KEY (principal, key),
    ADD COLUMN request_hash bytea NOT NULL; -- SHA-256 (ADR-0068)
CREATE INDEX idempotency_key_expires ON idempotency_key (expires_at);

-- ───────────────────────────── History (ADR-0070) ─────────────────────────────

COMMENT ON COLUMN hist_element_instance.state IS 'active | completed | canceled';
DROP INDEX hist_element_instance_proc;
CREATE INDEX hist_element_instance_proc ON hist_element_instance (process_instance_id, id);

-- The variables of the process instance as they are at its end.
CREATE TABLE hist_variable (
    id                   uuid NOT NULL,
    process_instance_id  uuid NOT NULL,
    root_instance_id     uuid NOT NULL,
    name                 text NOT NULL,
    type                 text NOT NULL,
    value                jsonb,
    size                 bigint NOT NULL,
    json_size            bigint NOT NULL,
    created_at           timestamptz NOT NULL,
    removal_time         timestamptz
) PARTITION BY RANGE (removal_time);

-- Warnings of expressions, and task fields without a value.
CREATE TABLE hist_warning (
    id                   uuid NOT NULL,
    process_instance_id  uuid NOT NULL,
    root_instance_id     uuid NOT NULL,
    element_instance_id  uuid NOT NULL,
    element_id           text NOT NULL,
    source               text NOT NULL,     -- condition | input | output | field | field_not_set
    name                 text NOT NULL,     -- of the flow, the parameter or the field
    expression           text,
    message              text,              -- NULL for field_not_set
    created_at           timestamptz NOT NULL,
    removal_time         timestamptz
) PARTITION BY RANGE (removal_time);

CREATE TABLE hist_variable_open PARTITION OF hist_variable DEFAULT;
ALTER TABLE hist_variable_open
    ADD CONSTRAINT hist_variable_open_null_removal CHECK (removal_time IS NULL);
CREATE TABLE hist_warning_open PARTITION OF hist_warning DEFAULT;
ALTER TABLE hist_warning_open
    ADD CONSTRAINT hist_warning_open_null_removal CHECK (removal_time IS NULL);

CREATE INDEX hist_variable_proc ON hist_variable (process_instance_id, name);
CREATE INDEX hist_variable_root ON hist_variable (root_instance_id);
CREATE INDEX hist_warning_proc ON hist_warning (process_instance_id, id);
CREATE INDEX hist_warning_root ON hist_warning (root_instance_id);
