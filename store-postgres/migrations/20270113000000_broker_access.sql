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
    handed_ids text[] NOT NULL DEFAULT '{}',
    opened_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX broker_access_ticket ON broker_access (forge, repository_path, issue);

-- The messages a run can still receive, one row for each project: a read costs the same however
-- long the event log is. The triggers of the log keep it.
CREATE TABLE live_messages (
    seq bigint NOT NULL,
    project_id text NOT NULL,
    event_id uuid NOT NULL,
    workspace_id text NOT NULL,
    forge text NOT NULL,
    repository_path text NOT NULL,
    issue text NOT NULL,
    posted_at text NOT NULL,
    message text NOT NULL,
    PRIMARY KEY (workspace_id, project_id, seq)
);

CREATE INDEX live_messages_ticket ON live_messages (
    forge, repository_path, issue, workspace_id, project_id, seq
);

-- What the views and the trigger below look for in the event log.
CREATE INDEX event_log_posted_by ON event_log ((cloudevent -> 'data' ->> 'runId'))
WHERE cloudevent ->> 'type' = 'tech.therealm.fournil.message.posted';

CREATE INDEX event_log_read_by ON event_log (
    (cloudevent -> 'data' ->> 'forge'),
    (cloudevent -> 'data' ->> 'repository'),
    (cloudevent -> 'data' ->> 'issue')
)
WHERE cloudevent ->> 'type' = 'tech.therealm.fournil.message.read';

-- `SECURITY DEFINER`: whoever appends to the log needs no right on the messages. Nothing here casts
-- what an event holds, and a message that lacks a field, or whose fields no index could hold, is
-- left out: none of these fails an append.
CREATE FUNCTION event_log_keep_live_messages() RETURNS trigger LANGUAGE plpgsql
SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    fact jsonb := NEW.cloudevent -> 'data';
BEGIN
    IF NEW.cloudevent ->> 'type' = 'tech.therealm.fournil.ticket.moved' THEN
        IF fact ->> 'to' IS NULL THEN
            DELETE FROM live_messages AS m
            WHERE m.forge = fact ->> 'forge'
                AND m.repository_path = fact ->> 'repository'
                AND m.issue = fact ->> 'issue';
        END IF;
        RETURN NULL;
    END IF;
    -- An event logged while a ticket had one project names it under `project`.
    INSERT INTO live_messages (
        seq, project_id, event_id, workspace_id, forge, repository_path, issue, posted_at, message
    )
    SELECT DISTINCT
        NEW.seq, p.project_id, NEW.id, fact ->> 'workspaceId', fact ->> 'forge',
        fact ->> 'repository', fact ->> 'issue', NEW.cloudevent ->> 'time', fact ->> 'text'
    FROM jsonb_array_elements_text(
        CASE
            WHEN jsonb_typeof(fact -> 'projects') = 'array' THEN fact -> 'projects'
            ELSE jsonb_build_array(fact -> 'project')
        END
    ) AS p (project_id)
    WHERE p.project_id IS NOT NULL
        AND fact ->> 'workspaceId' IS NOT NULL
        AND fact ->> 'forge' IS NOT NULL
        AND fact ->> 'repository' IS NOT NULL
        AND fact ->> 'issue' IS NOT NULL
        AND NEW.cloudevent ->> 'time' IS NOT NULL
        AND fact ->> 'text' IS NOT NULL
        AND octet_length(concat(
            p.project_id, fact ->> 'workspaceId', fact ->> 'forge', fact ->> 'repository',
            fact ->> 'issue'
        )) <= 2000;
    -- A ticket receives the 20 latest messages of the others in each project, so the 21st of one
    -- ticket reaches no one.
    DELETE FROM live_messages AS m
    USING (
        SELECT
            l.project_id,
            l.seq,
            row_number() OVER (PARTITION BY l.project_id ORDER BY l.seq DESC) AS place
        FROM live_messages AS l
        WHERE l.forge = fact ->> 'forge'
            AND l.repository_path = fact ->> 'repository'
            AND l.issue = fact ->> 'issue'
            AND l.workspace_id = fact ->> 'workspaceId'
    ) AS ranked
    WHERE ranked.place > 20
        AND m.workspace_id = fact ->> 'workspaceId'
        AND m.project_id = ranked.project_id
        AND m.seq = ranked.seq;
    RETURN NULL;
