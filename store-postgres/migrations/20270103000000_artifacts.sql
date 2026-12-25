-- What each run left: its manifest, the git bundle of its commits and its engine's state, the
-- transcript. Erasing the manifest erases the rest.
CREATE TABLE run_manifests (
    run_id text PRIMARY KEY,
    forge text NOT NULL,
    repository_path text NOT NULL,
    issue bigint NOT NULL,
    started_at timestamptz NOT NULL,
    manifest jsonb NOT NULL
);

CREATE INDEX run_manifests_ticket ON run_manifests (forge, repository_path, issue, started_at);

CREATE INDEX run_manifests_started_at ON run_manifests (started_at);

-- A bundle in parts of a mebibyte at most, so that no process holds a whole one in memory.
CREATE TABLE run_bundles (
    run_id text NOT NULL REFERENCES run_manifests ON DELETE CASCADE,
    part_number integer NOT NULL,
    part_bytes bytea NOT NULL CHECK (octet_length(part_bytes) BETWEEN 1 AND 1048576),
    PRIMARY KEY (run_id, part_number)
);

-- git has compressed it already.
ALTER TABLE run_bundles ALTER COLUMN part_bytes SET STORAGE EXTERNAL;

-- The files of an engine's state, each in parts that follow one another: a transcript gains one
-- as it grows.
CREATE TABLE run_state (
    run_id text NOT NULL REFERENCES run_manifests ON DELETE CASCADE,
    file_path text NOT NULL,
    -- Where the part starts in the file, in bytes.
    start_at bigint NOT NULL,
    part_bytes bytea NOT NULL CHECK (octet_length(part_bytes) BETWEEN 1 AND 1048576),
    PRIMARY KEY (run_id, file_path, start_at)
);
