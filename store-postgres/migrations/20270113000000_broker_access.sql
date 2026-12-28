-- What lets a run reach the broker, from before it is asked for until its row is gone: any replica
-- of the broker finds there who holds a token.
CREATE TABLE broker_access (
    run_id text PRIMARY KEY,
    token_digest bytea NOT NULL UNIQUE CHECK (octet_length(token_digest) = 32),
    workspace_id uuid NOT NULL,
    project_ids text[] NOT NULL CHECK (cardinality(project_ids) > 0),
    forge text NOT NULL,
    repository_path text NOT NULL,
    issue bigint NOT NULL,
    -- The messages it starts with, until the event log says it read them, once its engine runs.
    handed_ids text[] NOT NULL DEFAULT '{}'
);

-- What the views below look for in the event log.
CREATE INDEX event_log_posted_in ON event_log ((cloudevent -> 'data' ->> 'workspaceId'), seq)
WHERE cloudevent ->> 'type' = 'tech.therealm.fournil.message.posted';

CREATE INDEX event_log_posted_by ON event_log ((cloudevent -> 'data' ->> 'runId'))
WHERE cloudevent ->> 'type' = 'tech.therealm.fournil.message.posted';

CREATE INDEX event_log_read_by ON event_log (
    (cloudevent -> 'data' ->> 'forge'),
    (cloudevent -> 'data' ->> 'repository'),
    (cloudevent -> 'data' ->> 'issue')
)
WHERE cloudevent ->> 'type' = 'tech.therealm.fournil.message.read';

CREATE INDEX event_log_let_go ON event_log (
    (cloudevent -> 'data' ->> 'forge'),
    (cloudevent -> 'data' ->> 'repository'),
    (cloudevent -> 'data' ->> 'issue'),
    seq
)
WHERE
cloudevent ->> 'type' = 'tech.therealm.fournil.ticket.moved'
AND cloudevent -> 'data' ->> 'to' IS NULL;

-- The runs reach the broker, so its role reaches these views and no table: they show and take what
-- concerns the runs in flight alone. `security_barrier` keeps a query from reading the rows they
-- leave out through the errors of its own conditions. Nothing here casts what an event holds: one
-- that is malformed would fail every read.

-- The runs a token lets in: those asked for that have not ended.
CREATE VIEW broker_grants WITH (security_barrier) AS
SELECT
    a.token_digest,
    a.run_id,
    a.workspace_id,
    a.project_ids,
    a.forge,
    a.repository_path,
    a.issue,
    (
        SELECT count(*)
        FROM event_log AS e
        WHERE
            e.cloudevent ->> 'type' = 'tech.therealm.fournil.message.posted'
            AND e.cloudevent -> 'data' ->> 'runId' = a.run_id
    ) AS posted
FROM broker_access AS a
WHERE EXISTS (
    SELECT 1 FROM runs AS r
    WHERE r.run_id = a.run_id AND r.ended_at IS NULL
);

-- The messages of the projects a run may read, but those of a ticket let go since. An event logged
-- while a ticket had one project names it under `project`.
CREATE VIEW broker_messages WITH (security_barrier) AS
SELECT
    e.seq,
    e.id,
    e.cloudevent ->> 'time' AS posted_at,
    e.cloudevent -> 'data' ->> 'workspaceId' AS workspace_id,
    coalesce(e.cloudevent -> 'data' -> 'projects', e.cloudevent -> 'data' -> 'project')
        AS project_ids,
    e.cloudevent -> 'data' ->> 'forge' AS forge,
    e.cloudevent -> 'data' ->> 'repository' AS repository_path,
    e.cloudevent -> 'data' ->> 'issue' AS issue,
    e.cloudevent -> 'data' ->> 'text' AS message
FROM event_log AS e
WHERE
    e.cloudevent ->> 'type' = 'tech.therealm.fournil.message.posted'
    AND e.cloudevent -> 'data' ->> 'workspaceId' IN (
        SELECT a.workspace_id::text FROM broker_access AS a
    )
    AND EXISTS (
        SELECT 1 FROM broker_access AS a
        WHERE
            a.workspace_id::text = e.cloudevent -> 'data' ->> 'workspaceId'
            AND coalesce(
                e.cloudevent -> 'data' -> 'projects', e.cloudevent -> 'data' -> 'project'
            ) ?| a.project_ids
    )
    AND NOT EXISTS (
        SELECT 1 FROM event_log AS m
        WHERE
            m.cloudevent ->> 'type' = 'tech.therealm.fournil.ticket.moved'
            AND m.cloudevent -> 'data' ->> 'to' IS NULL
            AND m.cloudevent -> 'data' ->> 'forge' = e.cloudevent -> 'data' ->> 'forge'
            AND m.cloudevent -> 'data' ->> 'repository' = e.cloudevent -> 'data' ->> 'repository'
            AND m.cloudevent -> 'data' ->> 'issue' = e.cloudevent -> 'data' ->> 'issue'
            AND m.seq > e.seq
    );

-- What the tickets of these runs read, or start with.
CREATE VIEW broker_readings WITH (security_barrier) AS
SELECT
    a.forge,
    a.repository_path,
    a.issue,
    e.cloudevent -> 'data' -> 'messageIds' AS message_ids
FROM broker_access AS a
INNER JOIN event_log AS e
    ON
        a.forge = e.cloudevent -> 'data' ->> 'forge'
        AND a.repository_path = e.cloudevent -> 'data' ->> 'repository'
        AND a.issue::text = e.cloudevent -> 'data' ->> 'issue'
WHERE e.cloudevent ->> 'type' = 'tech.therealm.fournil.message.read'
UNION ALL
SELECT
    a.forge,
    a.repository_path,
    a.issue,
    to_jsonb(a.handed_ids) AS message_ids
FROM broker_access AS a;

-- Where the broker appends to the event log: a message or a reading, in the name of a run its
-- token lets in and of that run's own ticket and projects.
CREATE VIEW broker_events WITH (security_barrier) AS
SELECT e.cloudevent
FROM event_log AS e
WHERE
    e.cloudevent ->> 'source' = '/fournil/broker'
    AND e.cloudevent ->> 'type' IN (
        'tech.therealm.fournil.message.posted', 'tech.therealm.fournil.message.read'
    )
    AND EXISTS (
        SELECT 1 FROM broker_access AS a
        INNER JOIN runs AS r ON a.run_id = r.run_id
        WHERE
            r.ended_at IS NULL
            AND a.run_id = e.cloudevent -> 'data' ->> 'runId'
            AND a.forge = e.cloudevent -> 'data' ->> 'forge'
            AND a.repository_path = e.cloudevent -> 'data' ->> 'repository'
            AND a.issue::text = e.cloudevent -> 'data' ->> 'issue'
            AND to_jsonb(a.project_ids) = e.cloudevent -> 'data' -> 'projects'
            AND (
                e.cloudevent ->> 'type' = 'tech.therealm.fournil.message.read'
                OR a.workspace_id::text = e.cloudevent -> 'data' ->> 'workspaceId'
            )
    )
WITH CASCADED CHECK OPTION;