END
$$;

CREATE TRIGGER event_log_keep_live_messages
AFTER INSERT ON event_log
FOR EACH ROW
WHEN (
    new.cloudevent ->> 'type' IN (
        'tech.therealm.fournil.message.posted', 'tech.therealm.fournil.ticket.moved'
    )
)
EXECUTE FUNCTION event_log_keep_live_messages();

-- A role that may execute a trigger function can put it on a temporary table of its own, and write
-- there with the owner's rights whatever it feeds it. Every role may by default.
REVOKE EXECUTE ON FUNCTION event_log_keep_live_messages() FROM public;

-- The messages already in the log, by the same rules.
WITH let_go AS (
    SELECT
        e.cloudevent -> 'data' ->> 'forge' AS forge,
        e.cloudevent -> 'data' ->> 'repository' AS repository_path,
        e.cloudevent -> 'data' ->> 'issue' AS issue,
        max(e.seq) AS seq
    FROM event_log AS e
    WHERE
        e.cloudevent ->> 'type' = 'tech.therealm.fournil.ticket.moved'
        AND e.cloudevent -> 'data' ->> 'to' IS NULL
    GROUP BY 1, 2, 3
),

posted AS (
    SELECT DISTINCT
        e.seq,
        p.project_id,
        e.id,
        e.cloudevent -> 'data' ->> 'workspaceId' AS workspace_id,
        e.cloudevent -> 'data' ->> 'forge' AS forge,
        e.cloudevent -> 'data' ->> 'repository' AS repository_path,
        e.cloudevent -> 'data' ->> 'issue' AS issue,
        e.cloudevent ->> 'time' AS posted_at,
        e.cloudevent -> 'data' ->> 'text' AS message
    FROM event_log AS e
    CROSS JOIN
        LATERAL jsonb_array_elements_text(
            CASE
                WHEN jsonb_typeof(e.cloudevent -> 'data' -> 'projects') = 'array'
                    THEN e.cloudevent -> 'data' -> 'projects'
                ELSE jsonb_build_array(e.cloudevent -> 'data' -> 'project')
            END
        ) AS p (project_id)
    WHERE e.cloudevent ->> 'type' = 'tech.therealm.fournil.message.posted'
),

ranked AS (
    SELECT
        m.*,
        row_number() OVER (
            PARTITION BY m.workspace_id, m.project_id, m.forge, m.repository_path, m.issue
            ORDER BY m.seq DESC
        ) AS place
    FROM posted AS m
    LEFT JOIN let_go AS g
        ON
            m.forge = g.forge
            AND m.repository_path = g.repository_path
            AND m.issue = g.issue
    WHERE g.seq IS NULL OR m.seq > g.seq
)

INSERT INTO
    live_messages (
        seq, project_id, event_id, workspace_id, forge, repository_path, issue, posted_at, message
    )
SELECT
    seq,
    project_id,
    id,
    workspace_id,
    forge,
    repository_path,
    issue,
    posted_at,
    message
FROM ranked
WHERE
    place <= 20
    AND num_nulls(
        project_id, workspace_id, forge, repository_path, issue, posted_at, message
    ) = 0
    AND octet_length(concat(project_id, workspace_id, forge, repository_path, issue)) <= 2000;

-- The runs reach the broker, so its role reaches these views and no table: they show and take what
-- concerns the runs in flight alone. `security_barrier` keeps a query from reading the rows they
-- leave out through the errors of its own conditions.

-- The runs a token lets in: those asked for that neither ended nor are being stopped.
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
    WHERE r.run_id = a.run_id AND r.ended_at IS NULL AND r.cancel_asked_at IS NULL
);

