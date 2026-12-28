-- What the scheduler asks of the publishers. A publisher keeps the row of the command it works
-- on locked, so that the end of its connection gives the command to another one; the scheduler
-- deletes a row once it has read what the command gave, or no longer wants it.
CREATE TABLE publisher_commands (
    -- The order the commands of a ticket are done in.
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    workspace_id uuid NOT NULL,
    forge text NOT NULL,
    repository_path text NOT NULL,
    issue bigint NOT NULL,
    -- Which of the ticket's commands this is: asked again, it is the same row.
    command_key text NOT NULL,
    command jsonb NOT NULL,
    -- The chain of events the command belongs to.
    cause jsonb NOT NULL,
    -- Whether the ticket's next step waits for the report, and is worth an early pass.
    urgent boolean NOT NULL,
    filed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    finished_at timestamptz,
    report jsonb,
    -- Why the command failed, in place of a report.
    failure text,
    UNIQUE (forge, repository_path, issue, command_key),
    CHECK (num_nonnulls(report, failure) = CASE WHEN finished_at IS NULL THEN 0 ELSE 1 END)
);

CREATE INDEX publisher_commands_unfinished
ON publisher_commands (forge, repository_path, issue, id)
WHERE finished_at IS NULL;
