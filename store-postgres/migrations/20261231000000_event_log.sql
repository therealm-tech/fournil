-- The history of what fournil observed and did, one CloudEvents document per row, only ever
-- appended to: no component's role may change or delete a row.
CREATE TABLE event_log (
    -- The order of the log, which a reader goes on from.
    seq bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    id uuid GENERATED ALWAYS AS ((cloudevent ->> 'id')::uuid) STORED NOT NULL UNIQUE,
    cloudevent jsonb NOT NULL
);

CREATE INDEX event_log_type ON event_log ((cloudevent ->> 'type'), seq);

-- One append at a time, from before its `seq` is drawn until it commits. Without it, an event
-- could commit after one of a higher `seq`, and a reader already past that one would never see
-- it.
CREATE FUNCTION event_log_one_at_a_time() RETURNS trigger LANGUAGE plpgsql
-- Any role may take an advisory lock: whoever keeps this one makes the appends fail rather than
-- hang.
SET lock_timeout = '5s'
AS $$
BEGIN
    -- "fourelog" in ASCII.
    PERFORM pg_advisory_xact_lock(7381247448471859047);
    RETURN NULL;
END
$$;

CREATE TRIGGER event_log_one_at_a_time
BEFORE INSERT ON event_log
FOR EACH STATEMENT EXECUTE FUNCTION event_log_one_at_a_time();

-- Wakes the readers, which look in the table for what was appended: the notification itself
-- says nothing.
CREATE FUNCTION event_log_notify() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    PERFORM pg_notify('fournil_event_log', '');
    RETURN NULL;
END
$$;

CREATE TRIGGER event_log_notify
AFTER INSERT ON event_log
FOR EACH STATEMENT EXECUTE FUNCTION event_log_notify();

-- How far a consumer that must not start again from the beginning went in the log.
CREATE TABLE event_cursors (
    consumer text PRIMARY KEY,
    seq bigint NOT NULL
);