-- The messages of the projects of these runs.
CREATE VIEW broker_messages WITH (security_barrier) AS
SELECT
    m.seq,
    m.project_id,
    m.event_id,
    m.workspace_id,
    m.forge,
    m.repository_path,
    m.issue,
    m.posted_at,
    m.message
FROM live_messages AS m
WHERE EXISTS (
    SELECT 1 FROM broker_access AS a
    INNER JOIN runs AS r ON a.run_id = r.run_id
    WHERE
        r.ended_at IS NULL
        AND r.cancel_asked_at IS NULL
        AND a.workspace_id::text = m.workspace_id
        AND m.project_id = any(a.project_ids)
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

-- Where the broker appends to the event log, through the function below: a message or a reading, in
-- the name of a run its token lets in and of that run's own ticket and projects.
CREATE VIEW broker_events WITH (security_barrier) AS
SELECT e.cloudevent
FROM event_log AS e
WHERE e.cloudevent ->> 'source' = '/fournil/broker';

CREATE FUNCTION broker_events_append() RETURNS trigger LANGUAGE plpgsql
SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp
AS $$
DECLARE
    fact jsonb := NEW.cloudevent -> 'data';
    kind text := NEW.cloudevent ->> 'type';
BEGIN
    -- Any other level counts the messages on a snapshot older than the lock.
    IF current_setting('transaction_isolation') <> 'read committed' THEN
        RAISE EXCEPTION 'read committed only' USING ERRCODE = 'with_check_option_violation';
    END IF;
    -- Locks the run until the event commits: its end, or the call to stop it, comes before the
    -- check or after the event, and two messages are never counted at once.
    PERFORM 1 FROM runs AS r
    WHERE r.run_id = fact ->> 'runId' AND r.ended_at IS NULL AND r.cancel_asked_at IS NULL
    FOR NO KEY UPDATE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'no such run in flight' USING ERRCODE = 'with_check_option_violation';
    END IF;
    PERFORM 1 FROM broker_access AS a
    WHERE a.run_id = fact ->> 'runId'
        AND a.forge = fact ->> 'forge'
        AND a.repository_path = fact ->> 'repository'
        AND a.issue::text = fact ->> 'issue'
        AND to_jsonb(a.project_ids) = fact -> 'projects'
        AND fact ->> 'role' = 'author'
        AND NEW.cloudevent ->> 'source' = '/fournil/broker'
        AND (
            kind = 'tech.therealm.fournil.message.posted'
            AND a.workspace_id::text = fact ->> 'workspaceId'
            -- 2048 bytes, each of which may be a NUL stored as the three of U+FFFD.
            AND octet_length(fact ->> 'text') <= 6144
            OR kind = 'tech.therealm.fournil.message.read'
            AND NOT fact ? 'workspaceId'
        )
        AND octet_length(NEW.cloudevent::text) <= 262144
        AND NEW.cloudevent ->> 'time' ~ '^\d{4}-\d{2}-\d{2}T'
        AND pg_input_is_valid(NEW.cloudevent ->> 'time', 'timestamptz');
    IF NOT FOUND THEN
        RAISE EXCEPTION 'not an event of this run' USING ERRCODE = 'with_check_option_violation';
    END IF;
    IF kind = 'tech.therealm.fournil.message.posted' AND 10 <= (
        SELECT count(*) FROM event_log AS e
        WHERE e.cloudevent ->> 'type' = 'tech.therealm.fournil.message.posted'
            AND e.cloudevent -> 'data' ->> 'runId' = fact ->> 'runId'
    ) THEN
        RAISE EXCEPTION 'the run posted all it may' USING ERRCODE = 'with_check_option_violation';
    END IF;
    INSERT INTO event_log (cloudevent) VALUES (NEW.cloudevent);
    RETURN NEW;
END
$$;

CREATE TRIGGER broker_events_append
INSTEAD OF INSERT ON broker_events
FOR EACH ROW EXECUTE FUNCTION broker_events_append();

REVOKE EXECUTE ON FUNCTION broker_events_append() FROM public;
