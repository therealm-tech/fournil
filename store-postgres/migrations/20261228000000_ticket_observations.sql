-- What the forges last said of each ticket, which `fournil standalone` reads once for the web UI
-- too: neither the issue's body nor its comments. A row stays while a workspace holds or held
-- the ticket's repository.
CREATE TABLE ticket_observations (
    forge text NOT NULL,
    repository_path text NOT NULL,
    issue bigint NOT NULL,
    title text NOT NULL,
    observed_at timestamptz NOT NULL,
    -- The state its label carries; none once the forge no longer tracks the issue.
    ticket_state text,
    ready_by text,
    ready_at timestamptz,
    depends_on text[] NOT NULL DEFAULT '{}',
    profile_names text[] NOT NULL DEFAULT '{}',
    -- Where an issue the forge no longer tracks stands; none until the forge said.
    issue_status text CHECK (issue_status IN ('open', 'merged', 'closed', 'not_planned')),
    pull_request bigint,
    pull_request_url text,
    pull_request_state text CHECK (pull_request_state IN ('open', 'merged', 'closed')),
    pull_request_ci text CHECK (pull_request_ci IN ('none', 'pending', 'green', 'red')),
    pull_request_auto_merge boolean,
    PRIMARY KEY (forge, repository_path, issue),
    CHECK (ticket_state IS NULL OR issue_status IS NULL),
    CHECK (
        num_nulls(
            pull_request,
            pull_request_url,
            pull_request_state,
            pull_request_ci,
            pull_request_auto_merge
        ) IN (0, 5)
    )
);

-- When the last pass over the forges was kept, in the one row this table holds: a reader looks
-- there before it reads every ticket again.
CREATE TABLE observation_passes (
    single boolean PRIMARY KEY DEFAULT TRUE CHECK (single),
    kept_at timestamptz NOT NULL
);
